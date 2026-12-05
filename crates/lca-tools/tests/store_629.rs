//! The store family: one write must not destroy its neighbour (gh #629 §2).
//!
//! Three defects, one seam - an unlocked read-modify-write published through a
//! shared temp name:
//!
//! - `credentials_set` read the document, mutated it, and wrote `<name>.json`
//!   through `<name>.json.tmp`. Two writers shared the temp, so the loser's bytes
//!   vanished (a silent sign-out) and the winner could publish a mixture;
//! - `state_write`'s per-namespace budget was checked **before** the write and
//!   without a lock, so two writers each saw room and together overshot it - which
//!   wedges every later write;
//! - `spill` shared `<digest>.tmp` for the same content.
//!
//! The write path is now: take the namespace's **file** lock (a sidecar, so the
//! document's rename never replaces the inode being locked), read-modify-write,
//! publish through a **unique** temp with a rename. The lock is a file lock and not
//! a mutex because the document is shared across processes.
//!
//! Verifies: gh #629 §2, gh #320 (atomic publication), NFR-14.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Barrier, Mutex};

use lca_permissions::{
    Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
};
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
        credentials: true,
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

/// The lost-update case, as a user meets it: two credential writes in flight, and
/// **both** keys are still there afterwards.
///
/// Eight writers, each its own key, released together: without the lock they all
/// read the same (empty) document and the last rename publishes one key.
#[test]
fn two_concurrent_credential_writes_both_survive() {
    let cap = engine("629-cred-writes");
    let writers = 8;
    let barrier = Arc::new(Barrier::new(writers));
    let mut handles = Vec::new();
    for index in 0..writers {
        let cap = cap.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            for round in 0..5 {
                cap.credentials_set(
                    &format!("key-{index}-{round}"),
                    &format!("v{index}-{round}"),
                )
                .expect("set");
            }
        }));
    }
    for handle in handles {
        handle.join().expect("writer");
    }
    for index in 0..writers {
        for round in 0..5 {
            let key = format!("key-{index}-{round}");
            assert_eq!(
                cap.credentials_get(&key).expect("get"),
                Some(format!("v{index}-{round}")),
                "`{key}` survived the concurrent writes"
            );
        }
    }
}

/// A delete racing a set must not resurrect the key from a snapshot taken before
/// it: the lock covers the whole read-modify-write for both.
#[test]
fn a_delete_and_a_set_do_not_resurrect_each_other() {
    let cap = engine("629-cred-delete");
    cap.credentials_set("keep", "me").expect("seed");
    let barrier = Arc::new(Barrier::new(2));
    let setter = {
        let cap = cap.clone();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            cap.credentials_set("added", "new").expect("set");
        })
    };
    let deleter = {
        let cap = cap.clone();
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            cap.credentials_delete("keep").expect("delete");
        })
    };
    setter.join().expect("setter");
    deleter.join().expect("deleter");
    assert_eq!(
        cap.credentials_get("added").expect("get"),
        Some("new".into())
    );
    assert_eq!(cap.credentials_get("keep").expect("get"), None);
}

/// Concurrent state writes never leave a partial document: every key reads back
/// the exact bytes written, and no reader ever sees a half-written file.
#[test]
fn a_concurrent_state_write_does_not_corrupt_the_document() {
    let cap = engine("629-state-writes");
    let writers = 6;
    let barrier = Arc::new(Barrier::new(writers));
    let mut handles = Vec::new();
    for index in 0..writers {
        let cap = cap.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            // Each value is big enough to span several buffers, so a partial
            // publish would be visible as a length mismatch rather than a parse
            // error a small value would hide.
            let value: Vec<u8> = (0..200_000u32)
                .map(|byte| byte as u8 ^ index as u8)
                .collect();
            barrier.wait();
            cap.state_write(&format!("doc-{index}"), &value)
                .expect("write");
            // And read it back in place: the rename publishes whole documents.
            let read = cap
                .state_read(&format!("doc-{index}"))
                .expect("read")
                .unwrap();
            assert_eq!(read, value, "doc-{index} reads back exactly");
        }));
    }
    for handle in handles {
        handle.join().expect("writer");
    }
    let listed = cap.state_list().expect("list");
    assert_eq!(listed.len(), writers, "every document is a key: {listed:?}");
}

/// The budget is enforced **per write, under the lock**: two writers cannot both
/// see room and overshoot. Values are 3 MB (under the 4 MB per-value cap), so the
/// only thing that can refuse them is the 16 MB namespace cap.
#[test]
fn a_write_over_budget_is_refused_with_a_named_error() {
    // 4 x 3.75 MB = 15 MB, then one more 2 MB value would pass 16 MB.
    let cap = engine("629-state-budget");
    let chunk = vec![b'x'; 3_750_000];
    for index in 0..4 {
        cap.state_write(&format!("bulk-{index}"), &chunk)
            .expect("15 MB fits the 16 MB namespace");
    }
    let err = cap
        .state_write("over", &vec![b'y'; 2_000_000])
        .expect_err("16 MB + 2 MB is over the cap");
    let text = err.to_string();
    assert!(
        text.contains("16") && text.to_lowercase().contains("cap"),
        "the refusal names the cap: {text}"
    );
}

/// The same budget, raced: eight 3 MB writers released together can fit at most
/// five 15 MB documents. The invariant that matters is the **total on disk**, not
/// which writers won.
#[test]
fn concurrent_state_writes_cannot_overshoot_the_budget() {
    let cap = engine("629-state-budget-race");
    let writers = 8;
    let barrier = Arc::new(Barrier::new(writers));
    let mut handles = Vec::new();
    for index in 0..writers {
        let cap = cap.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            let value = vec![b'z'; 3_000_000];
            barrier.wait();
            cap.state_write(&format!("bulk-{index}"), &value)
        }));
    }
    let mut refused = 0;
    for handle in handles {
        match handle.join().expect("writer") {
            Ok(()) => {}
            Err(err) => {
                assert!(
                    err.to_string().to_lowercase().contains("cap"),
                    "a refusal names the cap: {err}"
                );
                refused += 1;
            }
        }
    }
    let total: u64 = cap
        .state_list()
        .expect("list")
        .iter()
        .map(|(_, size)| *size)
        .sum();
    assert!(
        total <= 16 * 1024 * 1024,
        "the namespace never exceeds its 16 MiB cap (on disk: {total} bytes, {refused} refused)"
    );
    assert!(refused > 0, "eight 3 MB writers cannot all fit 16 MB");
}
