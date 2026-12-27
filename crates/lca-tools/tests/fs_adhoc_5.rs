//! Ad hoc filesystem path grants through the capability engine (gh #5):
//! attaching a path, read vs read-write, confinement, the state-directory
//! rule, revocation, and named denials.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_permissions::{
    FsMode, FsPathGrant, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots,
};
use lca_protocol::CapabilityError;
use lca_tools::{Capabilities, CapabilityGrants};

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _a: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _d: &ProposalDiff) -> bool {
        false
    }
}

struct Harness {
    root: std::path::PathBuf,
    project: std::path::PathBuf,
    store: Arc<Mutex<GrantStore>>,
    cap: Capabilities,
}

fn harness(tag: &str, grants: CapabilityGrants) -> Harness {
    let root = lca_testkit::scratch_path(&format!("lca-fs-adhoc-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).expect("store"),
    ));
    let project = root.join("workspace");
    let cap = Capabilities::new(
        "session-query",
        grants,
        ScopeRoots {
            workspace: project.clone(),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Allow)),
        store.clone(),
        project.clone(),
        None,
    );
    Harness {
        root,
        project,
        store,
        cap,
    }
}

fn empty_fs_declared() -> CapabilityGrants {
    CapabilityGrants {
        fs_declared: true,
        ..Default::default()
    }
}

fn grant_dir(h: &Harness, scope: &str, path: &std::path::Path, mode: FsMode) {
    h.store
        .lock()
        .unwrap()
        .approve_fs_path(&h.project, "session-query", scope, path, mode)
        .expect("approve path");
}

// Verifies: gh #5 row - attaching a directory then reading a file under it
// succeeds through the engine, and listing/stat use the same grant.
#[test]
fn attaching_a_directory_then_reading_a_file_under_it_succeeds() {
    let h = harness("read", empty_fs_declared());
    let attached = h.root.join("attached");
    std::fs::create_dir_all(attached.join("nested")).expect("mkdir");
    std::fs::write(attached.join("nested/hello.txt"), "attached content").expect("write");
    grant_dir(&h, "docs", &attached, FsMode::Read);

    let bytes = h
        .cap
        .fs_read("docs", "nested/hello.txt")
        .expect("attached path readable");
    assert_eq!(bytes, b"attached content");
    assert_eq!(
        h.cap.fs_list("docs", "nested").expect("list works"),
        vec!["hello.txt".to_string()]
    );
    let (is_dir, len) = h
        .cap
        .fs_stat("docs", "nested/hello.txt")
        .expect("stat works");
    assert!(!is_dir && len == 16);
    let _ = std::fs::remove_dir_all(&h.root);
}

// Verifies: gh #5 row - a read-only attachment refuses writing and deleting,
// and leaves the attached tree untouched.
#[test]
fn writing_and_deleting_under_a_read_grant_refuse() {
    let h = harness("read-only", empty_fs_declared());
    let attached = h.root.join("attached");
    std::fs::create_dir_all(&attached).expect("mkdir");
    std::fs::write(attached.join("keep.txt"), "keep").expect("write");
    grant_dir(&h, "docs", &attached, FsMode::Read);

    let write = h
        .cap
        .fs_write("docs", "new.txt", b"nope")
        .expect_err("write refused");
    assert!(matches!(write, CapabilityError::Permission(_)), "{write:?}");
    assert!(!attached.join("new.txt").exists());
    let delete = h
        .cap
        .fs_delete("docs", "keep.txt")
        .expect_err("delete refused");
    assert!(
        matches!(delete, CapabilityError::Permission(_)),
        "{delete:?}"
    );
    assert!(attached.join("keep.txt").exists());
    let _ = std::fs::remove_dir_all(&h.root);
}

// Verifies: gh #5 row - a path escaping the attached root refuses, including
// a symlink planted inside it.
#[test]
fn a_path_escaping_the_attached_root_including_a_symlink_refuses() {
    let h = harness("escape", empty_fs_declared());
    let attached = h.root.join("attached");
    std::fs::create_dir_all(&attached).expect("mkdir");
    std::fs::write(h.root.join("workspace/secret.txt"), "secret").expect("write");
    grant_dir(&h, "docs", &attached, FsMode::ReadWrite);

    let err = h
        .cap
        .fs_read("docs", "../workspace/secret.txt")
        .expect_err("traversal refused");
    assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(h.root.join("workspace/secret.txt"), attached.join("escape"))
            .expect("symlink");
        let err = h
            .cap
            .fs_read("docs", "escape")
            .expect_err("symlink out refused");
        assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");
    }
    let _ = std::fs::remove_dir_all(&h.root);
}

// Verifies: gh #5 row - a non-attached state-dir path stays refused under a
// fixed scope, while an explicitly attached state-dir path succeeds.
#[test]
fn a_non_attached_state_dir_path_refuses_and_an_explicitly_attached_one_succeeds() {
    // Fixed home-config overlapping the state directory still refuses it.
    let fixed = CapabilityGrants {
        fs: vec![lca_permissions::ScopeGrant::parse("home-config", FsMode::Read).expect("scope")],
        fs_declared: true,
        ..Default::default()
    };
    let h = harness("state-fixed", fixed);
    let sessions = h.root.join("data/sessions/project");
    std::fs::create_dir_all(&sessions).expect("mkdir");
    std::fs::write(sessions.join("log.jsonl"), "{}\n").expect("write");
    // Point home-config at the data dir, simulating the macOS overlap.
    let roots_overlap = ScopeRoots {
        workspace: h.project.clone(),
        private: h.root.join("private"),
        home_config: h.root.join("data"),
        temp: h.root.join("tmp"),
        state_dir: h.root.join("data"),
    };
    let store = Arc::new(Mutex::new(
        GrantStore::open(&h.root.join("grants2.json")).expect("store"),
    ));
    let fixed_cap = Capabilities::new(
        "session-query",
        CapabilityGrants {
            fs: vec![lca_permissions::ScopeGrant::parse("home-config", FsMode::Read).unwrap()],
            fs_declared: true,
            ..Default::default()
        },
        roots_overlap,
        Arc::new(Mutex::new(Allow)),
        store.clone(),
        h.project.clone(),
        None,
    );
    let err = fixed_cap
        .fs_read("home-config", "sessions/project/log.jsonl")
        .expect_err("state dir refused under fixed scope");
    assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");

    // Explicitly attaching the sessions path succeeds.
    let h = harness("state-attached", empty_fs_declared());
    let attached = h.root.join("data/sessions");
    std::fs::create_dir_all(attached.join("project")).expect("mkdir");
    std::fs::write(attached.join("project/log.jsonl"), "log body").expect("write");
    grant_dir(&h, "sessions", &attached, FsMode::Read);
    let bytes = h
        .cap
        .fs_read("sessions", "project/log.jsonl")
        .expect("attached state path readable");
    assert_eq!(bytes, b"log body");
    let _ = std::fs::remove_dir_all(&h.root);
}

// Verifies: gh #5 row - revoking an attached path stops access on the next
// call (live store read) and records the denial.
#[test]
fn revoking_an_attached_path_stops_access() {
    let h = harness("revoke", empty_fs_declared());
    let attached = h.root.join("attached");
    std::fs::create_dir_all(&attached).expect("mkdir");
    std::fs::write(attached.join("a.txt"), "before").expect("write");
    grant_dir(&h, "docs", &attached, FsMode::Read);
    assert_eq!(
        h.cap.fs_read("docs", "a.txt").expect("before revoke"),
        b"before"
    );
    h.store
        .lock()
        .unwrap()
        .revoke_fs_path(&h.project, "session-query", "docs")
        .expect("revoke");
    let err = h.cap.fs_read("docs", "a.txt").expect_err("after revoke");
    assert!(matches!(err, CapabilityError::NotGranted(_)), "{err:?}");
    assert!(
        h.cap
            .denials()
            .iter()
            .any(|denial| denial.capability == "fs" && denial.parameter.contains("docs")),
        "the refusal is recorded: {:?}",
        h.cap.denials()
    );
    let _ = std::fs::remove_dir_all(&h.root);
}

// Verifies: gh #5 row - an unattached scope name refuses by name and records
// the denial, rather than silently reading something.
#[test]
fn an_unattached_scope_name_is_refused_by_name_and_recorded() {
    let h = harness("unattached", empty_fs_declared());
    let err = h
        .cap
        .fs_read("sessions", "anything")
        .expect_err("unattached scope refused");
    let text = err.to_string();
    assert!(
        text.contains("sessions") && matches!(err, CapabilityError::NotGranted(_)),
        "refused by name: {text}"
    );
    assert!(
        h.cap
            .denials()
            .iter()
            .any(|denial| denial.capability == "fs" && denial.parameter == "sessions:anything"),
        "{:?}",
        h.cap.denials()
    );
    let _ = std::fs::remove_dir_all(&h.root);
}

// Verifies: gh #5 - a read-write path attachment marks the engine as able to
// mutate (the plan-mode guard reads this), while a read-only one does not.
#[test]
fn a_read_write_attachment_marks_the_engine_as_mutating() {
    let h = harness("mutating", empty_fs_declared());
    let attached = h.root.join("attached");
    std::fs::create_dir_all(&attached).expect("mkdir");
    assert!(!h.cap.may_mutate_workspace(), "empty fs declares nothing");

    let read_grant = CapabilityGrants {
        adhoc_fs: vec![FsPathGrant {
            scope: "docs".to_string(),
            path: std::fs::canonicalize(&attached).expect("canonical"),
            mode: FsMode::Read,
        }],
        ..empty_fs_declared()
    };
    let ro = Capabilities::new(
        "session-query",
        read_grant,
        ScopeRoots {
            workspace: h.project.clone(),
            private: h.root.join("private"),
            home_config: h.root.join("config"),
            temp: h.root.join("tmp"),
            state_dir: h.root.join("data"),
        },
        Arc::new(Mutex::new(Allow)),
        h.store.clone(),
        h.project.clone(),
        None,
    );
    assert!(
        !ro.may_mutate_workspace(),
        "a read-only attachment is not mutation"
    );

    grant_dir(&h, "out", &attached, FsMode::ReadWrite);
    assert!(
        h.cap.may_mutate_workspace(),
        "a read-write attachment can mutate the attached tree"
    );
    let _ = std::fs::remove_dir_all(&h.root);
}

// Verifies: gh #740 - the fs capability refuses a named pipe by name instead
// of blocking on it, for both read and write.
#[cfg(unix)]
#[test]
fn fs_refuses_a_named_pipe_instead_of_blocking() {
    let h = harness("pipe", empty_fs_declared());
    let attached = h.root.join("attached");
    std::fs::create_dir_all(&attached).expect("mkdir");
    let status = std::process::Command::new("mkfifo")
        .arg(attached.join("queue"))
        .status()
        .expect("run mkfifo");
    assert!(status.success(), "mkfifo created the pipe");
    grant_dir(&h, "docs", &attached, FsMode::ReadWrite);
    let root = h.root.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let read = h.cap.fs_read("docs", "queue");
        let write = h.cap.fs_write("docs", "queue", b"x");
        let _ = tx.send((read, write));
    });
    let (read, write) = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the fs calls answered within 5 s instead of blocking");
    handle.join().expect("thread");

    let read = read.expect_err("read of a pipe is refused");
    assert!(
        matches!(&read, CapabilityError::Io(text) if text == "it is a named pipe, not a regular file"),
        "{read:?}"
    );
    let write = write.expect_err("write of a pipe is refused");
    assert!(
        matches!(&write, CapabilityError::Io(text) if text == "it is a named pipe, not a regular file"),
        "{write:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
