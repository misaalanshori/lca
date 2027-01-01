//! gh #223: the `fs` capability's `delete` operation, so an atomic
//! multi-file patch tool can remove a file through the same scoped
//! capability that reads and writes one.
//!
//! Verifies: a read-write workspace scope deletes a file, a read-only
//! grant refuses the delete, a traversal never escapes the scope, a
//! missing file is `not-found`, and an undeclared capability is refused.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_protocol::CapabilityError;

struct Allow;
impl lca_permissions::PermissionPrompt for Allow {
    fn ask(&mut self, _a: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _d: &lca_permissions::ProposalDiff) -> bool {
        true
    }
}

fn engine(
    tag: &str,
    grants: lca_tools::CapabilityGrants,
) -> (std::path::PathBuf, lca_tools::Capabilities) {
    let root = std::env::temp_dir().join(format!("lca-223-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let prompt: Arc<Mutex<dyn lca_permissions::PermissionPrompt>> = Arc::new(Mutex::new(Allow));
    let store = Arc::new(Mutex::new(
        lca_permissions::GrantStore::open(&root.join("grants.json")).unwrap(),
    ));
    let cap = lca_tools::Capabilities::new(
        "patch",
        grants,
        lca_permissions::ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt,
        store,
        root.join("workspace"),
        None,
    );
    (root, cap)
}

fn workspace_grants(mode: lca_permissions::FsMode) -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        fs: vec![lca_permissions::ScopeGrant::parse("workspace", mode).unwrap()],
        fs_declared: true,
        ..Default::default()
    }
}

// Verifies: gh #223 - a read-write workspace grant removes a file and the
// file is gone from disk.
#[test]
fn fs_delete_removes_a_file_inside_the_read_write_workspace() {
    let (root, cap) = engine("ok", workspace_grants(lca_permissions::FsMode::ReadWrite));
    let path = root.join("workspace/old.txt");
    std::fs::write(&path, "gone soon\n").unwrap();

    cap.fs_delete("workspace", "old.txt").expect("delete lands");

    assert!(!path.exists(), "the file is gone");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #223 - delete is a write-shaped operation, so a read-only
// grant refuses it and the file survives.
#[test]
fn fs_delete_is_refused_by_a_read_only_grant() {
    let (root, cap) = engine("read-only", workspace_grants(lca_permissions::FsMode::Read));
    let path = root.join("workspace/keep.txt");
    std::fs::write(&path, "keep me\n").unwrap();

    let err = cap.fs_delete("workspace", "keep.txt").expect_err("refused");
    assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");
    assert!(path.exists(), "the refused delete touched nothing");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #223 - a traversal path cannot aim delete outside the scope
// and the outside file survives.
#[test]
fn fs_delete_refuses_a_path_that_escapes_the_scope() {
    let (root, cap) = engine(
        "escape",
        workspace_grants(lca_permissions::FsMode::ReadWrite),
    );
    let outside = root.join("outside.txt");
    std::fs::write(&outside, "safe\n").unwrap();

    let err = cap
        .fs_delete("workspace", "../outside.txt")
        .expect_err("refused");
    assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");
    assert!(outside.exists(), "the outside file survives");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #223 - a missing file is a `not-found`, and a directory is
// refused rather than removed.
#[test]
fn fs_delete_refuses_a_missing_file_and_a_directory() {
    let (root, cap) = engine(
        "missing",
        workspace_grants(lca_permissions::FsMode::ReadWrite),
    );
    let missing = cap.fs_delete("workspace", "nope.txt").expect_err("missing");
    assert!(
        matches!(missing, CapabilityError::NotFound(_)),
        "{missing:?}"
    );

    std::fs::create_dir_all(root.join("workspace/dir")).unwrap();
    let dir = cap.fs_delete("workspace", "dir").expect_err("directory");
    assert!(matches!(dir, CapabilityError::Invalid(_)), "{dir:?}");
    assert!(
        root.join("workspace/dir").is_dir(),
        "the directory survives"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #223 - an extension whose manifest never declared `fs` is
// refused by name before touching the filesystem.
#[test]
fn fs_delete_is_refused_when_the_capability_is_undeclared() {
    let (root, cap) = engine("undeclared", lca_tools::CapabilityGrants::default());
    let path = root.join("workspace/file.txt");
    std::fs::write(&path, "untouched\n").unwrap();

    let err = cap.fs_delete("workspace", "file.txt").expect_err("refused");
    assert!(matches!(err, CapabilityError::NotGranted(_)), "{err:?}");
    assert!(path.exists(), "nothing was deleted");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #791 - deleting a symlink to a file removes the link itself
// and leaves the target's bytes untouched.
#[cfg(unix)]
#[test]
fn fs_delete_removes_a_link_to_a_file_and_keeps_the_target() {
    let (root, cap) = engine(
        "link-file",
        workspace_grants(lca_permissions::FsMode::ReadWrite),
    );
    let ws = root.join("workspace");
    std::fs::write(ws.join("AGENTS.md"), "rules\n").unwrap();
    std::os::unix::fs::symlink("AGENTS.md", ws.join("CLAUDE.md")).unwrap();

    cap.fs_delete("workspace", "CLAUDE.md")
        .expect("the link goes");

    assert_eq!(
        std::fs::read_to_string(ws.join("AGENTS.md")).unwrap(),
        "rules\n"
    );
    assert!(std::fs::symlink_metadata(ws.join("CLAUDE.md")).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #791 Windows twin - a file symlink can be deleted without
// touching its target; systems that refuse symlink creation skip the row.
#[cfg(windows)]
#[test]
fn fs_delete_removes_a_link_to_a_file_and_keeps_the_target_on_windows() {
    let (root, cap) = engine(
        "link-file-win",
        workspace_grants(lca_permissions::FsMode::ReadWrite),
    );
    let ws = root.join("workspace");
    std::fs::write(ws.join("AGENTS.md"), "rules\n").unwrap();
    if let Err(err) = std::os::windows::fs::symlink_file("AGENTS.md", ws.join("CLAUDE.md")) {
        if err.raw_os_error() == Some(1314) {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        panic!("symlink_file: {err}");
    }

    cap.fs_delete("workspace", "CLAUDE.md")
        .expect("the link goes");

    assert_eq!(
        std::fs::read_to_string(ws.join("AGENTS.md")).unwrap(),
        "rules\n"
    );
    assert!(std::fs::symlink_metadata(ws.join("CLAUDE.md")).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #791 - a link to a folder counts as a link and is removed,
// while the folder and its contents survive.
#[cfg(unix)]
#[test]
fn fs_delete_removes_a_link_to_a_folder_and_keeps_the_folder() {
    let (root, cap) = engine(
        "link-dir",
        workspace_grants(lca_permissions::FsMode::ReadWrite),
    );
    let ws = root.join("workspace");
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::write(ws.join("docs/keep.txt"), "keep\n").unwrap();
    std::os::unix::fs::symlink("docs", ws.join("link")).unwrap();

    cap.fs_delete("workspace", "link")
        .expect("the folder link goes");

    assert_eq!(
        std::fs::read_to_string(ws.join("docs/keep.txt")).unwrap(),
        "keep\n"
    );
    assert!(ws.join("docs").is_dir());
    assert!(std::fs::symlink_metadata(ws.join("link")).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #791 - a dangling link is a link, so delete removes it instead
// of reporting missing.
#[cfg(unix)]
#[test]
fn fs_delete_removes_a_dangling_link() {
    let (root, cap) = engine(
        "link-dangling",
        workspace_grants(lca_permissions::FsMode::ReadWrite),
    );
    let ws = root.join("workspace");
    std::os::unix::fs::symlink("missing-target", ws.join("dangling")).unwrap();

    cap.fs_delete("workspace", "dangling")
        .expect("the dangling link goes");

    assert!(std::fs::symlink_metadata(ws.join("dangling")).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #791 - only the last component is not resolved: a path whose
// parent is a link outside the scope is still refused, and the outside file
// and the link survive.
#[cfg(unix)]
#[test]
fn fs_delete_refuses_a_path_through_a_parent_link_outside_the_scope() {
    let (root, cap) = engine(
        "link-parent",
        workspace_grants(lca_permissions::FsMode::ReadWrite),
    );
    let ws = root.join("workspace");
    std::fs::create_dir_all(root.join("outside")).unwrap();
    std::fs::write(root.join("outside/victim.txt"), "safe\n").unwrap();
    std::os::unix::fs::symlink(root.join("outside"), ws.join("escape")).unwrap();

    let err = cap
        .fs_delete("workspace", "escape/victim.txt")
        .expect_err("parent link outside refused");
    assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");
    assert_eq!(
        std::fs::read_to_string(root.join("outside/victim.txt")).unwrap(),
        "safe\n"
    );
    assert!(std::fs::symlink_metadata(ws.join("escape")).is_ok());
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #791 - the last component must be a real name: empty, `.` and
// `..` are refused.
#[test]
fn fs_delete_refuses_empty_dot_and_dot_dot_last_components() {
    let (root, cap) = engine(
        "link-names",
        workspace_grants(lca_permissions::FsMode::ReadWrite),
    );
    for path in ["", ".", "..", "dir/.", "dir/..", "dir/"] {
        let err = cap.fs_delete("workspace", path).expect_err(path);
        assert!(
            matches!(err, CapabilityError::Invalid(_)),
            "{path}: {err:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}
