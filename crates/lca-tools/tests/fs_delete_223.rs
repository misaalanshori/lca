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
