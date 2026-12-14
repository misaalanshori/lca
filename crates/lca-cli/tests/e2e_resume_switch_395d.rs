//! Gh #635 x gh #395 slice 4 on a real pane: **a resumed session is the one the
//! next prompt is written into.**
//!
//! The defect this guards was found by the 2026-12-14 manual pass, not by a test:
//! `/resume`'s in-place switch moved only the host's current-session cell, and the
//! per-turn binding (gh #635) then put that cell back on the *tab's* id - so after
//! resuming session A and typing, the user record landed in the launch session B
//! instead. The tab id is the write target, so the switch has to adopt the session
//! in the visible tab.
//!
//! The row reads the **logs**, not the screen: a pane that looks resumed proves
//! nothing about where the next record went.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The project's session directories, each with the log text that names it.
#[cfg(unix)]
fn session_logs(sandbox: &common::Sandbox) -> Vec<(String, String)> {
    let sessions = sandbox.state_dir().join("sessions");
    let mut out = Vec::new();
    let mut stack = vec![sessions];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let log = path.join("log.jsonl");
            if log.is_file() {
                out.push((
                    path.display().to_string(),
                    std::fs::read_to_string(&log).unwrap_or_default(),
                ));
            } else {
                stack.push(path);
            }
        }
    }
    out
}

#[cfg(unix)]
#[test]
fn a_prompt_after_resuming_writes_into_the_resumed_session() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text("seeded")),
        Reply::Sse(sse_text("pong")),
    ]));
    let sandbox = sandbox("resume-switch-395d");
    // One real session, written by the product.
    let seeded = sandbox.run(Some(&mock), &["--model", "zen-free", "-p", "seed"]);
    assert_eq!(
        seeded.status.code(),
        Some(0),
        "seed stderr: {}",
        stderr(&seeded)
    );
    let before = session_logs(&sandbox);
    assert_eq!(before.len(), 1, "one seeded session: {before:?}");
    let (seeded_dir, _) = before[0].clone();

    let session = Tmux::new("resume-switch-395d");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("test-model", std::time::Duration::from_secs(30));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));

    // Resume the seeded session: it is the only row (a launch session with no
    // messages is hidden, exactly as `/resume` shows it to a user).
    session.send(&["/resume", "Enter"]);
    session.wait_for("ctrl+r rename", std::time::Duration::from_secs(20));
    session.send(&["Enter"]);
    session.wait_for("switched to session", std::time::Duration::from_secs(15));

    // One prompt, through a real turn.
    session.send(&["after resume"]);
    session.send(&["Enter"]);
    session.wait_for("pong", std::time::Duration::from_secs(30));

    let after = session_logs(&sandbox);
    let (resumed_dir, resumed_log) = after
        .iter()
        .find(|(dir, _)| *dir == seeded_dir)
        .expect("the seeded session is still there");
    assert!(
        resumed_log.contains("after resume"),
        "the prompt was written into the resumed session {resumed_dir}:\n{resumed_log}"
    );
    for (dir, log) in &after {
        if *dir == seeded_dir {
            continue;
        }
        assert!(
            !log.contains("after resume"),
            "no other session received the prompt, and {dir} did:\n{log}"
        );
    }

    session.send(&["/exit"]);
    session.send(&["Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
