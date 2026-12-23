//! Real-terminal rows for gh #674: a delegate fleet keeps its rows and real
//! outcome when the reader switches tabs while workers run (single and chained).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
fn write_yolo_config(sandbox: &Sandbox) {
    let dir = sandbox.state_dir();
    std::fs::create_dir_all(&dir).expect("mkdir lca");
    std::fs::write(dir.join("config.toml"), "[permissions]\nmode = \"yolo\"\n")
        .expect("write config");
}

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
fn wait_for_result_containing(
    state: &std::path::Path,
    needle: &str,
    timeout: std::time::Duration,
) -> serde_json::Value {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        for log in session_logs(state) {
            let Ok(text) = std::fs::read_to_string(&log) else {
                continue;
            };
            for line in text.lines() {
                let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                if record["t"] == "tool-result"
                    && record["content"]
                        .as_str()
                        .is_some_and(|content| content.contains(needle))
                {
                    return record;
                }
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no tool-result containing {needle:?} under {}",
            state.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

#[cfg(unix)]
fn wait_for_any_session_end(state: &std::path::Path, timeout: std::time::Duration) {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let ended = session_logs(state).iter().any(|log| {
            std::fs::read_to_string(log)
                .map(|text| text.contains("\"t\":\"session-end\""))
                .unwrap_or(false)
        });
        if ended {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no session-end record under {}",
            state.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

// Verifies: gh #674 - switching to another tab while a single delegate worker
// runs leaves its fleet row intact and the parent's result reports Completed
// with summary, turns, usage and resumable session id (never "lost its fleet
// row"); switching back still shows the completed row.
#[cfg(unix)]
#[test]
fn switching_tabs_mid_delegate_keeps_the_fleet_and_a_completed_worker_reports_success() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "delegate",
            r#"{"task":"inspect the project","name":"scout"}"#,
        )),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"sleep 5; echo child-shell-done"}"#,
        )),
        Reply::Sse(sse_text_with_usage("child finished", 12, 0)),
        Reply::Sse(sse_text_with_usage("parent done", 20, 0)),
    ]));
    let sandbox = sandbox("tab-ownership-674-single");
    sandbox.approve_loopback_net(serde_json::json!({}));
    write_yolo_config(&sandbox);

    let session = Tmux::new("tab-ownership-674-single");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--tools", "delegate"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(60),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));

    // Open the second tab first, then return to Tab 0 to start the delegate.
    session.send(&["C-t"]);
    let _ = session.wait_settled_for("untitled", std::time::Duration::from_secs(10));
    session.send(&["M-1"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));

    session.send(&["delegate please", "Enter"]);
    let pane = session.wait_for("fleet 1 worker", std::time::Duration::from_secs(60));
    assert!(
        pane.contains("scout") && pane.contains("inspect the project"),
        "the fleet row names the worker and task before switching:\n{pane}"
    );
    let _ = session.wait_for("▸ shell", std::time::Duration::from_secs(30));
    // Move to Tab 1 while the child sleeps; keep it visible until the parent
    // turn settles in the background.
    session.send(&["M-2"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));
    let result = wait_for_result_containing(
        &sandbox.state_dir(),
        "delegated to scout (completed)",
        std::time::Duration::from_secs(60),
    );
    let content = result["content"].as_str().unwrap_or_default();
    assert!(
        content.contains("delegated to scout (completed)")
            && content.contains("child finished")
            && content.contains("session_id: delegate-"),
        "the parent result reports real completion with summary and session id:\n{content}"
    );
    assert!(
        content.contains("turns: 1") && content.contains("↑12"),
        "the worker's turns and usage survived the switch:\n{content}"
    );
    assert!(
        !content.contains("lost its fleet row"),
        "the completed worker was not reported failed:\n{content}"
    );
    // Back on Tab 0 the completed row and reply are visible and not lost.
    session.send(&["M-1"]);
    let pane = session.wait_for("✓ scout", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("parent done"),
        "the parent reply and completed row stay on Tab 0:\n{pane}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_any_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(20));
}

// Verifies: gh #674 - a chained fleet continues through a mid-run tab switch:
// both steps report Completed with their own summaries and the chain result is
// all-done, not stopped at step 1.
#[cfg(unix)]
#[test]
fn a_chained_delegate_continues_across_a_tab_switch_and_reports_both_completed() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "delegate",
            r#"{"chain":[{"task":"first step","name":"first"},{"task":"second step","name":"second"}]}"#,
        )),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"sleep 4; echo one"}"#,
        )),
        Reply::Sse(sse_text_with_usage("first finished", 12, 0)),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"sleep 2; echo two"}"#,
        )),
        Reply::Sse(sse_text_with_usage("second finished", 14, 0)),
        Reply::Sse(sse_text_with_usage("parent chain done", 20, 0)),
    ]));
    let sandbox = sandbox("tab-ownership-674-chain");
    sandbox.approve_loopback_net(serde_json::json!({}));
    write_yolo_config(&sandbox);

    let session = Tmux::new("tab-ownership-674-chain");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--tools", "delegate"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(60),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));

    session.send(&["C-t"]);
    let _ = session.wait_settled_for("untitled", std::time::Duration::from_secs(10));
    session.send(&["M-1"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));
    session.send(&["delegate a chain", "Enter"]);
    let pane = session.wait_for("fleet 1 worker", std::time::Duration::from_secs(60));
    assert!(
        pane.contains("first"),
        "the first chain step is visible:\n{pane}"
    );
    let _ = session.wait_for("▸ shell", std::time::Duration::from_secs(30));
    session.send(&["M-2"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));
    let result = wait_for_result_containing(
        &sandbox.state_dir(),
        "delegated chain of 2 steps (all done)",
        std::time::Duration::from_secs(60),
    );
    let content = result["content"].as_str().unwrap_or_default();
    for needle in [
        "delegated chain of 2 steps (all done)",
        "### step 1: first (done)",
        "first finished",
        "### step 2: second (done)",
        "second finished",
    ] {
        assert!(content.contains(needle), "{needle:?} missing:\n{content}");
    }
    assert!(
        !content.contains("lost its fleet row") && !content.contains("not started"),
        "the chain neither lost a row nor skipped step 2:\n{content}"
    );
    session.send(&["M-1"]);
    let pane = session.wait_for("✓ second", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("parent chain done"),
        "the parent reply and both rows stay on Tab 0:\n{pane}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_any_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(20));
}
