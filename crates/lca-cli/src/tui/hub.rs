//! The `/extensions` hub's host side (#227): row assembly with
//! provenance, background catalog fetch, and consent-gated installs.
//! The interface owns the picker; this file owns data and workers.
//! Installs never bypass consent: the modal shows the row, the worker
//! re-verifies the resolved manifest against it before writing.

use std::sync::{Arc, Mutex};

use lca_registry::{CatalogEntry, CatalogSource, MergedEntry};

/// The official source for a running app (gh #745): a release reads the list
/// at its own tag, the unstable channel the one on `main`. The binary never
/// bakes the catalog in (issue #227's no-bloat rule); the TTL cache covers
/// offline opens.
pub fn official_source() -> CatalogSource {
    CatalogSource {
        id: "official".to_string(),
        name: "Official (misaalanshori/lca)".to_string(),
        url: Some(lca_registry::official_catalog_url(
            lca_registry::product_version(),
        )),
    }
}

/// Assemble hub rows: installed first (sorted), then catalog order.
/// A catalog row whose name is installed stays listed under its
/// source (the hub marks it installed rather than hiding it, so an
/// update reads as already-here, not missing).
pub fn assemble_rows(
    installed: &[(String, String)],
    merged: &[MergedEntry],
) -> Vec<lca_ui::HubRow> {
    let installed_names: std::collections::HashSet<&str> =
        installed.iter().map(|(name, _)| name.as_str()).collect();
    let mut installed_rows: Vec<lca_ui::HubRow> = installed
        .iter()
        .map(|(name, version)| lca_ui::HubRow {
            name: name.clone(),
            version: version.clone(),
            capabilities: Vec::new(),
            description: "Installed.".to_string(),
            oci_ref: String::new(),
            source_name: String::new(),
            source_url: String::new(),
            official: false,
            installed: true,
        })
        .collect();
    installed_rows.sort_by(|a, b| a.name.cmp(&b.name));
    let mut rows = installed_rows;
    rows.extend(merged.iter().map(|row| {
        let entry: &CatalogEntry = &row.entry;
        lca_ui::HubRow {
            name: entry.name.clone(),
            version: entry.version.clone(),
            capabilities: entry.capabilities.clone(),
            description: entry.description.clone(),
            // gh #615: the catalog is authored in its release form
            // (`:abi-<line>`); an unstable build installs the channel's tag.
            oci_ref: lca_registry::catalog_ref_for_channel(
                &entry.oci_ref,
                lca_registry::Channel::current(),
            ),
            source_name: row.source_name.clone(),
            source_url: row.source_url.clone().unwrap_or_else(|| {
                lca_registry::official_catalog_url(lca_registry::product_version())
            }),
            official: row.official,
            installed: installed_names.contains(entry.name.as_str()),
        }
    }));
    rows
}

/// Verify a resolved manifest against the hub row consent approved:
/// same extension, same version, and no capability past what the row
/// named. A stale catalog row aborts before anything is written.
///
/// `channel` is what makes the version check honest on the unstable line
/// (gh #615): an unstable artifact is published with
/// `<row version>-unstable.b<sha7>` stamped on it, so an exact comparison
/// would call every hub install on an unstable build "stale". The stamp is a
/// *prerelease* of the version the row names, and only that channel accepts
/// it - a release build asking for `:unstable` is off-channel and still
/// refused.
pub fn verify_against_row(
    manifest: &lca_ext_host::Manifest,
    row_name: &str,
    row_version: &str,
    row_capabilities: &[String],
    channel: lca_registry::Channel,
) -> Result<(), String> {
    if manifest.name != row_name {
        return Err(format!(
            "catalog entry is stale: resolved `{}` but the hub offered `{row_name}`",
            manifest.name
        ));
    }
    // The unstable stamp is a prerelease of the version it names (gh #615).
    let resolved = match channel {
        lca_registry::Channel::Unstable => manifest
            .version
            .split("-unstable.b")
            .next()
            .unwrap_or_default(),
        lca_registry::Channel::Release => manifest.version.as_str(),
    };
    // Gh #745: between two releases the `abi-*` tags move to newer images,
    // and the row at the tag cannot follow; the capability check below still
    // refuses a manifest that reaches past what the row named.
    let newer = lca_registry::version_triple(resolved)
        .zip(lca_registry::version_triple(row_version))
        .is_some_and(|(resolved, row)| resolved > row);
    if resolved != row_version && !newer {
        return Err(format!(
            "catalog entry is stale: resolved {} but the hub offered {row_version}",
            manifest.version
        ));
    }
    let mut extra: Vec<String> = manifest
        .capability_names
        .iter()
        .filter(|cap| !row_capabilities.contains(cap))
        .cloned()
        .collect();
    extra.sort();
    if extra.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "catalog entry is stale: the manifest reaches past it ({})",
            extra.join(", ")
        ))
    }
}

/// The hub's install-result slot, polled by the interface.
#[derive(Default)]
pub struct InstallSlot {
    /// A finished install's notice, taken once.
    pub finished: Option<String>,
}

/// Extra lines the host appends after a successful hub install's own notice
/// (gh #664): activation notices, warnings, or a reload hint.
pub type InstalledActivation = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// Install one consented row on a worker thread (#227): resolve,
/// re-verify against the row, write through the same path the CLI
/// uses. Consent already happened in the modal; `yes` is implied.
///
/// On success the worker runs `activate` before posting the final line
/// (gh #664), so the newly installed extension is live in the running session.
pub fn spawn_install(
    data_dir: std::path::PathBuf,
    oci_ref: String,
    row_name: String,
    row_version: String,
    row_capabilities: Vec<String>,
    slot: Arc<Mutex<InstallSlot>>,
    activate: InstalledActivation,
) {
    std::thread::spawn(move || {
        let registry = lca_registry::InstallTree::new(data_dir.join("extensions"));
        let lines = match install_row(
            registry,
            &oci_ref,
            &row_name,
            &row_version,
            &row_capabilities,
        ) {
            Ok(installed) => installed.into_iter().chain(activate(&row_name)).collect(),
            Err(why) => vec![why],
        };
        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = InstallSlot {
            finished: Some(lines.join("\n")),
        };
    });
}

fn install_row(
    registry: lca_registry::InstallTree,
    oci_ref: &str,
    row_name: &str,
    row_version: &str,
    row_capabilities: &[String],
) -> Result<Vec<String>, String> {
    let resolved = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(lca_registry::resolve_oci(oci_ref)),
        Err(err) => {
            return Err(format!("could not start the install: {err}"));
        }
    };
    let resolved = match resolved {
        Ok(resolved) => resolved,
        // The absence/refusal variants are already a sentence addressed to the
        // user (gh #615), with the name and the way out in it; prefixing them
        // with the ref they just consented to buries the advice in a run-on.
        Err(
            err @ (lca_registry::Error::MissingArtifact { .. }
            | lca_registry::Error::PullRefused { .. }),
        ) => return Err(err.to_string()),
        Err(err) => return Err(format!("could not fetch {oci_ref}: {err}")),
    };
    let manifest = match lca_ext_host::Manifest::parse(&resolved.manifest) {
        Ok(manifest) => manifest,
        Err(err) => return Err(format!("the artifact failed validation: {err}")),
    };
    verify_against_row(
        &manifest,
        row_name,
        row_version,
        row_capabilities,
        lca_registry::Channel::current(),
    )?;
    match registry.install(resolved) {
        Ok(entry) => {
            let mut lines = vec![format!(
                "installed {row_name} {} ({})",
                manifest.version,
                entry.digest.chars().take(12).collect::<String>()
            )];
            lines.extend(crate::ext::prepare_installed(&registry, row_name));
            Ok(lines)
        }
        Err(err) => Err(format!("could not install {row_name}: {err}")),
    }
}

/// Fetch hub rows: installed plus catalogs (official + configured
/// customs), merged with provenance, ABI-filtered. Slow first
/// fetches run on the chat-spawned worker, never the interface
/// thread; failures degrade to installed-only with a notice.
///
/// Gh #673: in offline mode the cache is the only catalog source - no
/// `fetch_catalog` call, no HTTP - and the notice says the rows are stale.
pub fn fetch_all(
    data_dir: &std::path::Path,
    customs: &[lca_config::CustomCatalog],
    installed: &[(String, String)],
    offline: bool,
) -> lca_ui::HubData {
    let mut sources = vec![official_source()];
    sources.extend(customs.iter().map(|custom| lca_registry::CatalogSource {
        id: custom.id.clone(),
        name: custom.name.clone(),
        url: Some(custom.url.clone()),
    }));
    let mut merged = Vec::new();
    let mut failed = Vec::new();
    for source in &sources {
        // Gh #348: an invalid catalog id refuses before any path is
        // built; the hub lists it as a failed source rather than
        // silently dropping the user's configuration.
        let cache = match lca_registry::source_cache_path(data_dir, source) {
            Ok(cache) => cache,
            Err(_) => {
                if !offline {
                    failed.push(source.name.clone());
                }
                continue;
            }
        };
        let entries = if offline {
            lca_registry::read_cache(&cache)
                .map(|(entries, _)| entries)
                .unwrap_or_default()
        } else {
            match lca_core::drive_blocking({
                let source = source.clone();
                let cache = cache.clone();
                async move { lca_registry::fetch_catalog(&source, &cache, false).await }
            }) {
                Ok(entries) => entries,
                Err(_) => {
                    failed.push(source.name.clone());
                    Vec::new()
                }
            }
        };
        // Gh #256: merge through the shared helper — officialness is
        // the source id, and hand-rolling it here once misclassified
        // every official row (the runtime source carries a fetch URL).
        let product_version = lca_registry::product_version();
        let entries: Vec<_> = entries
            .into_iter()
            .filter(|entry| {
                lca_registry::abi_supported(entry)
                    && lca_registry::host_supported(entry, product_version)
            })
            .collect();
        merged.extend(lca_registry::merge_catalogs(&[(source.clone(), entries)]));
    }
    let rows = assemble_rows(installed, &merged);
    let notice = if offline {
        Some(if merged.is_empty() {
            "offline - catalogs were not refreshed; showing installed only".to_string()
        } else {
            "offline - catalogs were not refreshed; cached rows may be stale".to_string()
        })
    } else if merged.is_empty() && !failed.is_empty() {
        Some(format!(
            "extension catalogs are unreachable ({}) - showing installed only",
            failed.join(", ")
        ))
    } else if !failed.is_empty() {
        Some(format!("unreachable catalogs: {}", failed.join(", ")))
    } else {
        None
    };
    lca_ui::HubData {
        installed: rows.iter().filter(|row| row.installed).cloned().collect(),
        available: rows.into_iter().filter(|row| !row.installed).collect(),
        notice,
    }
}

impl super::Ui {
    /// Fetch hub rows for the chat worker: installed plus catalogs
    /// (official + configured customs), merged with provenance,
    /// ABI-filtered. Runs on the chat-spawned thread; slow first
    /// fetches never touch the interface thread.
    pub(super) fn hub_fetch(&self) -> lca_ui::HubData {
        let data = crate::data_dir();
        let installed = lca_registry::InstallTree::new(data.join("extensions"))
            .list()
            .unwrap_or_default()
            .into_iter()
            .map(|(name, entry)| (name, entry.version))
            .collect::<Vec<_>>();
        let customs = crate::lock(&self.config).extensions_catalogs().to_vec();
        fetch_all(&data, &customs, &installed, self.flags.offline)
    }

    /// Confirm an install the consent modal approved: spawn the
    /// worker now, report through the poll slot.
    pub(super) fn hub_confirm(self: &Arc<Self>, consent: lca_ui::InstallConsent) {
        // Gh #673: refuse before spawning the worker - offline mode never
        // resolves an OCI ref or touches the install tree/grants.
        if self.flags.offline {
            let notice = format!(
                "could not install {}: {} - nothing was changed",
                consent.name,
                crate::ext::OFFLINE_REMOTE_REFUSAL
            );
            *crate::lock(&self.hub_install) = InstallSlot {
                finished: Some(notice),
            };
            return;
        }
        let data = crate::data_dir();
        let slot = self.hub_install.clone();
        let ui = self.clone();
        let activate: InstalledActivation = Arc::new(move |name: &str| {
            let report = ui.apply_registry_change(super::activation::RegistryChange::Installed {
                name: name.to_string(),
            });
            let mut lines = Vec::new();
            for warning in report.warnings {
                lines.push(format!("warning: {warning}"));
            }
            if let Some(err) = report.error {
                lines.push(format!(
                    "could not make {name} live: {err}; run /reload to load it"
                ));
            }
            lines.extend(report.notices);
            lines
        });
        spawn_install(
            data,
            consent.artifact_ref,
            consent.name,
            consent.version,
            consent.capabilities,
            slot,
            activate,
        );
    }

    /// The hub hooks (gh #227): fetch on the chat-spawned worker,
    /// install through consent. `Arc` self like the manager hooks:
    /// the closures share the live wiring instead of cloning it.
    pub(super) fn hub_hooks(
        self: &Arc<Self>,
    ) -> (
        lca_ui::FetchExtensions,
        lca_ui::ConfirmInstall,
        lca_ui::InstallPoll,
    ) {
        let fetch = self.clone();
        let confirm = self.clone();
        let poll = self.clone();
        (
            Arc::new(move || fetch.hub_fetch()) as lca_ui::FetchExtensions,
            Arc::new(move |consent| confirm.hub_confirm(consent)) as lca_ui::ConfirmInstall,
            Arc::new(move || poll.hub_poll()) as lca_ui::InstallPoll,
        )
    }

    /// Take a finished background install notice, once.
    pub(super) fn hub_poll(&self) -> Option<String> {
        crate::lock(&self.hub_install).finished.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A loopback catalog spy: counts connections and answers a valid catalog
    /// naming `name`.
    fn catalog_spy(name: &str) -> lca_testkit::LoopbackServer {
        let body = format!(
            "[version]\nformat = 1\n\n[[extension]]\nname = \"{name}\"\nversion = \"1.0.0\"\nabi = \"0.7\"\ncategory = \"tool\"\ndescription = \"spy row\"\noci_ref = \"ghcr.io/example/{name}:abi-0.7\"\ncapabilities = []\n"
        );
        lca_testkit::LoopbackServer::start(move |_| {
            lca_testkit::LoopbackResponse::text(body.clone())
        })
    }

    // Verifies: gh #755 - a failed install does not activate the extension.
    #[test]
    fn a_failed_install_does_not_activate_the_extension() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let data = scratch_hub("failed-install");
        let slot = Arc::new(Mutex::new(InstallSlot::default()));
        let activated = Arc::new(AtomicBool::new(false));
        let seen = activated.clone();
        let activate: InstalledActivation = Arc::new(move |_name: &str| {
            seen.store(true, Ordering::SeqCst);
            Vec::new()
        });
        spawn_install(
            data,
            "127.0.0.1:1/nope:abi-0.7".to_string(),
            "nope".to_string(),
            "1.0.0".to_string(),
            Vec::new(),
            slot.clone(),
            activate,
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(notice) = crate::lock(&slot).finished.clone() {
                assert!(
                    notice.contains("could not") || notice.contains("failed"),
                    "a failed install explains itself: {notice}"
                );
                break;
            }
            assert!(Instant::now() < deadline, "install worker finished");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !activated.load(Ordering::SeqCst),
            "the activation callback is not called"
        );
    }

    fn scratch_hub(tag: &str) -> std::path::PathBuf {
        let dir = lca_testkit::scratch_path(&format!("lca-hub-673-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn cached_catalog(name: &str) -> String {
        format!(
            "[version]\nformat = 1\n\n[[extension]]\nname = \"{name}\"\nversion = \"1.0.0\"\nabi = \"0.7\"\ncategory = \"tool\"\ndescription = \"cached row\"\noci_ref = \"ghcr.io/example/{name}:abi-0.7\"\ncapabilities = []\n"
        )
    }

    // Verifies: gh #673 - cold offline fetch reads only the cache (zero
    // connections to the configured sentinel), shows installed rows, and
    // carries the honest offline notice rather than the unreachable error.
    #[test]
    fn offline_fetch_is_cache_only_with_a_cold_cache() {
        let spy = catalog_spy("spy-ext");
        let data = scratch_hub("cold");
        let customs = vec![lca_config::CustomCatalog::new(
            "spy",
            "Spy catalog",
            format!("{}/catalog.toml", spy.url()),
        )];
        let data = fetch_all(
            &data,
            &customs,
            &[("demo".to_string(), "2.0.0".to_string())],
            true,
        );
        assert_eq!(
            spy.hits(),
            0,
            "offline fetch must never dial the catalog URL"
        );
        assert_eq!(data.installed.len(), 1, "installed rows stay visible");
        assert_eq!(data.installed[0].name, "demo");
        assert!(data.available.is_empty(), "no cache means no catalog rows");
        let notice = data.notice.expect("offline notice");
        assert!(
            notice.contains("offline") && notice.contains("not refreshed"),
            "cold offline notice is honest: {notice}"
        );
        assert!(
            !notice.contains("unreachable"),
            "offline is not a network failure: {notice}"
        );
    }

    // Verifies: gh #673 - a warm cache serves cached rows offline, marks
    // them stale in the notice, and still never dials the network.
    #[test]
    fn offline_fetch_serves_cached_rows_marked_stale() {
        let spy = catalog_spy("spy-ext");
        let data = scratch_hub("warm");
        let cache = lca_registry::cache_path(&data, "spy").expect("cache path");
        std::fs::create_dir_all(cache.parent().expect("cache dir")).expect("mkdir");
        std::fs::write(&cache, cached_catalog("cached-ext")).expect("write cache");
        let customs = vec![lca_config::CustomCatalog::new(
            "spy",
            "Spy catalog",
            format!("{}/catalog.toml", spy.url()),
        )];
        let fetched = fetch_all(&data, &customs, &[], true);
        assert_eq!(
            spy.hits(),
            0,
            "offline fetch must never dial the catalog URL"
        );
        assert!(
            fetched.available.iter().any(|row| row.name == "cached-ext"),
            "cached catalog row is listed offline"
        );
        let notice = fetched.notice.expect("offline notice");
        assert!(
            notice.contains("offline") && notice.contains("stale"),
            "warm offline notice marks cached rows stale: {notice}"
        );
    }

    // Verifies: gh #673 - without offline, the same sentinel is fetched and
    // the online path still lists its catalog rows with no notice.
    #[test]
    fn online_fetch_still_uses_the_catalog_url() {
        let spy = catalog_spy("spy-ext");
        let data = scratch_hub("online");
        // Fresh official cache keeps the test off the network.
        let official =
            lca_registry::source_cache_path(&data, &official_source()).expect("official path");
        std::fs::create_dir_all(official.parent().expect("dir")).expect("mkdir");
        std::fs::write(&official, cached_catalog("official-ext")).expect("write official cache");
        let customs = vec![lca_config::CustomCatalog::new(
            "spy",
            "Spy catalog",
            format!("{}/catalog.toml", spy.url()),
        )];
        let fetched = fetch_all(&data, &customs, &[], false);
        assert!(spy.hits() >= 1, "online fetch asks the catalog URL");
        assert!(
            fetched.available.iter().any(|row| row.name == "spy-ext"),
            "online hub lists the fetched row"
        );
        assert!(fetched.notice.is_none(), "online success carries no notice");
    }

    fn merged(name: &str, source: &str, official: bool, caps: &[&str]) -> MergedEntry {
        MergedEntry {
            entry: CatalogEntry {
                name: name.to_string(),
                version: "1.0.0".to_string(),
                abi: "0.6".to_string(),
                category: "provider".to_string(),
                description: format!("{name} does things."),
                oci_ref: format!("ghcr.io/example/{name}:abi-0.6"),
                capabilities: caps.iter().map(|cap| cap.to_string()).collect(),
                min_host: None,
            },
            source_id: source.to_string(),
            source_url: None,
            source_name: if official {
                "Official (misaalanshori/lca)".to_string()
            } else {
                source.to_string()
            },
            official,
        }
    }

    // Verifies: #227 - row assembly groups installed first (sorted),
    // then catalog order, marking installed rows wherever they also
    // list.
    #[test]
    fn assemble_rows_groups_installed_first() {
        let rows = assemble_rows(
            &[("b-tool".to_string(), "2.0.0".to_string())],
            &[
                merged("openrouter", "official", true, &["net"]),
                merged("b-tool", "official", true, &["net"]),
                merged("acme-deploy", "acme", false, &["process"]),
            ],
        );
        assert_eq!(rows.len(), 4);
        assert!(rows[0].installed);
        assert_eq!(rows[0].name, "b-tool");
        assert!(!rows[1].installed && rows[1].official);
        assert_eq!(rows[1].name, "openrouter");
        assert!(rows[2].installed, "listed-but-installed marks");
        assert!(!rows[3].official, "custom provenance rides");
        assert_eq!(rows[3].source_name, "acme");
    }

    // Verifies: #227 - the install worker refuses a stale catalog row:
    // renamed, reversioned, or reaching past the consented caps.
    #[test]
    fn verify_against_row_refuses_stale_entries() {
        let manifest = |name: &str, version: &str, caps: &[&str]| {
            let mut text = format!(
                "name = \"{name}\"\nversion = \"{version}\"\nabi = \"0.6\"\nworlds = [\"tool\"]\n"
            );
            for cap in caps {
                text.push_str(&format!("[capabilities.{cap}]\n"));
                if *cap == "net" {
                    text.push_str("hosts = [\"example.invalid\"]\n");
                }
                if *cap == "credentials" {
                    text.push_str("namespace = \"x\"\n");
                }
            }
            lca_ext_host::Manifest::parse(&text).expect("test manifest parses")
        };
        let net = manifest("probe", "1.0.0", &["net"]);
        let release = lca_registry::Channel::Release;
        assert!(verify_against_row(&net, "probe", "1.0.0", &["net".to_string()], release).is_ok());
        assert!(verify_against_row(&net, "other", "1.0.0", &["net".to_string()], release).is_err());
        assert!(verify_against_row(&net, "probe", "2.0.0", &["net".to_string()], release).is_err());
        // Declared without the key is fine (consented superset); an
        // undeclared reach is not.
        assert!(verify_against_row(&net, "probe", "1.0.0", &[], release).is_err());
        let plain = manifest("probe", "1.0.0", &[]);
        assert!(
            verify_against_row(&plain, "probe", "1.0.0", &["net".to_string()], release).is_ok()
        );

        // gh #615: the unstable stamp is the row's version plus a prerelease
        // suffix, and only the unstable channel accepts it.
        let unstable = manifest("probe", "1.0.0-unstable.b9653a3", &[]);
        assert!(
            verify_against_row(
                &unstable,
                "probe",
                "1.0.0",
                &[],
                lca_registry::Channel::Unstable
            )
            .is_ok(),
            "the unstable stamp of the row's version passes on the unstable channel"
        );
        assert!(
            verify_against_row(&unstable, "probe", "1.0.0", &[], release).is_err(),
            "a release build does not accept an unstable artifact"
        );
        let unrelated = manifest("probe", "1.0.0-note.b9653a3", &[]);
        assert!(
            verify_against_row(
                &unrelated,
                "probe",
                "1.0.0",
                &[],
                lca_registry::Channel::Unstable
            )
            .is_err(),
            "only the stamp this repo produces is accepted"
        );
    }

    /// Verifies: gh #770 - the hub's install result carries the prepare
    /// warning for an artifact that does not load, instead of printing it.
    #[test]
    fn the_hub_result_names_a_component_that_could_not_be_prepared() {
        use sha2::{Digest as _, Sha256};
        let manifest =
            "name = \"broken\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"tool\"]\n";
        let component = b"this is not a wasm component".to_vec();
        let config_digest = format!("sha256:{:x}", Sha256::digest(manifest.as_bytes()));
        let layer_digest = format!("sha256:{:x}", Sha256::digest(&component));
        let image = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {"mediaType": "text/plain", "digest": config_digest, "size": manifest.len()},
            "layers": [{"mediaType": "application/wasm", "digest": layer_digest, "size": component.len()}],
        })
        .to_string();
        let config_digest_for_handler = config_digest.clone();
        let server =
            lca_testkit::LoopbackServer::start(move |request: &lca_testkit::LoopbackRequest| {
                let path = request.path().to_string();
                if path.contains("/manifests/") {
                    lca_testkit::LoopbackResponse::new(
                        200,
                        "application/vnd.oci.image.manifest.v1+json",
                        image.clone(),
                    )
                } else if path.contains(&config_digest_for_handler) {
                    lca_testkit::LoopbackResponse::new(200, "text/plain", manifest)
                } else {
                    lca_testkit::LoopbackResponse::new(200, "application/wasm", component.clone())
                }
            });
        let reference = format!(
            "{}/library/broken:abi-0.7",
            server.url().trim_start_matches("http://")
        );
        let data = scratch_hub("prepare-warning");
        let slot = Arc::new(Mutex::new(InstallSlot::default()));
        let activate: InstalledActivation = Arc::new(|_name: &str| Vec::new());
        spawn_install(
            data,
            reference,
            "broken".to_string(),
            "1.0.0".to_string(),
            Vec::new(),
            slot.clone(),
            activate,
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(notice) = crate::lock(&slot).finished.clone() {
                assert!(
                    notice.contains("could not prepare `broken` for this computer"),
                    "the hub result carries the prepare warning: {notice}"
                );
                break;
            }
            assert!(Instant::now() < deadline, "install worker finished");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Verifies: gh #745 - an image newer than its row installs on either
    /// channel (the `abi-*` tag moves between releases), while an older one is
    /// still refused.
    #[test]
    fn an_image_newer_than_its_row_installs() {
        let manifest = |version: &str| {
            let text = format!(
                "name = \"probe\"\nversion = \"{version}\"\nabi = \"0.6\"\nworlds = [\"tool\"]\n"
            );
            lca_ext_host::Manifest::parse(&text).expect("test manifest parses")
        };
        let release = lca_registry::Channel::Release;
        let unstable = lca_registry::Channel::Unstable;
        assert!(
            verify_against_row(&manifest("1.0.1"), "probe", "1.0.0", &[], release).is_ok(),
            "a newer release image installs"
        );
        assert!(
            verify_against_row(
                &manifest("1.0.1-unstable.b9653a3"),
                "probe",
                "1.0.0",
                &[],
                unstable
            )
            .is_ok(),
            "a newer unstable image installs on the unstable channel"
        );
        assert!(
            verify_against_row(&manifest("0.9.9"), "probe", "1.0.0", &[], release).is_err(),
            "an older image is refused"
        );
        assert!(
            verify_against_row(&manifest("0.9.9"), "probe", "1.0.0", &[], unstable).is_err(),
            "an older unstable image is refused"
        );
    }

    /// Verifies: gh #745 - every row of the next list matches the manifest it
    /// offers: same version (or a newer image accepted by the release rule)
    /// and no capability the row leaves out.
    #[test]
    fn every_row_of_the_next_list_passes_its_own_install_check() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let text = std::fs::read_to_string(root.join("extensions/catalog-next.toml"))
            .expect("read extensions/catalog-next.toml");
        let entries = lca_registry::parse_catalog(&text).expect("catalog-next parses");
        assert!(!entries.is_empty(), "the next list has rows");
        for entry in &entries {
            let manifest_path = root
                .join("extensions")
                .join(&entry.name)
                .join("extension.toml");
            let manifest_text = std::fs::read_to_string(&manifest_path)
                .unwrap_or_else(|err| panic!("read {}: {err}", manifest_path.display()));
            let manifest = lca_ext_host::Manifest::parse(&manifest_text)
                .unwrap_or_else(|err| panic!("{} manifest parses: {err}", entry.name));
            assert!(
                verify_against_row(
                    &manifest,
                    &entry.name,
                    &entry.version,
                    &entry.capabilities,
                    lca_registry::Channel::current()
                )
                .is_ok(),
                "{} passes its own catalog row check",
                entry.name
            );
        }
    }

    /// Verifies: gh #745 - the capability check finds the newly enumerated
    /// capabilities (`env`, `serve-http`, `screen`) and names the one a row
    /// leaves out.
    #[test]
    fn a_row_must_name_every_capability() {
        let manifest = |cap_toml: &str| {
            let text = format!(
                "name = \"probe\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"tool\"]\n{cap_toml}"
            );
            lca_ext_host::Manifest::parse(&text).expect("test manifest parses")
        };
        let release = lca_registry::Channel::Release;
        let env = manifest(
            "[capabilities.env]\nkeys = [\"LCA_PROBE\"]\nreason = \"Reads the probe variable for consent.\"\n",
        );
        assert!(
            verify_against_row(&env, "probe", "1.0.0", &[], release).is_err(),
            "a row without env is refused"
        );
        assert!(
            verify_against_row(&env, "probe", "1.0.0", &["env".to_string()], release).is_ok(),
            "a row naming env passes"
        );
        let serve =
            manifest("[capabilities.serve-http]\nreason = \"Serves a probe page for the test.\"\n");
        let err = verify_against_row(&serve, "probe", "1.0.0", &[], release)
            .expect_err("serve-http is named");
        assert!(err.contains("serve-http"), "error names capability: {err}");
        let screen =
            manifest("[capabilities.screen]\nreason = \"Reads the screen for the probe test.\"\n");
        let err = verify_against_row(&screen, "probe", "1.0.0", &[], release)
            .expect_err("screen is named");
        assert!(err.contains("screen"), "error names capability: {err}");
    }

    /// Verifies: gh #745 - an empty `[capabilities.net]`, an empty
    /// `[capabilities.fs]` and `[capabilities.browse]` are declarations the
    /// row must name, and the error names the missing capability.
    #[test]
    fn an_empty_net_fs_and_browse_declaration_must_be_named_by_the_row() {
        let manifest = |cap_toml: &str| {
            let text = format!(
                "name = \"probe\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = [\"tool\"]\n{cap_toml}"
            );
            lca_ext_host::Manifest::parse(&text).expect("test manifest parses")
        };
        let release = lca_registry::Channel::Release;
        for (capability, declaration) in [
            (
                "browse",
                "[capabilities.browse]\nreason = \"Reads pages the user approved.\"\n",
            ),
            ("net", "[capabilities.net]\nhosts = []\n"),
            ("fs", "[capabilities.fs]\n"),
        ] {
            let manifest = manifest(declaration);
            let err = verify_against_row(&manifest, "probe", "1.0.0", &[], release)
                .expect_err("the row leaves the capability out");
            assert!(err.contains(capability), "error names {capability}: {err}");
            assert!(
                verify_against_row(
                    &manifest,
                    "probe",
                    "1.0.0",
                    &[capability.to_string()],
                    release
                )
                .is_ok(),
                "a row naming {capability} passes"
            );
        }
    }

    /// Verifies: gh #745 - every capability in the manifest schema is read
    /// from the `[capabilities]` table and checked against its row.
    #[test]
    fn every_schema_capability_is_checked_against_its_row() {
        let schema_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../schemas/extension-manifest.schema.json");
        let schema: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&schema_path).expect("read schema"))
                .expect("schema parses");
        let mut schema_names: Vec<String> = schema["properties"]["capabilities"]["properties"]
            .as_object()
            .expect("capabilities properties")
            .keys()
            .cloned()
            .collect();
        schema_names.sort();

        let text = r#"name = "probe"
version = "1.0.0"
abi = "0.7"
worlds = ["tool"]

[capabilities.net]
hosts = ["example.com"]

[capabilities.net-local]
addresses = ["localhost"]

[capabilities.fs]
workspace = "read"

[capabilities.credentials]
namespace = "probe"

[capabilities.oauth]
redirect_path = "/callback"

[capabilities.process]
reason = "Runs the probe's command."

[capabilities.pty]
reason = "Runs the probe's terminal."

[capabilities.ui]
regions = ["status-line"]

[capabilities.completion]
reason = "Completes the probe's text."

[capabilities.tools]
reason = "Calls the probe's tools."

[capabilities.env]
keys = ["LCA_PROBE"]

[capabilities.serve-http]
reason = "Serves the probe's page."

[capabilities.screen]
reason = "Reads the probe's screen."

[capabilities.tool-renderer]
tools = ["probe"]
reason = "Draws the probe's card."

[capabilities.editor-component]
reason = "Draws the probe's composer."

[capabilities.cli]
reason = "Runs the probe on the command line."

[capabilities.session-control]
reason = "Controls the probe's session."

[capabilities."autocomplete.trigger"]
reason = "Completes the probe's prompt."

[capabilities.stream-guard]
reason = "Guards the probe's stream."

[capabilities.browse]
reason = "Reads pages the user approved."
"#;
        let manifest = lca_ext_host::Manifest::parse(text).expect("full manifest parses");
        assert_eq!(manifest.capability_names, schema_names);
        let release = lca_registry::Channel::Release;
        assert!(
            verify_against_row(&manifest, "probe", "1.0.0", &schema_names, release).is_ok(),
            "a row naming every schema capability passes"
        );
        for missing in &schema_names {
            let row: Vec<String> = schema_names
                .iter()
                .filter(|name| *name != missing)
                .cloned()
                .collect();
            let err = verify_against_row(&manifest, "probe", "1.0.0", &row, release)
                .expect_err("a row missing one capability is refused");
            assert!(err.contains(missing), "error names {missing}: {err}");
        }
    }
}
