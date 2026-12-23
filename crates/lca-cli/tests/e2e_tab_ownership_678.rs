//! Real-terminal row for gh #678 and #670: an idle visible tab can `/clone`
//! while another tab's turn runs, the clone switches that tab only, the
//! background turn keeps writing its owner log, and Ctrl+W closes the idle
//! visible tab while the background turn continues.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
fn session_logs(state: &std::path::Path) -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.file_name().is_some_and(|name| name == "log.jsonl") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(state, &mut found);
    found.sort();
    found
}

#[cfg(unix)]
fn poll_until<T>(timeout: std::time::Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "condition did not hold within {timeout:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

// Verifies: gh #678 + #670 - with Tab 0 running a long turn and Tab 1 idle,
// `/clone` in Tab 1 creates and switches Tab 1 to the clone with its title/id
// notice while Tab 0's turn keeps writing its own log; Ctrl+W then closes the
// idle visible tab and lands on the running owner tab, which finishes normally.
#[cfg(unix)]
#[test]
fn an_idle_visible_tab_can_clone_and_close_while_a_background_turn_runs() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text_with_usage("tab one seed answer", 10, 0)),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"sleep 8; echo child-shell-done"}"#,
        )),
        Reply::Sse(sse_text_with_usage("background turn done", 30, 0)),
    ]));
    let sandbox = sandbox("tab-ownership-678-nav");
    sandbox.approve_loopback_net(serde_json::json!({}));

    let session = Tmux::new("tab-ownership-678-nav");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    // Tab 1 exists and has its own seeded session before the long turn
    // (opening mid-turn is refused by design).
    session.send(&["C-t"]);
    let _ = session.wait_settled_for("untitled", std::time::Duration::from_secs(10));
    session.send(&["tab one seed", "Enter"]);
    session.wait_for("tab one seed answer", std::time::Duration::from_secs(45));
    session.wait_settled_for("done", std::time::Duration::from_secs(25));
    session.send(&["M-1"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));
    session.send(&["long background task", "Enter"]);
    let pane = session.wait_for("sleep 8", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("long background task"),
        "the background turn is running in Tab 0:\n{pane}"
    );
    // Switch to idle Tab 1 and clone it mid-turn.
    session.send(&["M-2"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));
    session.send(&["/clone copy", "Enter"]);
    let pane = session.wait_for(
        "cloned session as 'copy'",
        std::time::Duration::from_secs(20),
    );
    let clone_id = pane
        .split("cloned session as 'copy' (")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .unwrap_or_default()
        .to_string();
    assert!(
        !clone_id.is_empty() && pane.contains(&format!("cloned session as 'copy' ({clone_id})")),
        "the clone notice names both its title and id:\n{pane}"
    );
    assert!(
        pane.contains(&format!("switched to session {clone_id}")),
        "the idle visible tab switched to the clone:\n{pane}"
    );

    // The background turn keeps its own log; the clone never receives the
    // post-clone assistant answer (or the background turn's result).
    let done_log = poll_until(std::time::Duration::from_secs(40), || {
        let logs = session_logs(&sandbox.state_dir());
        logs.into_iter().find(|log| {
            std::fs::read_to_string(log)
                .map(|text| text.contains("background turn done"))
                .unwrap_or(false)
        })
    });
    assert!(
        done_log.to_string_lossy().contains("/"),
        "the background turn wrote a session log"
    );
    let logs_with_done: Vec<_> = session_logs(&sandbox.state_dir())
        .into_iter()
        .filter(|log| {
            std::fs::read_to_string(log)
                .map(|text| text.contains("background turn done"))
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(
        logs_with_done.len(),
        1,
        "exactly the owner tab's session received the background reply: {logs_with_done:?}"
    );

    // Close the idle visible clone tab while Tab 0 ran (or just settled): no
    // refusal, and the owner tab is the survivor showing the finished turn.
    session.send(&["C-w"]);
    let pane = poll_until(std::time::Duration::from_secs(15), || {
        let pane = session.capture();
        (pane.contains("background turn done")
            && !pane.contains("this tab's turn is still running"))
        .then_some(pane)
    });
    assert!(
        !pane.contains("this tab's turn is still running"),
        "closing an idle visible tab was never refused:\n{pane}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(20));
}
