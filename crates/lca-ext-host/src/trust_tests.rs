//! Gh #634: the `trust` import's two answers - the live trust bit and the
//! one-line notice's dedupe - are the seam the untrusted-memory gate depends on,
//! so each is pinned here rather than only through a component.
//!
//! Split from `lib.rs` for the 1,200-line ceiling (gate 11).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use crate::HostEnvironment;
use crate::trust::{MAX_NOTICE_KEYS, NoticeLedger, trust_source};

/// Nothing in these rows asks for permission; the prompt exists because
/// `HostEnvironment` requires one.
struct NeverAsked;
impl lca_permissions::PermissionPrompt for NeverAsked {
    fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Denied
    }
    fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
        false
    }
}

fn environment(tag: &str) -> (HostEnvironment, std::path::PathBuf) {
    let root = lca_testkit::scratch_path(&format!("lca-trust-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let project = root.join("workspace");
    std::fs::create_dir_all(&project).expect("mkdir workspace");
    let env = HostEnvironment {
        roots: lca_permissions::ScopeRoots {
            workspace: project.clone(),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(NeverAsked)),
        dialogs: lca_permissions::SharedDialogs::default(),
        grant_store: Arc::new(Mutex::new(
            lca_permissions::GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        project: project.clone(),
        proposals: None,
    };
    (env, project)
}

// Verifies: gh #634 - **the trust answer is live.** The closure reads the
// grant store on every call, so a `/trust` decision mid-session reaches the
// next request; a captured `bool` would leave an untrusted repo's files out
// for the whole session and a newly trusted one's in never.
#[test]
fn the_trust_answer_follows_the_grant_store() {
    let (env, project) = environment("live");
    let answer = trust_source(&env);
    assert!(!answer(), "a fresh project is untrusted");
    env.grant_store
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .set_trusted(&project, true)
        .expect("persist trust");
    assert!(answer(), "trust arrives on the next ask");
    env.grant_store
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .set_trusted(&project, false)
        .expect("revoke trust");
    assert!(!answer(), "and revoking it withholds the answer again");
}

// Verifies: gh #634 - **`notify-once` is once.** A transform runs on every
// turn; the ledger keeps its line to one per key, and caps how many distinct
// keys an extension may use so the channel cannot become a wall of text.
#[test]
fn a_notice_is_raised_once_and_the_keys_are_capped() {
    let mut ledger = NoticeLedger::default();
    assert!(ledger.admit("untrusted"), "the first raise goes through");
    assert!(!ledger.admit("untrusted"), "the repeat is dropped");
    for key in 1..MAX_NOTICE_KEYS {
        assert!(ledger.admit(&format!("k{key}")), "within the cap");
    }
    assert!(
        !ledger.admit("one-too-many"),
        "past {MAX_NOTICE_KEYS} distinct keys the host stops raising"
    );
}
