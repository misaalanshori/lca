//! Gh #190 (FR-CONC-1): **the cancellation receipt** — a cancel that reaches a
//! running guest traps it, and the host can say so.
//!
//! The turn-level rows can only see a stop reason, and `Cancelled` is produced by
//! two different paths: the guest trapped on the epoch, or the cancel landed
//! before the guest started (where a turn-scoped call inherits the turn's cancel
//! at checkout, gh #627). The
//! row that owns FR-CONC-1 must assert the first, so the host counts it:
//! `WasmExtension::interrupt_traps` is incremented in `classify`, the one place
//! every failed call passes through, on `Trap::Interrupt` and nothing else.
//!
//! These rows use `execute` directly rather than a turn: the claim is about the
//! dispatch crossing, and driving it here makes the handshake - "cancel only once
//! a call is in flight" - explicit instead of a sleep.
//!
//! Verifies: FR-CONC-1, NFR-29, gh #190.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::ToolCall;

fn fixture() -> &'static [u8] {
    include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm")
}

fn manifest() -> &'static str {
    include_str!("../../../extensions/conformance/extension.toml")
}

struct AllowPrompt;

impl PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-190-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(AllowPrompt)),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        project: root.join("project"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    })
}

fn load(tag: &str) -> Arc<lca_ext_host::WasmExtension> {
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: u64::MAX,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env(tag),
    );
    Arc::new(host.load(fixture(), manifest()).expect("load conformance"))
}

fn call(mode: &str) -> ToolCall {
    ToolCall {
        call_id: "c-190".to_string(),
        name: "conformance".to_string(),
        arguments: format!(r#"{{"mode":"{mode}"}}"#),
        parent_call_id: None,
    }
}

/// Run `mode` on a worker thread and hand back a join handle plus the channel
/// the worker reports on - the shape every row here needs, because the call
/// blocks and the cancel must come from another thread.
#[allow(clippy::type_complexity)]
fn spawn(
    handle: &Arc<lca_ext_host::WasmExtension>,
    mode: &'static str,
) -> std::thread::JoinHandle<(Duration, Result<lca_protocol::ToolResult, String>)> {
    let handle = handle.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        let outcome = handle.execute(&call(mode)).map_err(|err| err.to_string());
        (started.elapsed(), outcome)
    })
}

/// Wait until a call is inside the guest - the handshake the gh #190 row uses, and
/// the observable that makes "the cancel reached a *running* guest" checkable
/// rather than timed. Bounded so a broken handshake fails by name.
fn wait_in_flight(handle: &Arc<lca_ext_host::WasmExtension>) -> bool {
    let deadline = Instant::now() + Duration::from_secs(30);
    while handle.in_flight() == 0 {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::yield_now();
    }
    true
}

// Verifies: gh #190 - **a cancel against a running guest traps it**, the call
// answers `call cancelled`, and the host's receipt says a trap happened. This is
// the claim the quarantined turn row could not make: it asserted a stop reason,
// which a cancel that landed before the guest started produces just as well.
#[test]
fn a_cancel_that_reaches_a_running_guest_traps_it_and_is_counted() {
    let handle = load("traps");
    let before = handle.interrupt_traps();
    let worker = spawn(&handle, "loop");
    assert!(
        wait_in_flight(&handle),
        "the call reached the guest within 30 s (the handshake is what makes the \
         cancel land while the guest is running)"
    );
    handle.interrupt();
    let (elapsed, outcome) = worker.join().expect("the call returns");
    let error = outcome.expect_err("a trapped call cannot report success");
    assert!(
        error.contains("call cancelled"),
        "the call reports the cancellation: {error}"
    );
    assert!(
        elapsed < Duration::from_secs(30),
        "the trap is a hang guard's escape, not a wait: {elapsed:?}"
    );
    assert!(
        handle.interrupt_traps() > before,
        "the host counted the epoch trap (before {before}, after {})",
        handle.interrupt_traps()
    );
    assert_eq!(handle.in_flight(), 0, "and the call is no longer in flight");
}

// Verifies: gh #190 - **the receipt is about traps, not requests.** A call that
// runs to completion is never counted, so a row cannot pass on a counter that
// merely tracks `interrupt()` calls.
#[test]
fn a_call_that_completes_is_not_counted_as_an_interrupt_trap() {
    let handle = load("no-trap");
    let before = handle.interrupt_traps();
    let result = handle.execute(&call("ok")).expect("the call runs");
    assert_eq!(result.content, "conformance ok");
    assert_eq!(
        handle.interrupt_traps(),
        before,
        "a completed call leaves the trap counter alone"
    );
}

// Verifies: gh #190 - **a cancel with no call running traps nothing, and the next
// turn call still ends cancelled.** This is the path that made the old turn row
// ambiguous: the turn's cancel is inherited by a turn-scoped checkout (gh #627),
// so the turn ends `Cancelled` without any guest trapping at the instant of the
// cancel. Counting it as a trap would make the receipt meaningless; losing it
// would let a cancel that races call setup hang the next call.
#[test]
fn a_cancel_with_no_call_running_traps_nothing_and_the_next_call_still_cancels() {
    let handle = load("idle-cancel");
    let before = handle.interrupt_traps();
    handle.interrupt();
    assert_eq!(
        handle.in_flight(),
        0,
        "nothing was running when the cancel arrived"
    );
    // The turn's cancel must still reach a guest that starts afterwards: gh #627's
    // `arm` gives a turn-scoped call the turn's cancel at checkout (and bumps once,
    // because the interrupt that set it has already run). This is the half that
    // keeps a cancel racing call setup from being absorbed - the 2026-10-01 hang -
    // and it is scoped to turn calls, which is why an out-of-turn world that starts
    // in the same window still runs.
    let outcome = handle.execute(&call("loop"));
    assert!(
        outcome.is_err(),
        "the next call takes the flag and ends cancelled: {outcome:?}"
    );
    assert!(
        handle.interrupt_traps() > before,
        "and that call trapped, because the re-arm carried the flag into it"
    );
}
