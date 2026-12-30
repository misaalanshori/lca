//! Gh #686: the outbound transport seam and the engine rules that sit above it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_tools::{Capabilities, CapabilityGrants};

struct NeverAsk;
impl PermissionPrompt for NeverAsk {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Denied
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn engine(name: &str) -> Arc<Capabilities> {
    let root = lca_testkit::scratch_path(&format!("lca-transport-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Arc::new(Capabilities::new(
        "probe",
        CapabilityGrants::default(),
        ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(NeverAsk)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("workspace"),
        None,
    ))
}

// Verifies: gh #686 - one cancel wakes every wait on the engine, not just the
// first one a `notify_one` happened to reach.
#[test]
fn one_cancel_ends_every_wait_on_the_engine() {
    let caps = engine("cancel-fanout");
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let mut handles = Vec::new();
    for _ in 0..2 {
        let caps = caps.clone();
        let started_tx = started_tx.clone();
        let done_tx = done_tx.clone();
        handles.push(std::thread::spawn(move || {
            started_tx.send(()).expect("started");
            let outcome = caps.drive_cancellable_probe(std::future::pending::<()>());
            done_tx.send(outcome.is_err()).expect("done");
        }));
    }
    for _ in 0..2 {
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("both waits started");
    }
    // Give both waits a moment to register their notifications.
    std::thread::sleep(Duration::from_millis(50));
    caps.cancel();
    for i in 0..2 {
        let cancelled = done_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| panic!("wait {i} was not woken by the cancel"));
        assert!(cancelled, "wait {i} returned the cancellation error");
    }
    for handle in handles {
        handle.join().expect("waiter joins");
    }
}
