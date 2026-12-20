//! Ad hoc filesystem path grants (gh #5): resolution confinement, the
//! state-directory rule, read vs read-write, persistence per project and
//! extension, and revocation.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use lca_permissions::{
    FsMode, FsPathGrant, GrantStore, ScopeGrant, ScopeRoots, ScopeViolationKind,
};

fn scratch(name: &str) -> std::path::PathBuf {
    let root = lca_testkit::scratch_path(&format!("lca-fs-adhoc-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    root
}

fn roots(root: &std::path::Path) -> ScopeRoots {
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    ScopeRoots {
        workspace: root.join("workspace"),
        private: root.join("private"),
        home_config: root.join("config"),
        temp: root.join("tmp"),
        state_dir: root.join("data"),
    }
}

fn fixed(entries: &[(&str, FsMode)]) -> Vec<ScopeGrant> {
    entries
        .iter()
        .map(|(name, mode)| ScopeGrant::parse(name, *mode).expect("known fixed scope"))
        .collect()
}

// Verifies: gh #5 - attaching a directory under a user-chosen scope resolves
// files inside it, and parent traversal/absolute paths leave the grant.
#[test]
fn an_attached_directory_resolves_under_its_scope_and_confines_children() {
    let root = scratch("attach-dir");
    let roots = roots(&root);
    let attached = root.join("attached");
    std::fs::create_dir_all(attached.join("sub")).expect("mkdir attached");
    std::fs::write(attached.join("sub/readme.txt"), "hello").expect("write");
    let grants = vec![FsPathGrant {
        scope: "docs".to_string(),
        path: std::fs::canonicalize(&attached).expect("canonical"),
        mode: FsMode::Read,
    }];
    let ok = roots
        .resolve_with_adhoc(&[], &grants, "docs", "sub/readme.txt", false)
        .expect("inside attached dir resolves");
    assert!(ok.starts_with(std::fs::canonicalize(&attached).unwrap()));
    let traversal = roots
        .resolve_with_adhoc(&[], &grants, "docs", "../workspace/x", false)
        .expect_err("traversal escapes");
    assert!(
        matches!(traversal.kind, ScopeViolationKind::Escape),
        "{traversal:?}"
    );
    let absolute = roots
        .resolve_with_adhoc(&[], &grants, "docs", "/etc/passwd", false)
        .expect_err("absolute refused");
    assert!(matches!(absolute.kind, ScopeViolationKind::Escape));
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #5 row - writing under a read grant refuses; read-write allows it.
#[test]
fn a_read_grant_refuses_write_and_a_read_write_grant_allows_it() {
    let root = scratch("modes");
    let roots = roots(&root);
    let attached = root.join("attached");
    std::fs::create_dir_all(&attached).expect("mkdir");
    let canonical = std::fs::canonicalize(&attached).expect("canonical");
    let read = vec![FsPathGrant {
        scope: "docs".to_string(),
        path: canonical.clone(),
        mode: FsMode::Read,
    }];
    let refused = roots
        .resolve_with_adhoc(&[], &read, "docs", "out.txt", true)
        .expect_err("read grant refuses write");
    assert!(
        matches!(refused.kind, ScopeViolationKind::ModeRefused),
        "{refused:?}"
    );
    let rw = vec![FsPathGrant {
        scope: "out".to_string(),
        path: canonical,
        mode: FsMode::ReadWrite,
    }];
    assert!(
        roots
            .resolve_with_adhoc(&[], &rw, "out", "out.txt", true)
            .is_ok()
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #5 row - a symlink inside the attached tree that points outside
// it is refused (including when planted after the attach).
#[cfg(unix)]
#[test]
fn a_symlink_escaping_the_attached_root_is_refused() {
    let root = scratch("symlink");
    let roots = roots(&root);
    let attached = root.join("attached");
    std::fs::create_dir_all(&attached).expect("mkdir");
    std::fs::write(root.join("workspace/outside.txt"), "secret").expect("write");
    std::os::unix::fs::symlink(root.join("workspace/outside.txt"), attached.join("escape"))
        .expect("symlink");
    let grants = vec![FsPathGrant {
        scope: "docs".to_string(),
        path: std::fs::canonicalize(&attached).expect("canonical"),
        mode: FsMode::Read,
    }];
    let err = roots
        .resolve_with_adhoc(&[], &grants, "docs", "escape", false)
        .expect_err("symlink out refused");
    assert!(matches!(err.kind, ScopeViolationKind::Escape), "{err:?}");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #5 - an explicitly attached path inside the agent state
// directory is reachable (sessions must be reachable somehow), while a
// non-attached state-dir path stays refused under fixed scopes and through an
// attached root outside the state dir.
#[test]
fn an_attached_state_dir_path_is_allowed_while_unattached_state_paths_stay_refused() {
    let root = scratch("state");
    let roots = roots(&root);
    let sessions = root.join("data").join("sessions").join("project-key");
    std::fs::create_dir_all(&sessions).expect("mkdir sessions");
    std::fs::write(sessions.join("log.jsonl"), "{}\n").expect("write log");

    // Fixed scope overlapping the state directory still refuses it.
    let fixed_home = fixed(&[("home-config", FsMode::Read)]);
    let overlap_roots = ScopeRoots {
        home_config: root.join("data"),
        ..roots.clone()
    };
    let err = overlap_roots
        .resolve_with_adhoc(
            &fixed_home,
            &[],
            "home-config",
            "sessions/project-key/log.jsonl",
            false,
        )
        .expect_err("fixed scope state path refused");
    assert!(
        matches!(err.kind, ScopeViolationKind::StateDirectory),
        "{err:?}"
    );

    // An attached root outside the state dir cannot reach into it.
    let outside = root.join("workspace");
    let outside_grant = vec![FsPathGrant {
        scope: "ws".to_string(),
        path: std::fs::canonicalize(&outside).expect("canonical"),
        mode: FsMode::Read,
    }];
    let err = roots
        .resolve_with_adhoc(
            &[],
            &outside_grant,
            "ws",
            "../data/sessions/project-key/log.jsonl",
            false,
        )
        .expect_err("escape into state dir refused");
    assert!(matches!(err.kind, ScopeViolationKind::Escape), "{err:?}");

    // Explicitly attaching the state-dir path succeeds.
    let attached = vec![FsPathGrant {
        scope: "sessions".to_string(),
        path: std::fs::canonicalize(&sessions).expect("canonical"),
        mode: FsMode::Read,
    }];
    let ok = roots
        .resolve_with_adhoc(&[], &attached, "sessions", "log.jsonl", false)
        .expect("attached state path resolves");
    assert!(ok.ends_with("log.jsonl"));
    // A read grant still refuses writes there.
    let refused = roots
        .resolve_with_adhoc(&[], &attached, "sessions", "new.jsonl", true)
        .expect_err("read only");
    assert!(matches!(refused.kind, ScopeViolationKind::ModeRefused));
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #5 - grants persist per project and per extension in the one
// grant store, survive a reload, and revoking removes access.
#[test]
fn path_grants_persist_per_project_and_extension_and_revoke_removes_them() {
    let root = scratch("store");
    std::fs::create_dir_all(root.join("project")).expect("mkdir project");
    std::fs::create_dir_all(root.join("other")).expect("mkdir other");
    let dir = root.join("attached");
    std::fs::create_dir_all(&dir).expect("mkdir attached");
    let project = root.join("project");
    let other = root.join("other");
    let store_path = root.join("grants.json");

    let mut store = GrantStore::open(&store_path).expect("open");
    store
        .approve_fs_path(&project, "session-query", "sessions", &dir, FsMode::Read)
        .expect("approve");
    store
        .approve_fs_path(&project, "other-ext", "data", &dir, FsMode::ReadWrite)
        .expect("approve other");
    let grants = store.fs_path_grants(&project, "session-query");
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].scope, "sessions");
    assert_eq!(grants[0].mode, FsMode::Read);
    assert_eq!(
        grants[0].path,
        std::fs::canonicalize(&dir).expect("canonical")
    );
    assert!(store.fs_path_grants(&project, "third-ext").is_empty());
    assert!(store.fs_path_grants(&other, "session-query").is_empty());
    let all = store.all_fs_path_grants(&project);
    assert_eq!(all.len(), 2, "{all:?}");

    drop(store);
    let reloaded = GrantStore::open(&store_path).expect("reload");
    assert_eq!(reloaded.fs_path_grants(&project, "session-query").len(), 1);
    assert!(reloaded.fs_path_grants(&other, "session-query").is_empty());
    let mut store = reloaded;
    store
        .revoke_fs_path(&project, "session-query", "sessions")
        .expect("revoke");
    assert!(store.fs_path_grants(&project, "session-query").is_empty());
    assert_eq!(
        store.fs_path_grants(&project, "other-ext").len(),
        1,
        "revoking one extension leaves the other alone"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #5 - invalid scope names (including a fixed name), a missing
// path, and an invalid extension name are refused by name, never stored.
#[test]
fn path_grant_validation_refuses_reserved_names_and_missing_paths() {
    let root = scratch("validate");
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    let dir = root.join("attached");
    std::fs::create_dir_all(&dir).expect("mkdir attached");
    let project = root.join("project");
    let mut store = GrantStore::open(&root.join("grants.json")).expect("open");

    let reserved = store
        .approve_fs_path(&project, "session-query", "workspace", &dir, FsMode::Read)
        .expect_err("fixed scope name reserved");
    assert!(reserved.to_string().contains("reserved fixed scope"));
    let invalid = store
        .approve_fs_path(&project, "session-query", "bad scope!", &dir, FsMode::Read)
        .expect_err("invalid scope name");
    assert!(invalid.to_string().contains("not a valid path scope name"));
    let missing = store
        .approve_fs_path(
            &project,
            "session-query",
            "sessions",
            &root.join("does-not-exist"),
            FsMode::Read,
        )
        .expect_err("missing path");
    assert!(
        missing
            .to_string()
            .contains("must exist before it can be attached")
            && missing.to_string().contains("does-not-exist"),
        "{missing}"
    );
    let bad_ext = store
        .approve_fs_path(&project, "BAD NAME", "sessions", &dir, FsMode::Read)
        .expect_err("invalid extension name");
    assert!(bad_ext.to_string().contains("not a valid extension name"));
    assert!(store.fs_path_grants(&project, "session-query").is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
