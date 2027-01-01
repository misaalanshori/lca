//! `lca ext update|remove|info|list|enable|disable|config`, and the per-project
//! enable flag they share (FR-PROV-9, ADR-0030, gh #3, gh #59).
//!
//! Split out of `ext/mod.rs` at gate 11's 1,200-line ceiling (gh #543). The seam
//! is **an installed tree**: what is in it, what a query resolves to, updating
//! one (including the rename refusal and the capability-widening prompt gh #50
//! shares with `lca update --extensions`), removing it with its state bag
//! (ADR-0030), listing it, and toggling it per project. Nothing here writes a
//! newly resolved component - that is `install.rs`.

use lca_registry::{InstallTree, LockEntry, Resolved};

use super::install::{confirm, error_code, parse_manifest_strict, prepare_installed, short_digest};

/// Delete one extension's `state` bag (ADR-0030).
pub(super) fn clear_state(name: &str) -> i32 {
    clear_state_in(&crate::data_dir(), name)
}

/// The testable core of [`clear_state`]: the data dir is injected.
pub(super) fn clear_state_in(data: &std::path::Path, name: &str) -> i32 {
    let dir = data.join("state").join(name);
    if !dir.exists() {
        println!("{name}: no state to clear");
        return crate::exit::OK;
    }
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {
            println!("cleared {name} state");
            crate::exit::OK
        }
        Err(err) => {
            eprintln!("error: cannot clear state: {err}");
            crate::exit::INTERNAL
        }
    }
}

/// The total bytes in one extension's `state` bag (0 when absent).
pub(super) fn state_bytes(data: &std::path::Path, name: &str) -> u64 {
    let dir = data.join("state").join(name);
    std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter_map(|entry| entry.metadata().ok())
                .map(|meta| meta.len())
                .sum()
        })
        .unwrap_or(0)
}

/// Enable or disable an extension for the current project (FR-PROV-9,
/// SRDD's per-project enable/disable). The grant store is the same one
/// the loader reads through `extension_enabled`.
pub(super) fn set_enabled(name: &str, enabled: bool) -> i32 {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(err) => {
            eprintln!("error: cannot read the working directory: {err}");
            return crate::exit::INTERNAL;
        }
    };
    set_enabled_in(&crate::data_dir(), &cwd, name, enabled)
}

/// The testable core of [`set_enabled`]: the data dir and project are
/// injected so a test never touches the real store or the process cwd.
pub(super) fn set_enabled_in(
    data: &std::path::Path,
    cwd: &std::path::Path,
    name: &str,
    enabled: bool,
) -> i32 {
    let mut store = match lca_permissions::GrantStore::open(&data.join("grants.json")) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: cannot open the grant store: {err}");
            return crate::exit::INTERNAL;
        }
    };
    match set_extension_enabled(&mut store, cwd, name, enabled) {
        Ok(notice) => {
            println!("{notice}");
            crate::exit::OK
        }
        Err(err) => {
            eprintln!("error: {err}");
            crate::exit::INTERNAL
        }
    }
}

/// Switch one extension on or off for this project, in the store the caller holds (gh #724).
/// The interface passes its own, the command line the one it opened. Returns the notice to show.
pub fn set_extension_enabled(
    store: &mut lca_permissions::GrantStore,
    cwd: &std::path::Path,
    name: &str,
    enabled: bool,
) -> Result<String, String> {
    // gh #139: `builtin:` is pi's spelling for a first-party extension,
    // not a second record — the loader reads the plain name.
    let name = name.strip_prefix("builtin:").unwrap_or(name);
    store
        .set_extension_enabled(cwd, name, enabled)
        .map_err(|err| err.to_string())?;
    Ok(format!(
        "{} {name} for this project",
        if enabled { "enabled" } else { "disabled" }
    ))
}

/// `lca ext grant-path`: attach one exact path to an extension for the
/// current project (gh #5). Persisted per project and per extension in the
/// one grant store (`grants.json`), the same store ad hoc net grants use.
pub(super) fn grant_path(name: &str, scope: &str, path: &std::path::Path, read_write: bool) -> i32 {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(err) => {
            eprintln!("error: cannot read the working directory: {err}");
            return crate::exit::INTERNAL;
        }
    };
    match grant_path_in(&crate::data_dir(), &cwd, name, scope, path, read_write) {
        Ok(notice) => {
            println!("{notice}");
            crate::exit::OK
        }
        Err(err) => {
            eprintln!("error: {err}");
            crate::exit::USAGE
        }
    }
}

/// The testable core of [`grant_path`]: the data dir and project are injected.
pub(super) fn grant_path_in(
    data: &std::path::Path,
    cwd: &std::path::Path,
    name: &str,
    scope: &str,
    path: &std::path::Path,
    read_write: bool,
) -> Result<String, String> {
    let mut store = lca_permissions::GrantStore::open(&data.join("grants.json"))
        .map_err(|err| format!("cannot open the grant store: {err}"))?;
    let mode = if read_write {
        lca_permissions::FsMode::ReadWrite
    } else {
        lca_permissions::FsMode::Read
    };
    store
        .approve_fs_path(cwd, name, scope, path, mode)
        .map_err(|err| err.to_string())?;
    let grant = store
        .fs_path_grants(cwd, name)
        .into_iter()
        .find(|grant| grant.scope == scope)
        .ok_or_else(|| format!("the grant for `{name}` scope `{scope}` did not persist"))?;
    let mode_text = if read_write { "read-write" } else { "read" };
    let line = lca_registry::fs_path_grant_line(name, scope, &grant.path, mode_text)
        .map_err(|err| err.to_string())?;
    Ok(format!(
        "{line}\nattached for this project; revoke with: lca ext revoke-path {name} {scope}"
    ))
}

/// `lca ext revoke-path`: remove one attached path grant for this project.
pub(super) fn revoke_path(name: &str, scope: &str) -> i32 {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(err) => {
            eprintln!("error: cannot read the working directory: {err}");
            return crate::exit::INTERNAL;
        }
    };
    match revoke_path_in(&crate::data_dir(), &cwd, name, scope) {
        Ok(notice) => {
            println!("{notice}");
            crate::exit::OK
        }
        Err(err) => {
            eprintln!("error: {err}");
            crate::exit::USAGE
        }
    }
}

/// The testable core of [`revoke_path`].
pub(super) fn revoke_path_in(
    data: &std::path::Path,
    cwd: &std::path::Path,
    name: &str,
    scope: &str,
) -> Result<String, String> {
    let mut store = lca_permissions::GrantStore::open(&data.join("grants.json"))
        .map_err(|err| format!("cannot open the grant store: {err}"))?;
    if !store
        .fs_path_grants(cwd, name)
        .iter()
        .any(|grant| grant.scope == scope)
    {
        return Err(format!(
            "{name} has no path grant for scope `{scope}` in this project"
        ));
    }
    store
        .revoke_fs_path(cwd, name, scope)
        .map_err(|err| err.to_string())?;
    Ok(format!(
        "revoked {name}'s path grant for scope `{scope}`; the next fs call will refuse it"
    ))
}

/// `lca ext paths [name]`: list ad hoc path grants attached for this project.
pub(super) fn paths(name: Option<String>) -> i32 {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(err) => {
            eprintln!("error: cannot read the working directory: {err}");
            return crate::exit::INTERNAL;
        }
    };
    match paths_in(&crate::data_dir(), &cwd, name.as_deref()) {
        Ok(lines) if lines.is_empty() => {
            match name {
                Some(name) => println!("no ad hoc path grants for {name} in this project"),
                None => println!("no ad hoc path grants in this project"),
            }
            crate::exit::OK
        }
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            crate::exit::OK
        }
        Err(err) => {
            eprintln!("error: {err}");
            crate::exit::INTERNAL
        }
    }
}

/// The testable core of [`paths`].
pub(super) fn paths_in(
    data: &std::path::Path,
    cwd: &std::path::Path,
    filter: Option<&str>,
) -> Result<Vec<String>, String> {
    let store = lca_permissions::GrantStore::open(&data.join("grants.json"))
        .map_err(|err| format!("cannot open the grant store: {err}"))?;
    Ok(store
        .all_fs_path_grants(cwd)
        .into_iter()
        .filter(|(extension, _)| filter.is_none_or(|name| name == extension))
        .map(|(extension, grant)| {
            format!(
                "{extension} scope `{}` -> {} ({})",
                grant.scope,
                grant.path.display(),
                match grant.mode {
                    lca_permissions::FsMode::Read => "read",
                    lca_permissions::FsMode::ReadWrite => "read-write",
                }
            )
        })
        .collect())
}

/// `lca update --extensions`: every installed extension, yes to
/// capability widening alike (gh #50 reuses the non-interactive
/// `ext update --all` path).
pub async fn update_all(tree: &InstallTree) -> i32 {
    update(tree, None, true, true).await
}

fn resources_match(installed: &[(String, Vec<u8>)], incoming: &[(String, Vec<u8>)]) -> bool {
    let mut left: Vec<&(String, Vec<u8>)> = installed.iter().collect();
    let mut right: Vec<&(String, Vec<u8>)> = incoming.iter().collect();
    left.sort_by(|a, b| a.0.cmp(&b.0));
    right.sort_by(|a, b| a.0.cmp(&b.0));
    left.len() == right.len() && left.iter().zip(right.iter()).all(|(a, b)| a == b)
}

fn manifest_version(manifest: &str) -> String {
    manifest
        .parse::<toml::Value>()
        .ok()
        .and_then(|value| {
            value
                .get("version")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .filter(|version| !version.is_empty())
        .unwrap_or_else(|| "?".to_string())
}

/// The line naming which parts of the package changed (gh #727).
fn describe_change(
    tree: &InstallTree,
    name: &str,
    entry: &LockEntry,
    installed_manifest: &str,
    resolved: &Resolved,
) -> String {
    let component_changed = !resolved.component.is_empty() && resolved.digest != entry.digest;
    let manifest_changed = resolved.manifest != installed_manifest;
    let resources_changed = match tree.resources(name) {
        Ok(installed) => !resources_match(&installed, &resolved.resources),
        Err(_) => true,
    };
    let mut parts = Vec::new();
    if component_changed {
        parts.push("component");
    }
    if manifest_changed {
        parts.push("manifest");
    }
    if resources_changed {
        parts.push("resources");
    }
    if parts.is_empty() {
        return format!("{name}: the installed files changed since the install");
    }
    let old = if entry.version.trim().is_empty() {
        "?"
    } else {
        entry.version.trim()
    };
    let new = manifest_version(&resolved.manifest);
    let versions = if new != old {
        format!("{old} -> {new}")
    } else {
        format!("still {old}")
    };
    let mut list = String::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            if index + 1 == parts.len() {
                list.push_str(" and ");
            } else {
                list.push_str(", ");
            }
        }
        list.push_str(part);
    }
    format!("{name}: {list} changed ({versions})")
}

pub(super) async fn update(tree: &InstallTree, name: Option<String>, all: bool, yes: bool) -> i32 {
    let names: Vec<String> = if all {
        match tree.list() {
            Ok(entries) => entries.into_iter().map(|(name, _)| name).collect(),
            Err(err) => {
                eprintln!("error: {err}");
                return crate::exit::INTERNAL;
            }
        }
    } else {
        match name {
            Some(name) => match resolve_installed(tree, &name) {
                Ok(Some(name)) => vec![name],
                Ok(None) => {
                    not_installed(tree, &name);
                    return crate::exit::USAGE;
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    return crate::exit::USAGE;
                }
            },
            None => {
                eprintln!("error: `ext update` needs a name or --all");
                return crate::exit::USAGE;
            }
        }
    };
    if names.is_empty() {
        println!("nothing is installed");
        return crate::exit::OK;
    }
    let mut code = crate::exit::OK;
    for name in names {
        let entry = match tree.entry(&name) {
            Ok(entry) => entry,
            Err(err) => {
                eprintln!("error: {err}");
                code = crate::exit::INTERNAL;
                continue;
            }
        };
        let Some(entry) = entry else {
            eprintln!("error: `{name}` is not installed");
            code = crate::exit::USAGE;
            continue;
        };
        if entry.source.contains("@sha256:") {
            println!("{name}: pinned by digest; reinstall to move");
            continue;
        }
        let resolved = match lca_registry::resolve(&entry.source, None).await {
            Ok(resolved) => resolved,
            Err(err) => {
                eprintln!("error: {name}: {err}");
                code = error_code(&err);
                continue;
            }
        };
        // Refuse a rename: installing under a different name would leave the
        // old lockfile entry (and its tree) orphaned.
        match parse_manifest_strict(&resolved.manifest) {
            Ok((resolved_name, ..)) if resolved_name == name => {}
            Ok((resolved_name, ..)) => {
                eprintln!(
                    "error: {name}: the update's manifest is named `{resolved_name}`; refusing to install under a different name"
                );
                code = crate::exit::USAGE;
                continue;
            }
            Err(err) => {
                eprintln!("error: {name}: {err}");
                code = crate::exit::USAGE;
                continue;
            }
        }
        // A tree that no longer matches its approval is never "up to date"
        // (gh #631, #727).
        let installed_manifest = tree.manifest(&name).unwrap_or_default();
        let intact = lca_registry::grant_hash(&installed_manifest)
            .is_ok_and(|hash| hash == entry.grant_hash)
            && (resolved.component.is_empty() || tree.component(&name, &entry.digest).is_ok());
        let same = tree
            .installed_package_digest(&name, &entry)
            .is_ok_and(|digest| digest == resolved.package_digest());
        if same && intact {
            println!("{name}: up to date ({})", short_digest(&entry.digest));
            continue;
        }
        println!(
            "{}",
            describe_change(tree, &name, &entry, &installed_manifest, &resolved)
        );
        // The approval is the lockfile's recorded hash, never the on-disk
        // manifest's own (gh #631): comparing the manifest to itself always
        // agrees, which is how a torn install applied widened grants without
        // asking. `update_consent` reads the tree, checks it against the
        // recorded approval, and only then asks whether the new version adds a
        // fact (FR-DIST-7).
        let approved = installed_manifest;
        match lca_registry::update_consent(&approved, &entry.grant_hash, &resolved.manifest) {
            Ok(lca_registry::Consent::Covered) => {
                println!(
                    "{name}: applying {} (grants unchanged)",
                    short_digest(&resolved.digest)
                );
                match tree.install(resolved) {
                    Ok(_) => {
                        for line in prepare_installed(tree, &name) {
                            println!("{line}");
                        }
                    }
                    Err(err) => {
                        eprintln!("error: {err}");
                        code = error_code(&err);
                    }
                }
            }
            Ok(consent) => {
                let lines = lca_registry::consent_lines(&resolved.manifest).unwrap_or_default();
                match consent {
                    lca_registry::Consent::Widened => {
                        println!("{name} now asks for MORE than you approved:")
                    }
                    // Unverified: the tree is not the approved one. Say which
                    // state it is, because "more than you approved" would be a
                    // guess - what is certain is that the installed files and
                    // the approval no longer agree.
                    _ => println!(
                        "{name}: the installed files do not match what you approved (an update may have been interrupted), so this asks again:"
                    ),
                }
                for line in &lines {
                    println!("  - {line}");
                }
                if yes || confirm(&format!("Apply the new capabilities for {name}? [y/N] ")) {
                    if let Err(err) = tree.install(resolved) {
                        eprintln!("error: {err}");
                        code = error_code(&err);
                    } else {
                        println!("updated {name}");
                        for line in prepare_installed(tree, &name) {
                            println!("{line}");
                        }
                    }
                } else {
                    println!("{name}: kept the installed version");
                }
            }
            Err(err) => {
                eprintln!("error: {name}: {err}");
                code = error_code(&err);
            }
        }
    }
    code
}

pub(super) fn info(tree: &InstallTree, query: &str) -> i32 {
    let name = match resolve_installed(tree, query) {
        Ok(Some(name)) => name,
        Ok(None) => {
            if builtin_names().contains(&query) {
                println!("{query}: built into this binary (native, unsandboxed)");
                println!("denials:  {}", tree.denial_count(query));
                return crate::exit::OK;
            }
            not_installed(tree, query);
            return crate::exit::USAGE;
        }
        Err(err) => {
            eprintln!("error: {err}");
            return crate::exit::USAGE;
        }
    };
    match tree.entry(&name) {
        Ok(Some(entry)) => {
            let manifest = tree.manifest(&name).unwrap_or_default();
            println!("{name} {} (abi {})", entry.version, entry.abi);
            println!("source:   {}", entry.source);
            if !entry.commit.is_empty() {
                println!("commit:   {}", entry.commit);
            }
            println!("digest:   {}", entry.digest);
            if !entry.package_digest.is_empty() {
                println!("package:  {}", entry.package_digest);
            }
            if matches!(
                tree.component(&name, &entry.digest),
                Err(lca_registry::Error::DigestMismatch { .. })
            ) {
                println!("file: changed after install");
            }
            println!("grants:   {}", entry.grant_hash);
            match lca_registry::consent_lines(&manifest) {
                Ok(lines) if lines.is_empty() => println!("consent:  (no capabilities)"),
                Ok(lines) => {
                    println!("consent:");
                    for line in lines {
                        println!("  - {line}");
                    }
                }
                Err(err) => println!("consent:  ({err})"),
            }
            // Gh #631: `grants` is the recorded approval and the lines above
            // come from the tree. When those two disagree the tree is not what
            // was approved (a torn update, a hand edit), and `ext update` will
            // ask again - better to say so here than to show both halves.
            if lca_registry::grant_hash(&manifest).is_ok_and(|hash| hash != entry.grant_hash) {
                println!(
                    "note:     the installed files do not match this approval; \
                     `lca ext update {name}` will ask again"
                );
            }
            // FR-EXT-9: the count that notices an extension trying
            // things it never declared.
            println!("denials:  {}", tree.denial_count(&name));
            // ADR-0030: the state bag is visible (and clearable).
            let state_bytes = state_bytes(&crate::data_dir(), &name);
            if state_bytes > 0 {
                println!("state:    {state_bytes} bytes (`lca ext state clear {name}`)");
            }
            if let Ok(cwd) = std::env::current_dir()
                && let Ok(store) =
                    lca_permissions::GrantStore::open(&crate::data_dir().join("grants.json"))
            {
                for grant in store.fs_path_grants(&cwd, &name) {
                    println!(
                        "path:     {} scope `{}` ({})",
                        grant.path.display(),
                        grant.scope,
                        match grant.mode {
                            lca_permissions::FsMode::Read => "read",
                            lca_permissions::FsMode::ReadWrite => "read-write",
                        }
                    );
                }
            }
            crate::exit::OK
        }
        Ok(None) => {
            // The resolver returned a name from the lockfile, so this is
            // only reachable on a race (removed between calls).
            eprintln!("error: `{name}` is not installed");
            crate::exit::USAGE
        }
        Err(err) => {
            eprintln!("error: {err}");
            crate::exit::INTERNAL
        }
    }
}

/// Resolve a user-typed extension query against the installed tree (R5):
/// the exact name, the source reference, the full digest, or a digest
/// prefix (full or short). An ambiguous prefix is an error naming the
/// matches; no match returns `Ok(None)` so the caller can print what does
/// exist.
pub(super) fn resolve_installed(tree: &InstallTree, query: &str) -> Result<Option<String>, String> {
    let entries = tree.list().map_err(|err| err.to_string())?;
    // Exact name wins outright, before any fuzzy matching.
    if let Some((name, _)) = entries.iter().find(|(name, _)| name == query) {
        return Ok(Some(name.clone()));
    }
    let query = query.trim();
    if query.is_empty() {
        return Ok(None);
    }
    let matches: Vec<&String> = entries
        .iter()
        .filter(|(_, entry)| {
            entry.source == query
                || entry.digest == query
                || short_digest(&entry.digest) == query
                || (!query.is_empty() && entry.digest.starts_with(query))
        })
        .map(|(name, _)| name)
        .collect();
    match matches.as_slice() {
        [] => Ok(None),
        [name] => Ok(Some((*name).clone())),
        many => Err(format!(
            "`{query}` is ambiguous; it matches {}. Use the exact name.",
            many.iter()
                .map(|name| format!("`{name}`"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// The "not installed" report (R5): name what does exist instead of a flat
/// refusal, so the owner's four-command transcript succeeds on attempt one.
pub(crate) fn not_installed(tree: &InstallTree, query: &str) {
    let mut known: Vec<String> = tree
        .list()
        .map(|entries| entries.into_iter().map(|(name, _)| name).collect())
        .unwrap_or_default();
    known.extend(builtin_names().iter().map(|name| (*name).to_string()));
    known.sort();
    known.dedup();
    if known.is_empty() {
        eprintln!(
            "error: `{query}` is not installed; nothing is installed yet \
             (install one with `lca ext install <ref>`)"
        );
    } else {
        eprintln!(
            "error: `{query}` is not installed. Known: {} (see `lca ext list`)",
            known.join(", ")
        );
    }
}

/// The first-party native extensions this build carries (labels only:
/// they have no lockfile record by design, ADR-0013).
pub(crate) fn builtin_names() -> Vec<&'static str> {
    let mut names = vec!["hooks-example", "native-cli-example"];
    if cfg!(feature = "bundled-openai-compat") {
        names.push("openai-compatible");
    }
    if cfg!(feature = "bundled-compaction-default") {
        names.push("compaction-default");
    }
    names
}

pub(super) fn list(tree: &InstallTree) -> i32 {
    let entries = match tree.list() {
        Ok(entries) => entries,
        Err(err) => {
            eprintln!("error: {err}");
            return crate::exit::INTERNAL;
        }
    };
    for (name, entry) in &entries {
        println!(
            "{name} {} (abi {}) {} {}",
            entry.version,
            entry.abi,
            short_digest(&entry.digest),
            entry.source
        );
    }
    // Gh #250: name the bundled extensions outright, marked so they
    // read apart from installed packages - the old count-only
    // summary hid which ones ship with the binary.
    for name in builtin_names() {
        println!("{name} (built-in, abi {})", lca_session::ABI_VERSION);
    }
    if entries.is_empty() && builtin_names().is_empty() {
        println!("nothing installed");
    }
    crate::exit::OK
}

#[cfg(test)]
mod path_grant_tests {
    use super::{grant_path_in, paths_in, revoke_path_in};

    // Verifies: gh #5 - the CLI attach core names the exact path/mode and
    // revoke hint, lists the grant, persists it across a reopen, and revoking
    // removes it.
    #[test]
    fn path_grants_attach_persist_list_and_revoke_in_the_shared_store() {
        let root = lca_testkit::scratch_path("lca-cli-path-grant");
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        let project = root.join("project");
        let attached = project.join("sessions");
        std::fs::create_dir_all(&data).expect("mkdir data");
        std::fs::create_dir_all(&attached).expect("mkdir sessions");

        let out = grant_path_in(
            &data,
            &project,
            "session-query",
            "sessions",
            &attached,
            false,
        )
        .expect("grant");
        let canonical = std::fs::canonicalize(&attached).expect("canonical");
        assert!(out.contains(canonical.to_string_lossy().as_ref()), "{out}");
        assert!(out.contains("fs scope `sessions`"), "{out}");
        assert!(out.contains("read `"), "{out}");
        assert!(
            out.contains("lca ext revoke-path session-query sessions"),
            "{out}"
        );

        let listed = paths_in(&data, &project, Some("session-query")).expect("paths");
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0],
            format!(
                "session-query scope `sessions` -> {} (read)",
                canonical.display()
            )
        );
        assert!(
            paths_in(&data, &project, Some("other-ext"))
                .expect("paths")
                .is_empty()
        );

        let notice = revoke_path_in(&data, &project, "session-query", "sessions").expect("revoke");
        assert!(
            notice.contains("revoked") && notice.contains("sessions"),
            "{notice}"
        );
        assert!(paths_in(&data, &project, None).expect("paths").is_empty());
        let missing = revoke_path_in(&data, &project, "session-query", "sessions")
            .expect_err("already revoked");
        assert!(missing.contains("no path grant"), "{missing}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
