//! Administrative disable releases an extension's call-owned handles
//! (gh #629 §3).
//!
//! Slice 2 tied handles to the call that created them and drained a trapped
//! call's generation. Disabling an extension is a different transition: the
//! extension stays loaded, so nothing drops its engine, and the children/ptys/
//! sockets its **completed** calls left open would survive the decision for the
//! rest of the session. `release_call_handles` is that sweep, and the engine's
//! own (`owner == 0`) handles stay because they are not a call's.

#![cfg(unix)] // real child processes: the same row on Windows needs a console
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

// Verifies: gh #629 §3 - the disable sweep releases every call-owned handle and
// leaves the engine's own. A sweep that cleared the table wholesale would kill
// the engine's handle too, which is the mutant this row kills.
#[test]
fn releasing_call_handles_leaves_the_engines_own() {
    let cap = engine("629-disable-sweep");
    cap.set_handle_owner(7);
    let call_owned = cap
        .process_spawn("sh", &["-c".into(), "sleep 30".into()], "workspace")
        .expect("spawn a call-owned child");
    cap.set_handle_owner(0);
    let engine_owned = cap
        .process_spawn("sh", &["-c".into(), "sleep 30".into()], "workspace")
        .expect("spawn an engine-owned child");
    assert_eq!(cap.handle_count(), 2);

    cap.release_call_handles();
    assert_eq!(cap.handle_count(), 1, "only the engine's own handle stays");
    assert!(
        matches!(
            cap.process_kill(call_owned),
            Err(CapabilityError::NotFound(_))
        ),
        "the call-owned child was released"
    );
    cap.process_kill(engine_owned)
        .expect("the engine's own handle is still killable");
    let _ = cap.process_wait(engine_owned);
}
