//! Startup trust overrides (gh #80, FR-PERM-28): the CLI flags plus
//! the configured fallback applied onto ADR-0039 before the config
//! merge. Split from `lib.rs` under the workspace's 1,200-line file
//! ceiling.

use std::collections::BTreeMap;
use std::path::Path;

use lca_config::{Config, LoadInput};
use lca_permissions::GrantStore;

use super::{CliFlags, config_file};

/// Apply the CLI trust overrides plus the configured fallback onto
/// ADR-0039 (gh #80, FR-PERM-28). Runs before the config merge so the
/// project-file gate sees the trust `-a` (and an `always` fallback)
/// grants for the session:
/// - `-a` trusts for the session; `-na` forces process-wide distrust.
/// - else the stored decision stands and `default` (the merged
///   `trust.default_project`) is the fallback: `always` trusts for
///   the session, `never` refuses the ask.
///
/// An explicit trust answer mid-run still overrides the startup
/// default (the `/trust` hook lifts forced distrust when told to).
pub fn apply_startup_trust(store: &mut GrantStore, cwd: &Path, flags: &CliFlags, default: &str) {
    if flags.approve {
        store.trust_for_session(cwd);
        return;
    }
    if flags.no_approve {
        store.set_force_untrusted(true);
        store.distrust_for_session(cwd);
        return;
    }
    if store.is_trust_stored(cwd) {
        return;
    }
    match default {
        "always" => store.trust_for_session(cwd),
        "never" => store.distrust_for_session(cwd),
        _ => {}
    }
}

/// Whether this run trusts `cwd`, for a command that has no session store of its own (gh #716):
/// the flags, then the stored decision, then `trust.default_project`, as in a session.
pub(crate) fn run_trusts(cwd: &Path, flags: &CliFlags) -> bool {
    run_trusts_in(&crate::data_dir(), cwd, flags, &trust_default_fallback())
}

fn run_trusts_in(data: &Path, cwd: &Path, flags: &CliFlags, default: &str) -> bool {
    if flags.no_approve {
        return false;
    }
    if flags.approve {
        return true;
    }
    // A store that cannot be read trusts nothing.
    let Ok(mut store) = GrantStore::open(&data.join("grants.json")) else {
        return false;
    };
    apply_startup_trust(&mut store, cwd, flags, default);
    store.is_trusted_here(cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #716 - a command that opens its own store follows the same
    // flag-then-stored-then-default order as a session.
    #[test]
    fn a_command_without_a_session_follows_the_same_order() {
        let root = lca_testkit::scratch_path("lca-716-run-trusts");
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        let stored = root.join("stored");
        let plain = root.join("plain");
        std::fs::create_dir_all(&data).expect("mkdir");
        std::fs::create_dir_all(&stored).expect("mkdir");
        std::fs::create_dir_all(&plain).expect("mkdir");
        let mut seed = GrantStore::open(&data.join("grants.json")).expect("open");
        seed.set_trusted(&stored, true).expect("trust stored");
        drop(seed);
        let check = |cwd: &Path, approve: bool, no_approve: bool, default: &str| {
            let flags = CliFlags {
                approve,
                no_approve,
                ..CliFlags::default()
            };
            run_trusts_in(&data, cwd, &flags, default)
        };
        assert!(check(&stored, false, false, "ask"), "stored trust");
        assert!(!check(&plain, false, false, "ask"), "untrusted by default");
        assert!(check(&plain, false, false, "always"), "default always");
        assert!(check(&plain, true, false, "ask"), "--approve");
        assert!(!check(&stored, false, true, "ask"), "--no-approve");
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// The configured trust fallback ahead of the merge (gh #80): peeks at
/// the user file only, since a project file cannot set it (FR-CFG-7).
/// An unreadable user file falls back to `ask` here - the full merge
/// reports it loudly right after.
pub fn trust_default_fallback() -> String {
    lca_config::Config::load(&lca_config::LoadInput {
        user_file: config_file().exists().then(config_file),
        env: lca_config::collect_env(),
        ..Default::default()
    })
    .map(|peek| peek.trust_default_project().to_string())
    .unwrap_or_else(|_| "ask".to_string())
}

/// [`load_config_flags`] without command-line flags.
pub fn load_config(
    cwd: &Path,
    grants: &GrantStore,
    headless: bool,
    yolo: bool,
) -> anyhow::Result<Config> {
    load_config_flags(cwd, grants, headless, yolo, &CliFlags::default())
}

/// [`load_config`] with the command line's flag-layer values (`--models`
/// and friends, gh #8): the flags join the same precedence the `--yolo`
/// flag already rides, so `lca config` and `/settings` name the source.
pub fn load_config_flags(
    cwd: &Path,
    grants: &GrantStore,
    headless: bool,
    yolo: bool,
    cli: &CliFlags,
) -> anyhow::Result<Config> {
    let user_file = config_file();
    let user_file = user_file.exists().then_some(user_file);
    load_config_flags_with_user_file(cwd, grants, headless, yolo, cli, user_file.as_deref())
}

/// [`load_config_flags`] with an explicit user-file path (the testable half
/// used by the `/settings` live-cell refresh, gh #679).
pub(crate) fn load_config_flags_with_user_file(
    cwd: &Path,
    grants: &GrantStore,
    headless: bool,
    yolo: bool,
    cli: &CliFlags,
    user_file: Option<&Path>,
) -> anyhow::Result<Config> {
    let project_file = cwd.join(".lca").join("config.toml");
    let user_file = user_file.map(Path::to_path_buf);
    let mut flags: BTreeMap<String, String> = cli.layer();
    if yolo {
        // The flag is the loudest layer (FR-CFG-1's precedence): it beats
        // a config file that says `ask`.
        flags.insert("permissions.mode".to_string(), "yolo".to_string());
    }
    let input = LoadInput {
        flags,
        env: lca_config::collect_env(),
        project_file: project_file.is_file().then_some(project_file),
        // gh #80: session trust counts (a `-a` run and an `always`
        // fallback trust before this load). No caller holds session
        // trust at load time today except through `apply_startup_trust`,
        // so mid-run `/reload` newly picking up a trusted file is the
        // only behavior delta - and it beats the restart ADR-0039 noted.
        trusted: grants.is_trusted_here(cwd),
        user_file,
        headless,
    };
    Ok(Config::load(&input)?)
}
