//! Gh #409 §4.1b on a real pane: the model's `Plan:` block becomes the HUD,
//! `[DONE:1]` flips row one and the badge counts it, and a resumed session
//! paints the plan it had.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
fn session_id(sandbox: &common::Sandbox) -> String {
    let mut stack = vec![sandbox.state_dir().join("sessions")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path.clone());
            } else if path.file_name().and_then(|n| n.to_str()) == Some("log.jsonl") {
                return path
                    .parent()
                    .and_then(|dir| dir.file_name())
                    .and_then(|name| name.to_str())
                    .expect("session id")
                    .to_string();
            }
        }
    }
    panic!("no session log under {}", sandbox.state_dir().display());
}

#[cfg(unix)]
#[test]
fn the_plan_becomes_a_hud_and_done_n_flips_a_row_on_a_real_pane() {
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
        Reply::Sse(sse_text(&plan)),
        Reply::Sse(sse_text("step one done [DONE:1]")),
    ]));
    let sandbox = sandbox("plan-hud-pane");
    sandbox.write_grants(true);
    let session = Tmux::new("plan-hud-pane");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("test-model", std::time::Duration::from_secs(30));

    session.send(&["C-M-p"]);
    session.wait_for("plan mode on", std::time::Duration::from_secs(10));
    session.paste_text("make a plan");
    session.send(&["Enter"]);

    // The plan text lands in the transcript and the HUD paints its current
    // row; the badge starts at 0 of 3.
    session.wait_for(
        "• Inspect the repository",
        std::time::Duration::from_secs(60),
    );
    let frame = session.capture();
    assert!(
        frame.contains("○ Change the file"),
        "pending row: {frame:?}"
    );
    assert!(frame.contains("○ Run the check"), "third row: {frame:?}");

    // Gh #409 slice 3: the plan's turn end offers the execute-choice, so the
    // next move is an answer, not a typed message. `track progress` (row 0)
    // starts the execution turn - which is what this row is about (the HUD
    // flipping on `[DONE:1]`), and the dialog is the sanctioned new step. The
    // badge is checked *after* the answer: the dialog's box covers the footer's
    // right side while it is up, so waiting for `[plan: 0/3]` before answering
    // would race the paint.
    session.wait_for("Plan ready. What next?", std::time::Duration::from_secs(30));
    session.send(&["Enter"]);
    session.wait_for("[plan: 0/3]", std::time::Duration::from_secs(30));
    // `[DONE:1]`: row one flips, the badge counts it, the marker is not prose.
    session.wait_for("[plan: 1/3]", std::time::Duration::from_secs(60));
    let frame = session.capture();
    assert!(
        frame.contains("✓ Inspect the repository"),
        "done row: {frame:?}"
    );
    assert!(
        frame.contains("• Change the file"),
        "the current row moved: {frame:?}"
    );
    assert!(
        !frame.contains("[DONE:1]"),
        "the marker is stripped from the transcript: {frame:?}"
    );

    session.send(&["/exit"]);
    session.send(&["Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));

    // The resumed session paints the plan from its log (the startup audit
    // read), with the same done row and count.
    let id = session_id(&sandbox);
    let resumed = Tmux::new("plan-hud-resumed");
    resumed.spawn(&sandbox, Some(&mock), true, &[], &["--resume", &id]);
    resumed.wait_for(
        "✓ Inspect the repository",
        std::time::Duration::from_secs(30),
    );
    resumed.wait_for("[plan: 1/3]", std::time::Duration::from_secs(10));
    resumed.send(&["/exit"]);
    resumed.send(&["Enter"]);
    wait_for_pane_end(&resumed, std::time::Duration::from_secs(15));
}
