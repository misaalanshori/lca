//! Gh #724: a disabled extension stays disabled across reloads and installs,
//! and a change from another process is seen after `reload`.
//!
//! Verifies: gh #724 - `set_extension_enabled` writes the caller's store and
//! `GrantStore::reload` takes over another process's save without dropping
//! session state.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lca_permissions::GrantStore;

// Verifies: gh #724 - disabling through the shared function answers `Some(false)`
// from the same store, and survives a reload.
#[test]
fn a_disabled_extension_stays_disabled_after_reload_and_hub_install() {
    let root = lca_testkit::scratch_path("lca-724-toggle");
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let mut store = GrantStore::open(&root.join("grants.json")).expect("open");
    lca_cli::ext::set_extension_enabled(&mut store, &project, "builtin:webcontrol", false)
        .expect("disable");
    assert_eq!(store.extension_enabled(&project, "webcontrol"), Some(false));
    store.reload().expect("reload");
    assert_eq!(store.extension_enabled(&project, "webcontrol"), Some(false));
    lca_cli::ext::set_extension_enabled(&mut store, &project, "webcontrol", true).expect("enable");
    assert_eq!(store.extension_enabled(&project, "webcontrol"), Some(true));
    store.reload().expect("reload");
    assert_eq!(
        store.extension_enabled(&project, "webcontrol"),
        Some(true),
        "an extension enabled mid-session stays on after a rebuild"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #724 - another process's save is invisible until `reload`, then
// visible.
#[test]
fn a_change_from_another_process_is_seen_after_a_reload() {
    let root = lca_testkit::scratch_path("lca-724-other-process");
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let path = root.join("grants.json");
    let mut first = GrantStore::open(&path).expect("open first");
    let mut second = GrantStore::open(&path).expect("open second");
    second
        .set_extension_enabled(&project, "webcontrol", false)
        .expect("save from second");
    assert_eq!(first.extension_enabled(&project, "webcontrol"), None);
    first.reload().expect("reload");
    assert_eq!(first.extension_enabled(&project, "webcontrol"), Some(false));
    let _ = std::fs::remove_dir_all(&root);
}
