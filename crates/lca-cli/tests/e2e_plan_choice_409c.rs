//! Gh #409 §4.1 slice 3 on a real pane: a plan, the execute-choice dialog,
//! `clear context first` compacting the conversation, the plan still tracked
//! afterwards, and the execution turn flipping a row.
//!
//! `clear context first` is the answer worth a real terminal: it is the one
//! that runs another subsystem (compaction) between the question and the turn,
//! and the property that must hold across it - the plan, the HUD and the badge
//! survive - is a property of what is painted, not of a fixture's state.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
#[test]
fn the_execute_choice_clears_context_and_keeps_the_plan_on_a_real_pane() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    // SSE carries JSON strings, so the newlines are escaped before the helper
    // wraps them in a `data:` line.
    let plan = "Plan:\n1. Inspect the repository\n2. Change the file\n3. Run the check"
        .replace('\n', "\\n");
    let mock = runtime.block_on(start_mock(vec![
        // The planning turn.
        Reply::Sse(sse_text(&plan)),
        // The summarization `clear context first` asks for.
        Reply::Sse(sse_text("the summary")),
        // The execution turn, deliberately slow: the window between "the
        // compaction card says it finished" and "the execution reply landed"
        // is the one where the HUD must be asserted, and an instant mock
        // closes it before a capture can read it.
        Reply::SseAfter(2500, sse_text("step one done [DONE:1]")),
    ]));
    let sandbox = sandbox("plan-choice-pane");
    sandbox.write_grants(true);
    let session = Tmux::new("plan-choice-pane");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("test-model", std::time::Duration::from_secs(30));

    // Plan mode on, then a plan.
    session.send(&["C-M-p"]);
    session.wait_for("plan mode on", std::time::Duration::from_secs(10));
    session.paste_text("make a plan");
    session.send(&["Enter"]);
    session.wait_for(
        "• Inspect the repository",
        std::time::Duration::from_secs(60),
    );

    // The turn ended cleanly with a plan on screen, so the choice is offered -
    // with its four answers, in the user's words.
    session.wait_for("Plan ready. What next?", std::time::Duration::from_secs(30));
    let frame = session.capture();
    for label in [
        "Track progress as it executes",
        "Clear context first, then execute",
        "Stay in plan mode",
        "Refine the plan",
    ] {
        assert!(
            frame.contains(label),
            "the dialog offers `{label}`:\n{frame}"
        );
    }

    // Row 1: clear context first, then execute.
    session.send(&["Down", "Enter"]);

    // The compaction actually ran - its folded card is the receipt.
    session.wait_for("[compaction]", std::time::Duration::from_secs(30));
    // The plan survived it: the HUD is still painted and the badge still counts.
    let frame = session.capture();
    assert!(
        frame.contains("• Inspect the repository"),
        "the HUD survived the compaction:\n{frame}"
    );
    assert!(
        frame.contains("[plan: 0/3]"),
        "the badge counts after compaction:\n{frame}"
    );

    // The queued execution turn ran, and `[DONE:1]` flipped the first row.
    session.wait_for("[plan: 1/3]", std::time::Duration::from_secs(60));
    let frame = session.capture();
    assert!(
        frame.contains("✓ Inspect the repository"),
        "the done row:\n{frame}"
    );
    assert!(
        frame.contains("• Change the file"),
        "the current row moved:\n{frame}"
    );
    assert!(
        !frame.contains("[DONE:1]"),
        "the marker is stripped from the transcript:\n{frame}"
    );

    session.send(&["/exit"]);
    session.send(&["Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
