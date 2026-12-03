//! Gh #635: the two-tab receipt, on a real pty.
//!
//! The headline defect was cross-session prompt injection: with Tab 0's turn
//! running and Tab 1 visible, `Enter` in Tab 1 delivered Tab 1's text into
//! **Session A's** steer queue *and* queued it in Tab 1, so it ran twice - once
//! in the conversation the user was not looking at, once in the one they were.
//!
//! This row drives the exact configuration and reads both transcripts back:
//!
//! 1. Tab 0 submits; its reply is delayed so the turn is genuinely in flight.
//! 2. The reader opens Tab 1, switches back to Tab 0, and submits.
//! 3. Mid-turn, the reader moves to Tab 1 and submits there.
//! 4. Tab 0's reply lands **only** in Tab 0; Tab 1's queued prompt starts Tab 1's
//!    own turn when the worker frees, and its reply lands only in Tab 1.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The pane's **transcript** rows for the tab now showing.
///
/// Two cuts, both from the renderer's own contract rather than from taste:
///
/// * everything after the last switch divider - the scrollback renderer keeps
///   the previous tab's rows above it, because history is never erased;
/// * everything before the footer - the dock's tab bar names *both* tabs, so a
///   tab's title (its first message) is on screen in every tab and cannot be
///   evidence about what this transcript contains.
#[cfg(unix)]
fn visible_tab_rows<'a>(pane: &'a str, workspace: &str) -> &'a str {
    let rows = match pane.rfind("── Switched to Session") {
        Some(at) => &pane[at..],
        None => pane,
    };
    match rows.rfind(workspace) {
        Some(at) => &rows[..at],
        None => rows,
    }
}

// Verifies: gh #635 - **both transcripts are correct** with a background turn
// and a foreground submit.
#[cfg(unix)]
#[test]
fn a_background_turn_and_a_foreground_submit_stay_in_their_own_tabs() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    // Tab 0's answer is delayed so the submit in Tab 1 lands mid-turn; Tab 1's
    // answer is immediate, so the receipt is that it runs *after* Tab 0's.
    let mock = runtime.block_on(start_mock(vec![
        Reply::SseAfter(8_000, sse_text("ANSWER-ON-TAB-ZERO")),
        Reply::Sse(sse_text("ANSWER-ON-TAB-ONE")),
    ]));
    let sandbox = sandbox("tabs-635");
    sandbox.approve_loopback_net(serde_json::json!({}));

    let session = Tmux::new("tabs-635");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    // Two tabs, then back to Tab 0 (`open_tab` is refused mid-turn, so it has to
    // happen before the turn starts - which is what a user does too).
    session.send(&["C-t"]);
    session.wait_for("untitled", std::time::Duration::from_secs(15));
    session.send(&["M-1"]);
    session.wait_for_input_ready(std::time::Duration::from_secs(15));

    // Tab 0's turn, in flight for 8 s.
    session.send(&["question for tab zero", "Enter"]);
    session.wait_for("running...", std::time::Duration::from_secs(20));

    // The reader moves to Tab 1 and submits there, mid-turn.
    session.send(&["M-2"]);
    session.send(&["question for tab one", "Enter"]);
    // It waits in Tab 1's own queue - visible, not delivered.
    session.wait_for("question for tab one", std::time::Duration::from_secs(15));

    // Tab 0 finishes off-screen: its answer must not appear on Tab 1.
    let on_tab_one = session.wait_for("ANSWER-ON-TAB-ONE", std::time::Duration::from_secs(45));
    assert!(
        !on_tab_one.contains("ANSWER-ON-TAB-ZERO"),
        "Tab 1 must not show Tab 0's answer:\n{on_tab_one}"
    );

    // Tab 1's own transcript: its question and its answer, and nothing of Tab 0's.
    let tab_one = session.wait_settled_for("ANSWER-ON-TAB-ONE", std::time::Duration::from_secs(20));
    let tab_one_rows = visible_tab_rows(&tab_one, &sandbox.project().display().to_string());
    assert!(
        tab_one_rows.contains("question for tab one"),
        "Tab 1 shows its own question:\n{tab_one_rows}"
    );
    assert!(
        !tab_one_rows.contains("question for tab zero"),
        "and never Tab 0's:\n{tab_one_rows}"
    );

    // Tab 0's transcript: its own question and answer, and nothing of Tab 1's.
    session.send(&["M-1"]);
    let tab_zero =
        session.wait_settled_for("ANSWER-ON-TAB-ZERO", std::time::Duration::from_secs(20));
    let tab_zero_rows = visible_tab_rows(&tab_zero, &sandbox.project().display().to_string());
    assert!(
        tab_zero_rows.contains("question for tab zero"),
        "Tab 0 shows its own question:\n{tab_zero_rows}"
    );
    assert!(
        !tab_zero_rows.contains("question for tab one"),
        "Tab 0 must never receive Tab 1's prompt - the injection:\n{tab_zero_rows}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}
