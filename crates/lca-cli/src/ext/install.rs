//! `lca ext install|update`: resolve, verify, consent, and write (FR-DIST-*
//! and its extension-tree paragraph, ADR-0010).
//!
//! Split out of `ext/mod.rs` at gate 11's 1,200-line ceiling (gh #543). The
//! seam is the **write path**: resolution, the manifest parser the loader shares
//! (`parse_manifest_strict` - one parser, one truth), the capability consent
//! screen in the catalog's own words, the tree write, and the `--offline`
//! refusal that precedes any of it. `manage.rs` holds what *reads and toggles*
//! an installed tree; `mod.rs` holds the command vocabulary and dispatch.

use lca_registry::{InstallTree, Resolved};

use super::config::config;
use super::manage::{
    clear_state, info, list, not_installed, resolve_installed, set_enabled, update,
};
use crate::ext::{ExtCmd, StateCmd};

/// The install tree under the user data directory.
pub fn install_tree() -> InstallTree {
    InstallTree::new(crate::data_dir().join("extensions"))
}

/// Scope roots for loading an installed extension (the same platform
/// layout [`crate::extension_capabilities`] builds for bundled ones).
fn host_roots(cwd: &std::path::Path) -> lca_permissions::ScopeRoots {
    let data = crate::data_dir();
    lca_permissions::ScopeRoots {
        workspace: cwd.to_path_buf(),
        private: data.join("private"),
        home_config: crate::config_dir(),
        // Install context: no session exists, so the system temp dir,
        // explicitly (gh #160) - never a process-global.
        temp: lca_protocol::temp_root(),
        state_dir: data,
    }
}

/// The environment the extensions in [`install_tree`] run against.
///
/// One seam, one store: `grants` is the session's own
/// `Arc<Mutex<GrantStore>>`, passed through untouched, so exactly one
/// instance manages `grants.json` in a running process (ADR-0022, gh #29
/// QA-007). This function used to re-open the file here, which made a
/// second writer whose saves clobbered the prompt's.
pub(crate) fn installed_environment(
    cwd: &std::path::Path,
    prompt: lca_permissions::SharedPrompt,
    dialogs: lca_permissions::SharedDialogs,
    grants: &std::sync::Arc<std::sync::Mutex<lca_permissions::GrantStore>>,
) -> std::sync::Arc<lca_ext_host::HostEnvironment> {
    std::sync::Arc::new(lca_ext_host::HostEnvironment {
        roots: host_roots(cwd),
        prompt: std::sync::Arc::new(std::sync::Mutex::new(prompt)),
        dialogs,
        grant_store: grants.clone(),
        project: cwd.to_path_buf(),
        proposals: None,
    })
}

/// Register every installed extension ahead of the bundled ones: a
/// name present in both resolves to the installed copy, because the
/// duplicate-identity rule disables the later registration
/// (FR-EXT-11), and an installed extension should win over the copy in
/// the binary. A broken record warns and skips: one bad install must
/// not cost the user their agent.
#[allow(clippy::too_many_arguments)] // one more explicit than a regroup: every arg is used once, at one call site.
pub fn load_installed(
    registry: &mut lca_core::ExtensionRegistry,
    cwd: &std::path::Path,
    log_limit_bytes: usize,
    prompt: lca_permissions::SharedPrompt,
    dialogs: lca_permissions::SharedDialogs,
    ui_host: lca_protocol::ui::SharedUiHost,
    grants: &std::sync::Arc<std::sync::Mutex<lca_permissions::GrantStore>>,
    freshness: Option<std::sync::Arc<lca_tools::FileFreshnessTracker>>,
) -> Vec<String> {
    let tree = install_tree();
    load_installed_in(
        &tree,
        registry,
        cwd,
        log_limit_bytes,
        prompt,
        dialogs,
        ui_host,
        grants,
        freshness,
    )
}

/// [`load_installed`] on an explicit install tree, so rows can use a scratch
/// tree (gh #770).
#[allow(clippy::too_many_arguments)] // the same shape as `assemble`: one explicit list, each arg used once at one call site.
fn load_installed_in(
    tree: &InstallTree,
    registry: &mut lca_core::ExtensionRegistry,
    cwd: &std::path::Path,
    log_limit_bytes: usize,
    prompt: lca_permissions::SharedPrompt,
    dialogs: lca_permissions::SharedDialogs,
    ui_host: lca_protocol::ui::SharedUiHost,
    grants: &std::sync::Arc<std::sync::Mutex<lca_permissions::GrantStore>>,
    freshness: Option<std::sync::Arc<lca_tools::FileFreshnessTracker>>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let entries = match tree.list() {
        Ok(entries) => entries,
        Err(err) => {
            warnings.push(format!("warning: extension lockfile unreadable: {err}"));
            return warnings;
        }
    };
    if entries.is_empty() {
        return warnings;
    }
    let env = installed_environment(cwd, prompt, dialogs, grants);
    let mut host = lca_ext_host::ExtHost::for_product(log_limit_bytes, env).with_ui_host(ui_host);
    if let Some(freshness) = freshness {
        host = host.with_freshness(freshness);
    }
    for (name, entry) in entries {
        // A data-only package (ADR-0030) carries no component: the host
        // reads its `resources/` directly (skills), so there is nothing to
        // register. A missing file in a package that carries a component is
        // damage and gets the same repair warning as a changed file (gh #727).
        let manifest = match tree.manifest(&name) {
            Ok(manifest) => manifest,
            Err(err) => {
                warnings.push(format!("warning: skipping `{name}`: {err}"));
                continue;
            }
        };
        let data_only =
            lca_ext_host::Manifest::parse(&manifest).is_ok_and(|parsed| parsed.worlds.is_empty());
        let bytes = match tree.component(&name, &entry.digest) {
            Ok(bytes) => bytes,
            Err(lca_registry::Error::DigestMismatch { .. }) => {
                warnings.push(format!(
                    "warning: skipping `{name}`: its file changed after you installed it. Repair it: lca ext update {name}"
                ));
                continue;
            }
            Err(_) if data_only => continue,
            Err(_) => {
                warnings.push(format!(
                    "warning: skipping `{name}`: its file changed after you installed it. Repair it: lca ext update {name}"
                ));
                continue;
            }
        };
        let copy = lca_ext_host::CompiledCopy::new(tree.compiled_dir(&name), &entry.digest);
        match host.load_installed(&bytes, &manifest, &copy) {
            Ok(handle) => registry.register(std::sync::Arc::new(handle)),
            Err(err) => warnings.push(format!("warning: skipping `{name}`: {err}")),
        }
    }
    warnings
}

/// Load one-run `-e` components (gh #70): local `.wasm` files resolve
/// beside their manifests and register like installed extensions (same
/// host, same consent). Directories are data-only packages (their
/// skills ride `--skill`, resolved in `run`); anything else refuses
/// out loud - remote references belong to `lca ext install`.
#[allow(clippy::too_many_arguments)] // the same shape as `assemble`: one explicit list, each arg used once at one call site.
pub fn load_extra(
    registry: &mut lca_core::ExtensionRegistry,
    cwd: &std::path::Path,
    log_limit_bytes: usize,
    prompt: lca_permissions::SharedPrompt,
    dialogs: lca_permissions::SharedDialogs,
    ui_host: lca_protocol::ui::SharedUiHost,
    grants: &std::sync::Arc<std::sync::Mutex<lca_permissions::GrantStore>>,
    paths: &[std::path::PathBuf],
    freshness: Option<std::sync::Arc<lca_tools::FileFreshnessTracker>>,
) {
    if paths.is_empty() {
        return;
    }
    let mut host = crate::project_ext::guest_host(
        cwd,
        log_limit_bytes,
        prompt,
        dialogs,
        ui_host,
        grants,
        freshness,
    );
    for path in paths {
        // Resolve from the working directory, like `@file` does.
        let full = if path.is_absolute() {
            path.clone()
        } else {
            cwd.join(path)
        };
        if full.is_dir() {
            // Data-only by design (ADR-0030): no component to link.
            // Skills already merged via `--skill` in `run`.
            continue;
        }
        if !full.is_file() {
            eprintln!(
                "warning: -e {}: no such file (remote references belong to `lca ext install`)",
                path.display()
            );
            continue;
        }
        let resolved = match lca_registry::resolve_local(&full, None) {
            Ok(resolved) => resolved,
            Err(err) => {
                eprintln!("warning: -e {}: {err}", path.display());
                continue;
            }
        };
        match host.load(&resolved.component, &resolved.manifest) {
            Ok(handle) => registry.register(std::sync::Arc::new(handle)),
            Err(err) => eprintln!("warning: -e {}: {err}", path.display()),
        }
    }
}

/// The consent answer, read from standard input: one line, then Enter.
///
/// This is the seam [`confirm_with`] is tested through - both callers share
/// this one function, so the line rule below covers the install grant and
/// `ext update`'s capability widening alike.
pub(super) fn confirm(prompt: &str) -> bool {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout();
    confirm_with(prompt, &mut stdin, &mut stdout)
}

/// Reads a consent answer from `reader`, writing `prompt` to `writer` once
/// per line asked (the gh #24 seam; the reader is injectable so the rule
/// can be pinned without a terminal).
///
/// The platform's own line discipline does the echo and requires Enter, so
/// a keystroke is only an answer once its line is finished: a line with no
/// terminator means end of input, not agreement. Both `\n` and `\r` end a
/// line - a console a previous process left in raw mode has no line
/// discipline and delivers Enter as `\r` alone, so waiting for `\n` would
/// hang the one prompt that must never hang (in that mode Ctrl+C is a
/// literal byte, which leaves no way out). `\r\n` is one terminator, not
/// two. Trimmed, case-insensitive `y`/`yes` confirms; `n`/`no` and the
/// empty line decline; end of input declines (an unattended run never
/// writes without consent); anything else is asked again.
pub fn confirm_with(
    prompt: &str,
    reader: &mut impl std::io::BufRead,
    writer: &mut impl std::io::Write,
) -> bool {
    // The `\n` half of a `\r\n` pair, dropped when the next line starts.
    // It is carried across lines instead of being checked at the end of
    // the one before it: checking needs a peek, and a peek on an idle
    // terminal is a blocking wait for a keystroke nobody is going to type
    // - the hang this whole fix exists to prevent.
    let mut drop_lf = false;
    loop {
        let _ = write!(writer, "{prompt}");
        let _ = writer.flush();
        // No line came back: input ended - or failed - before any
        // terminator, so half an answer was submitted and nothing is
        // granted. An unattended run never writes without consent.
        let Some(line) = read_answer_line(reader, &mut drop_lf) else {
            return false;
        };
        match String::from_utf8_lossy(&line)
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "y" | "yes" => return true,
            "n" | "no" | "" => return false,
            // Anything else is not an answer: ask again, the way the old
            // key loop ignored a key it did not know.
            _ => {}
        }
    }
}

/// One answer line: the bytes before its terminator, consumed with it.
/// `None` when the input ends without one - that is a half-line nobody
/// submitted, not an answer.
///
/// Enter arrives as a bare `\r` on a console left in raw mode (no line
/// discipline to translate it) and as `\r\n` from a canonical one, so both
/// end a line, and the pair is one terminator. The `\n` half is consumed
/// here - on the line *after* the `\r` that announced it, via `drop_lf` -
/// because reading ahead for it at this end would block.
fn read_answer_line(reader: &mut impl std::io::BufRead, drop_lf: &mut bool) -> Option<Vec<u8>> {
    let mut line: Vec<u8> = Vec::new();
    loop {
        let byte = next_byte(reader)?;
        if *drop_lf {
            *drop_lf = false;
            if byte == b'\n' {
                continue;
            }
        }
        match byte {
            b'\n' => return Some(line),
            b'\r' => {
                *drop_lf = true;
                return Some(line);
            }
            byte => line.push(byte),
        }
    }
}

/// The next byte, or `None` once the input is exhausted. A read that
/// fails ends the line the same way: there is no answer to read, and the
/// caller declines.
fn next_byte(reader: &mut impl std::io::BufRead) -> Option<u8> {
    let buffer = reader.fill_buf().ok()?;
    let &byte = buffer.first()?;
    reader.consume(1);
    Some(byte)
}

pub(super) fn short_digest(digest: &str) -> &str {
    digest.get(7..19).unwrap_or(digest)
}

/// Map a resolution error to an exit code: a bad reference or manifest
/// is the caller's (usage), everything else is the environment
/// (internal).
pub(super) fn error_code(err: &lca_registry::Error) -> i32 {
    match err {
        lca_registry::Error::Invalid(_) | lca_registry::Error::Corrupt(_) => crate::exit::USAGE,
        _ => crate::exit::INTERNAL,
    }
}

/// The refusal when offline mode is asked to reach the network for an
/// extension (gh #71, gh #673): one copy for the CLI and the TUI hub.
pub(crate) const OFFLINE_REMOTE_REFUSAL: &str =
    "--offline refuses remote extension installs and updates; run without --offline";

/// Dispatch one `lca ext ...` invocation; returns the exit code.
pub async fn run(cmd: ExtCmd, offline: bool) -> i32 {
    // gh #71: `--offline` refuses installs and updates that need the
    // network, before any request; an existing local path stays usable.
    if offline {
        let remote = match &cmd {
            ExtCmd::Install { reference, .. } => !std::path::Path::new(reference).exists(),
            ExtCmd::Update { .. } => true,
            _ => false,
        };
        if remote {
            eprintln!("error: {OFFLINE_REMOTE_REFUSAL}");
            return crate::exit::USAGE;
        }
    }
    let tree = install_tree();
    match cmd {
        ExtCmd::Install {
            reference,
            manifest,
            yes,
        } => match lca_registry::resolve(&reference, manifest.as_deref()).await {
            Ok(resolved) => install(resolved, tree, yes),
            Err(err) => {
                eprintln!("error: {err}");
                error_code(&err)
            }
        },
        ExtCmd::Update { name, all, yes } => update(&tree, name, all, yes).await,
        ExtCmd::Remove { name } => {
            // R5: accept the name, the source ref, or a digest prefix.
            let name = match resolve_installed(&tree, &name) {
                Ok(Some(name)) => name,
                Ok(None) => {
                    not_installed(&tree, &name);
                    return crate::exit::USAGE;
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    return crate::exit::USAGE;
                }
            };
            // ADR-0030: state is wiped on uninstall (it is the extension's
            // own scratch, not something a reinstall should inherit).
            let removed = tree.remove(&name);
            match removed {
                Ok(true) => {
                    let _ = std::fs::remove_dir_all(crate::data_dir().join("state").join(&name));
                    println!("removed {name}");
                    crate::exit::OK
                }
                Ok(false) => {
                    eprintln!("error: `{name}` is not installed");
                    crate::exit::USAGE
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    crate::exit::INTERNAL
                }
            }
        }
        ExtCmd::Info { name } => info(&tree, &name),
        ExtCmd::Enable { name } => set_enabled(&name, true),
        ExtCmd::Disable { name } => set_enabled(&name, false),
        ExtCmd::Config { name, filters } => config(&tree, &name, &filters),
        ExtCmd::State { cmd } => match cmd {
            StateCmd::Clear { name } => clear_state(&name),
        },
        ExtCmd::GrantPath {
            name,
            scope,
            path,
            read_write,
        } => super::manage::grant_path(&name, &scope, &path, read_write),
        ExtCmd::RevokePath { name, scope } => super::manage::revoke_path(&name, &scope),
        ExtCmd::Paths { name } => super::manage::paths(name),
        ExtCmd::List => list(&tree),
    }
}

/// Compile an installed extension now so its first start loads the saved copy
/// (gh #770). A failure is a warning, never a failed install: the next start
/// compiles as before.
pub(crate) fn prepare_installed(tree: &InstallTree, name: &str) -> Vec<String> {
    let Ok(Some(entry)) = tree.entry(name) else {
        return Vec::new();
    };
    let Ok(bytes) = tree.component(name, &entry.digest) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if bytes.len() > 5 * 1024 * 1024 {
        lines.push(format!(
            "Preparing `{name}` for this computer. This happens once per version."
        ));
    }
    let copy = lca_ext_host::CompiledCopy::new(tree.compiled_dir(name), entry.digest.clone());
    if let Err(err) = lca_ext_host::prepare(&bytes, &copy) {
        lines.push(format!(
            "warning: could not prepare `{name}` for this computer: {err}"
        ));
    }
    lines
}

/// Validate, show consent, then write (FR-DIST-4's delete never needs
/// to fire: resolution verified before we got here).
fn install(resolved: Resolved, tree: InstallTree, yes: bool) -> i32 {
    // Manifest validation is the same parser the loader uses, so an
    // install that passes here loads later (one parser, one truth).
    let parsed = match parse_manifest_strict(&resolved.manifest) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("error: {err}");
            return crate::exit::USAGE;
        }
    };
    let lines = match lca_registry::consent_lines(&resolved.manifest) {
        Ok(lines) => lines,
        Err(err) => {
            eprintln!("error: {err}");
            return error_code(&err);
        }
    };
    let (name, version, abi, description) = parsed;
    println!("{name} {version} (abi {abi})");
    if !description.is_empty() {
        println!("{description}");
    }
    if lines.is_empty() {
        println!("This extension requests no capabilities.");
    } else {
        println!("It asks for:");
        for line in &lines {
            println!("  - {line}");
        }
    }
    if !yes && !confirm("Allow these capabilities? [y/N] ") {
        println!("aborted; nothing was written");
        return crate::exit::OK;
    }
    match tree.install(resolved) {
        Ok(entry) => {
            println!(
                "installed {} {} ({})",
                name,
                entry.version,
                short_digest(&entry.digest)
            );
            for line in prepare_installed(&tree, &name) {
                println!("{line}");
            }
            crate::exit::OK
        }
        Err(err) => {
            eprintln!("error: {err}");
            error_code(&err)
        }
    }
}

/// (name, version, abi, description) out of the manifest, through the
/// loader's parser so validation stays single-sourced.
///
/// `lca_ext_host::Manifest::parse` is the authority: it checks the
/// identifier rules, the ABI line, every capability declaration, the
/// credential namespace, and oauth-requires-net. An install that passes
/// here loads later, and - critically - a manifest whose `name` is not a
/// legal identifier is refused before `InstallTree::install` ever joins it
/// onto the filesystem.
/// Why a manifest failed the install-time validation pass (the loader's
/// parser is the authority; this wraps it and the host window check).
#[derive(Debug, thiserror::Error)]
pub(crate) enum ManifestError {
    /// The loader's own parse/validation failure.
    #[error("{0}")]
    Load(#[from] lca_ext_host::LoadError),
    /// The declared ABI line is outside this host's window (FR-EXT-8).
    #[error("manifest targets ABI {declared}, outside this host's supported window ({window})")]
    Abi {
        /// The declared `major.minor`.
        declared: String,
        /// The accepted window, named so the message says what to build for.
        window: &'static str,
    },
}

pub(super) fn parse_manifest_strict(
    manifest: &str,
) -> Result<(String, String, String, String), ManifestError> {
    let parsed = lca_ext_host::Manifest::parse(manifest)?;
    if !parsed.abi_in_window() {
        return Err(ManifestError::Abi {
            declared: parsed.abi.clone(),
            window: lca_ext_host::SUPPORTED_ABI_WINDOW,
        });
    }
    // `description` is display-only and not part of the loader's contract.
    let description = manifest
        .parse::<toml::Value>()
        .ok()
        .and_then(|value| {
            value
                .get("description")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    Ok((parsed.name, parsed.version, parsed.abi, description))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const COMPONENT: &[u8] =
        include_bytes!("../../../../extensions/conformance/fixtures/tool-world.wasm");
    const MANIFEST: &str =
        "name = \"conformance\"\nversion = \"0.1.0\"\nabi = \"0.7\"\nworlds = [\"tool\"]\n";

    // Verifies: gh #770 - a component whose bytes changed after install is
    // returned as a loader warning, not printed to stderr.
    #[test]
    fn the_loader_returns_the_changed_file_warning() {
        let root = lca_testkit::scratch_path("gh770-loader-warning");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let pkg = root.join("pkg");
        std::fs::create_dir_all(&pkg).expect("mkdir pkg");
        std::fs::write(pkg.join("extension.toml"), MANIFEST).expect("manifest");
        let component = pkg.join("conformance.wasm");
        std::fs::write(&component, COMPONENT).expect("component");
        let resolved = lca_registry::resolve_local(&component, None).expect("resolves");
        let tree = InstallTree::new(root.join("extensions"));
        let entry = tree.install(resolved).expect("installs");
        let installed = tree.component_path("conformance", &entry.digest);
        let mut changed = std::fs::read(&installed).expect("read installed");
        changed[0] ^= 0xff;
        std::fs::write(&installed, changed).expect("tamper");
        let grants = Arc::new(Mutex::new(
            lca_permissions::GrantStore::open(&root.join("grants.json")).expect("store"),
        ));
        let mut registry = lca_core::ExtensionRegistry::new();
        let warnings = load_installed_in(
            &tree,
            &mut registry,
            &root,
            4096,
            lca_permissions::SharedPrompt::default(),
            lca_permissions::SharedDialogs::default(),
            lca_protocol::ui::SharedUiHost::default(),
            &grants,
            None,
        );
        assert!(
            warnings
                .iter()
                .any(|line| line.contains("its file changed after you installed it")),
            "{warnings:?}"
        );
    }
}
