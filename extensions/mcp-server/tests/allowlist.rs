//! The `process.programs` allowlist is enforced at the spawn, not merely
//! printed on the install consent (gh #645). Unix-only: the probe programs are
//! `sh`/`python3`, and the Windows workspace job must not depend on a POSIX
//! shell for a capability row the host-side match already pins.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_permissions::{
    Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
};
use lca_protocol::CapabilityError;
use lca_tools::{Capabilities, CapabilityGrants};

struct Always;

impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        true
    }
}

fn engine(name: &str, programs: Vec<&str>) -> Arc<Capabilities> {
    let root = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    Arc::new(Capabilities::new(
        name,
        CapabilityGrants {
            process: true,
            process_programs: programs.into_iter().map(str::to_string).collect(),
            fs_declared: true,
            fs: vec![ScopeGrant {
                scope: "workspace",
                mode: FsMode::ReadWrite,
            }],
            ..CapabilityGrants::default()
        },
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Always)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    ))
}

// Verifies: gh #645 - a declared program runs (after the ordinary prompt), any
// other is refused and recorded.
#[test]
fn a_program_outside_the_allowlist_is_refused_and_recorded() {
    let cap = engine("mcp-server-allowlist", vec!["sh"]);
    let allowed = cap
        .process_spawn("sh", &["-c".into(), "true".into()], "workspace")
        .expect("the declared program runs");
    let _ = cap.process_kill(allowed);
    let error = cap
        .process_spawn("python3", &["-c".into(), "pass".into()], "workspace")
        .expect_err("an undeclared program is refused");
    assert!(
        matches!(error, CapabilityError::Permission(_)),
        "the refusal is a permission error: {error:?}"
    );
    assert!(
        error
            .to_string()
            .contains("not one of this extension's declared"),
        "the refusal names the allowlist: {error}"
    );
    assert!(
        cap.denials()
            .iter()
            .any(|denial| denial.capability == "process" && denial.parameter == "python3"),
        "the refused spawn is recorded: {:?}",
        cap.denials()
    );
}
