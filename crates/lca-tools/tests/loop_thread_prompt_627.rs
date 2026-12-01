//! Gh #627: **a guest on the TUI's own thread cannot wait for a permission
//! prompt.**
//!
//! `without_dialogs` blocked the `ui-dialogs` import (gh #124), which stopped a
//! `confirm`/`select`/`questionnaire` from a `render` deadlocking the loop. It did
//! **not** block the permission prompt, and a guest reaches that through a
//! different import: `process.spawn`, `pty.spawn`, `net.request`. So a `ui` panel
//! that spawned a program, or a `serve-http` self-call, asked for consent on the
//! thread the modal would need - the TUI waits for the guest, the guest waits for
//! the TUI, permanently.
//!
//! The gate now covers both paths (one predicate in `lca_tools::dialogs`), and the
//! answer is an immediate, **recorded** refusal - never a hang, never an allow.
//!
//! Verifies: gh #627, gh #124, FR-EXT-9, FR-PERM-3.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_permissions::{
    Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
};
use lca_protocol::CapabilityError;
use lca_tools::{Capabilities, CapabilityGrants, LOOP_THREAD_DENIAL};

/// A prompt that would **block**: it records that it was asked, and answers
/// `Once` so nothing is persisted (an `Always` would turn the second call into a
/// silent allow and the row would pass for the wrong reason).
struct WouldBlock {
    asked: Arc<std::sync::atomic::AtomicUsize>,
}

impl PermissionPrompt for WouldBlock {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Decision::Once
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

/// An engine over an **untrusted** project with no stored grants: an action that
/// is not already granted needs a human, which is the case the gate is about.
fn engine(name: &str, asked: Arc<std::sync::atomic::AtomicUsize>) -> Arc<Capabilities> {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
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
        Arc::new(Mutex::new(WouldBlock { asked })),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        root.join("project"),
        None,
    ))
}

const PROGRAM: &str = if cfg!(windows) { "cmd" } else { "true" };

// Verifies: gh #627 - **on a loop thread the prompt is refused, recorded, and
// never asked.** Outside the gate the same call asks the human (the control half),
// so the row cannot pass because the action was auto-approved.
#[test]
fn a_guest_on_the_loop_thread_cannot_wait_for_a_permission_prompt() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cap = engine("loop-thread-prompt", Arc::clone(&asked));

    // The control: off the gate, an ungranted spawn asks.
    let ungated = cap.process_spawn(PROGRAM, &[], "workspace");
    assert_eq!(
        asked.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the control asked the human (otherwise the row proves nothing): {ungated:?}"
    );
    assert!(ungated.is_ok(), "and the answer was yes: {ungated:?}");
    cap.process_kill(ungated.expect("a handle")).ok();

    // The gate: the same call, refused before any human is involved.
    let refusals_before = cap.denial_count();
    let refused = lca_tools::without_dialogs(|| cap.process_spawn(PROGRAM, &[], "workspace"));
    assert_eq!(
        asked.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the prompt was never asked from the loop thread"
    );
    let error = refused.expect_err("the loop thread cannot wait for a modal");
    match error {
        CapabilityError::Permission(text) => assert_eq!(
            text, LOOP_THREAD_DENIAL,
            "the refusal carries the guest-readable reason"
        ),
        other => panic!("the refusal is a permission error, got {other:?}"),
    }
    assert!(
        cap.denial_count() > refusals_before,
        "and it is recorded like every other refusal (FR-EXT-9)"
    );

    // Crossing the gate leaves the engine usable: the next ordinary call asks.
    let after = cap.process_spawn(PROGRAM, &[], "workspace");
    assert_eq!(
        asked.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "the gate restored itself"
    );
    assert!(after.is_ok(), "and the call works: {after:?}");
    cap.process_kill(after.expect("a handle")).ok();
}

// Verifies: gh #627 - **the network consent path is gated too.** `net.request`
// reaches `consent_to_host`, which asked on whatever thread the guest ran on: a
// `serve-http` handler making a loopback self-call on the loop thread waited for a
// modal that thread owned.
#[test]
fn a_loop_thread_network_request_is_refused_without_asking() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let root = lca_testkit::scratch_path("loop-thread-net");
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let cap = Arc::new(Capabilities::new(
        "loop-thread-net",
        CapabilityGrants {
            net_declared: true,
            net: vec![lca_permissions::parse_net_pattern("only.example").expect("host")],
            ..CapabilityGrants::default()
        },
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(WouldBlock {
            asked: Arc::clone(&asked),
        })),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        root.join("project"),
        None,
    ));
    // An ungranted host is what asks; the gate must refuse before the ask.
    let refusals_before = cap.denial_count();
    // `net_request_asking` is the shape a guest import uses (the tool world's
    // `net.request`): `may_ask` is true, so without the gate this call reaches
    // `consent_to_host` and waits for a modal. The plain `net_request` never
    // asks, so gating it would prove nothing.
    let refused = lca_tools::without_dialogs(|| {
        cap.net_request_asking("GET", "https://elsewhere.example/x", &[], None)
    });
    assert!(
        refused.is_err(),
        "the request is refused rather than waited on: {refused:?}"
    );
    assert_eq!(
        asked.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "and the human was never asked from the loop thread"
    );
    assert!(
        cap.denial_count() > refusals_before,
        "the refusal is recorded"
    );
}

// Verifies: gh #627 - **a host wait that starts after a cancel is not itself
// cancelled.** This was the second half of the latch, and a live pane showed it:
// cancel a turn, then run a slash command whose guest asks for a completion, and
// the guest's `net` wait returned "request cancelled by the user" until the next
// chat turn - the capability engine's own flag, latched by `interrupt()` and
// cleared only by `turn_started()`.
//
// The claim is a generation comparison, so the row is too: a cancel *before* the
// wait leaves it alone, and a cancel *during* it still ends it (the NFR-21 half,
// which the hung-server rows own).
#[test]
fn a_host_wait_that_starts_after_a_cancel_is_not_cancelled() {
    // `drive_cancellable` runs its future on the engine's runtime, so a plain
    // `std::thread` test is enough - and keeps the row free of an async harness.
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cap = engine("wait-after-cancel", asked);
    let before = cap.cancel_generation();
    cap.cancel();
    assert_eq!(
        cap.cancel_generation(),
        before + 1,
        "the cancel moved the generation a wait compares against"
    );
    // A wait that begins now must run to completion: nothing cancelled it.
    let answered = cap.drive_cancellable_probe(async {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        42
    });
    assert_eq!(
        answered.expect("the wait was not cancelled"),
        42,
        "a wait that starts after a cancel completes"
    );
    // The native latch is untouched by the generation rule: `is_cancelled` still
    // answers true until the owner resets it (MCP's retry loop depends on it).
    assert!(cap.is_cancelled(), "the latch itself is still set");
    cap.reset_cancellation();
    assert!(!cap.is_cancelled());
}

// Verifies: gh #627 - **a cancel that lands during a wait still ends it.** The
// anti-regression half: generation scoping must not mean "nothing cancels a
// wait". NFR-21's bound is a *running* wait returning promptly, which is what
// this drives - a 5 s sleep, cancelled 20 ms in.
#[test]
fn a_cancel_during_a_host_wait_still_ends_it() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cap = engine("wait-during-cancel", asked);
    let cap2 = Arc::clone(&cap);
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        cap2.cancel();
    });
    let started = std::time::Instant::now();
    let outcome = cap.drive_cancellable_probe(async {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    });
    canceller.join().expect("canceller");
    let error = outcome.expect_err("the wait was cancelled");
    assert!(
        error.to_string().contains("cancelled"),
        "with the user's own words: {error}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "and promptly (NFR-21): {:?}",
        started.elapsed()
    );
}
