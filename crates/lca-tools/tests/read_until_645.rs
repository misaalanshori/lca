//! Gh #645: the bounded stdout read the MCP guest needs. The ABI's
//! `read-stdout` blocks until data or EOF, which is right for a program the
//! guest controls but not for a client of a server that may never answer;
//! `read-stdout-until` waits at most its timeout, names the expiry, and leaves
//! the child running and killable (the same rule as a cancelled `wait`).

#![cfg(unix)] // real pipes and `sh`, like the process rows it sits beside
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_permissions::{
    Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
};
use lca_protocol::CapabilityError;
use lca_tools::{Capabilities, CapabilityGrants};

struct Allow;

impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        true
    }
}

fn engine(name: &str) -> Arc<Capabilities> {
    let root = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    let grants = CapabilityGrants {
        process: true,
        fs_declared: true,
        fs: vec![ScopeGrant {
            scope: "workspace",
            mode: FsMode::ReadWrite,
        }],
        ..CapabilityGrants::default()
    };
    Arc::new(Capabilities::new(
        name,
        grants,
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Allow)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    ))
}

// Verifies: gh #645 - a child that writes nothing ends the read with a named
// timeout, and the child is still there for the kill.
#[test]
fn a_silent_child_times_out_with_a_named_error() {
    let cap = engine("read-until-silent");
    let handle = cap
        .process_spawn("sh", &["-c".into(), "sleep 5".into()], "workspace")
        .expect("spawn a silent child");
    let error = cap
        .process_read_stdout_until(handle, 1024, 100)
        .expect_err("no output is a timeout");
    assert!(
        matches!(error, CapabilityError::Timeout(_)),
        "the class is Timeout: {error:?}"
    );
    assert!(
        error.to_string().contains("within 100 ms"),
        "the error names the bound: {error}"
    );
    // The timeout abandons the read, not the child: kill still works.
    cap.process_kill(handle)
        .expect("the handle is still usable");
}

// Verifies: gh #645 - output that does arrive is returned before the deadline.
#[test]
fn a_writing_child_returns_its_output() {
    let cap = engine("read-until-writing");
    let handle = cap
        .process_spawn("sh", &["-c".into(), "printf hi".into()], "workspace")
        .expect("spawn a writing child");
    let output = cap
        .process_read_stdout_until(handle, 1024, 2000)
        .expect("the child answered")
        .expect("not EOF");
    assert_eq!(output, b"hi");
    let _ = cap.process_kill(handle);
}
