//! Gh #190's structural guard: **the FR-CONC-1 row asserts the trap, and stays
//! un-quarantined.**
//!
//! The row's history is a row that could not fail for the right reason. It was
//! `#[ignore]`d for trapping late under load, and its assertion was a stop reason
//! plus a three-second promptness bound: the stop reason is `Cancelled` whether the
//! guest trapped or the cancel arrived before the guest started, and the bound
//! measured the harness under load rather than the trap. Restating it as trap
//! delivery fixed the row; this file is what stops it drifting back, because the
//! three things that make the claim are ordinary lines that a later edit can
//! delete without any behavioural row noticing.
//!
//! What it pins, and why each clause is here rather than in the row itself:
//!
//! 1. **not ignored** - an `#[ignore]` added back silently removes FR-CONC-1's
//!    only running pin, which is exactly how the row spent two months;
//! 2. **a handshake** (`in_flight()`) - the cancel must be sent while a call is
//!    inside the guest, which is the issue's own exit criterion ("handshake the
//!    canceller against guest-start"); a fixed sleep does not state that;
//! 3. **the receipt** (`interrupt_traps()`) - the claim needs the guest's trap,
//!    which only the host's trap counter reports;
//! 4. **no wall-clock promptness bound** - the row may keep its 30 s hang guard and
//!    nothing tighter, because "it was fast" is not the property under test.
//!
//! Verifies: FR-CONC-1, gh #190, ADR-0014, NFR-29.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

const ROW: &str = "cancelling_a_turn_interrupts_a_running_extension_call";

/// The row's source: from its `#[tokio::test]` line to the next row's doc comment.
fn row_source() -> String {
    let path = root().join("crates/lca-core/tests/hooks_dispatch.rs");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{path:?}: {err}"));
    let start = text
        .find(&format!("async fn {ROW}()"))
        .unwrap_or_else(|| panic!("`{ROW}` exists"));
    let start = text[..start]
        .rfind("#[tokio::test]")
        .expect("the attribute block above the row");
    let body = &text[start..];
    let end = body
        .find("// Verifies: FR-CONC-1's boundary half")
        .expect("the sibling row's doc comment marks the end");
    body[..end].to_string()
}

// Verifies: gh #190 - **the row runs.** Its two months of quarantine were the
// issue; a re-added `#[ignore]` (or a Windows-only `cfg_attr(ignore)`) would make
// FR-CONC-1 unproven again with a green suite, which is the failure mode section
// 13's quarantine rule exists to prevent.
#[test]
fn the_cancel_row_is_not_ignored_on_any_platform() {
    let row = row_source();
    assert!(!row.contains("#[ignore"), "gh #190's row must run: {row}");
    assert!(
        !row.contains("cfg_attr(windows, ignore"),
        "and not be quarantined on one platform either: {row}"
    );
}

// Verifies: gh #190 - **the cancel is handshaked against a running call.** A
// canceller that sleeps and fires is the shape that made the row ambiguous: under
// load it can land before the guest exists, where the turn still ends `Cancelled`
// through `arm`'s re-arm and nothing was trapped.
#[test]
fn the_cancel_is_sent_only_once_a_call_is_in_flight() {
    let row = row_source();
    assert!(
        row.contains("in_flight()"),
        "the row waits for a call to be in flight before cancelling: {row}"
    );
    assert!(
        row.contains("sent_while_running"),
        "and records that the handshake saw it, so the claim is checked rather \
         than assumed: {row}"
    );
}

// Verifies: gh #190 - **the row asserts the trap, not the stop reason alone.** The
// receipt is the only observable that separates "the guest trapped" from "the
// cancel arrived before the guest started".
#[test]
fn the_row_asserts_the_trap_receipt() {
    let row = row_source();
    assert!(
        row.contains("interrupt_traps()"),
        "the row reads the cancellation receipt: {row}"
    );
    assert!(
        row.contains("assert_eq!(outcome.stop_reason, StopReason::Cancelled)"),
        "and still asserts the turn ended cancelled (both halves are the claim): {row}"
    );
}

// Verifies: gh #190 - **no wall-clock promptness bound.** "It stopped within three
// seconds" was the assertion that made the row a measure of the runner; the 30 s
// hang guard is the only clock allowed, because its job is to fail a hang.
#[test]
fn the_row_keeps_only_the_hang_guard() {
    let row = row_source();
    assert!(
        row.contains("Duration::from_secs(30)"),
        "the hang guard stays: {row}"
    );
    for bound in ["from_secs(3)", "from_secs(2)", "from_secs(1)"] {
        assert!(
            !row.contains(bound),
            "no promptness bound ({bound}) in the row: {row}"
        );
    }
    // The 20 s the *handshake* waits for the call to appear is not a promptness
    // claim about the trap - it fails by name when the call never starts - so it is
    // allowed and asserted here to keep the intent visible.
    assert!(
        row.contains("Duration::from_secs(20)"),
        "the handshake's own deadline is bounded: {row}"
    );
}
