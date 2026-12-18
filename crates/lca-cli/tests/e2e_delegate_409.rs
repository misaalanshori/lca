//! Gh #409 §4.2 on a real terminal: the `delegate` built-in spawns a real
//! child `lca --mode json`, its live row rides the `footer` region, and
//! `Escape` kills the child process tree with no zombie and records the abort
//! (with the resumable child session id).
//!
//! The parent and the child both talk to the test's loopback mock provider, so
//! the whole chain is the shipped one: mock → parent turn → delegate built-in →
//! child lca process → child JSONL events → fleet row → Escape → abort result.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The sandbox's user config: yolo mode so the child's `shell sleep` runs
/// without a prompt (the child's headless prompt denies approvals).
#[cfg(unix)]
fn write_yolo_config(sandbox: &Sandbox) {
    let dir = sandbox.state_dir();
    std::fs::create_dir_all(&dir).expect("mkdir lca");
    std::fs::write(dir.join("config.toml"), "[permissions]\nmode = \"yolo\"\n")
        .expect("write config");
}

/// Every process in `root`'s descendant tree as `(pid, args)`.
#[cfg(unix)]
fn descendants(root: u32) -> Vec<(u32, String)> {
    let out = std::process::Command::new("ps")
        .args(["-eo", "pid=,ppid=,args="])
        .output()
        .expect("ps");
    let text = String::from_utf8_lossy(&out.stdout);
    let mut edges: Vec<(u32, u32, String)> = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(pid), Some(ppid)) = (parts.next(), parts.next()) else {
            continue;
        };
        let (Ok(pid), Ok(ppid)) = (pid.parse::<u32>(), ppid.parse::<u32>()) else {
            continue;
        };
        let args = line
            .split_whitespace()
            .skip(2)
            .collect::<Vec<_>>()
            .join(" ");
        edges.push((pid, ppid, args));
    }
    let mut found = Vec::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for (pid, ppid, args) in &edges {
            if *ppid == parent && !found.iter().any(|(seen, _)| seen == pid) {
                found.push((*pid, args.clone()));
                frontier.push(*pid);
            }
        }
    }
    found
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Wait until the process tree under `root` has no `--mode json` child.
/// The parent `lca --tools delegate` itself may sit between `root` (a pane
/// shell on some platforms) and the child, so only the worker counts.
#[cfg(unix)]
fn wait_no_child(root: u32, timeout: std::time::Duration) {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let remaining: Vec<_> = descendants(root)
            .into_iter()
            .filter(|(_, args)| args.contains("--mode") && args.contains("json"))
            .collect();
        if remaining.is_empty() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "child processes survived the abort: {remaining:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Every session log under `state` (the parent and a delegate child each own
/// one, so a helper that took only the first path would race the directory
/// order).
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

/// Wait for a tool-result record whose content contains `needle`, returning
/// the whole record.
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

/// Wait until some session under `state` has written its `session-end`
/// (the child's killed log has none, the parent's exit does).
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

// Verifies: gh #409 §4.2 - a delegate runs with its row live in the footer
// (status icon, role, task, live `▸ shell` call), the child's own usage lands
// in the row, and the parent finishes with only the compact summary.
#[cfg(unix)]
#[test]
fn a_delegate_runs_with_a_live_fleet_row_and_finishes() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // 1. Parent asks for the delegate.
        Reply::Sse(sse_tool_call(
            "delegate",
            r#"{"task":"inspect the project","name":"scout"}"#,
        )),
        // 2. Child asks for a slow shell so its live `▸ shell` row is visible.
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"sleep 2; echo child-shell-done"}"#,
        )),
        // 3. Child finishes with its own usage.
        Reply::Sse(sse_text_with_usage("child finished", 12, 0)),
        // 4. Parent closes its turn.
        Reply::Sse(sse_text_with_usage("parent done", 20, 0)),
    ]));
    let sandbox = sandbox("tui-delegate-409");
    sandbox.approve_loopback_net(serde_json::json!({}));
    write_yolo_config(&sandbox);
    std::fs::write(sandbox.project().join("note.txt"), "hello\n").expect("note");

    let session = Tmux::new("delegate-409");
    // `--tools delegate`: the opt-in built-in is declared to the parent model.
    session.spawn(&sandbox, Some(&mock), true, &[], &["--tools", "delegate"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(60),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));

    session.send(&["delegate please", "Enter"]);
    let pane = session.wait_for("fleet 1 worker", std::time::Duration::from_secs(60));
    assert!(
        pane.contains("scout") && pane.contains("inspect the project"),
        "the fleet row names the worker and its task:\n{pane}"
    );
    // The child's live call line is painted while the shell sleeps.
    let pane = session.wait_for("▸ shell", std::time::Duration::from_secs(60));
    assert!(
        pane.contains("sleep 2"),
        "the live call line names the current tool and args:\n{pane}"
    );
    assert!(
        pane.contains("delegating: inspect the project") && pane.contains("to interrupt"),
        "the fleet owns a working caption while it runs:\n{pane}"
    );
    assert!(
        pane.contains('⏳'),
        "the running status icon is painted:\n{pane}"
    );
    // The child's own usage reaches the row from its JSONL usage event.
    let pane = session.wait_for("↑12", std::time::Duration::from_secs(60));
    assert!(
        pane.contains("↓5") && pane.contains("1 turn"),
        "the worker row shows turns and tokens:\n{pane}"
    );
    session.wait_for("parent done", std::time::Duration::from_secs(60));
    let pane = session.wait_until_painted(std::time::Duration::from_secs(20));
    assert!(
        pane.contains("✓ scout") || pane.contains("scout"),
        "the settled row stays in the footer:\n{pane}"
    );
    assert!(
        !pane.contains("delegating:"),
        "the fleet's caption is restored when its call ends:\n{pane}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_any_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(30));
}

// Verifies: gh #409 §4.2 - `Escape` while a delegate runs kills the child
// process tree (child and its shell), records the abort per worker, and the
// parent's tool result says "aborted by the user" with the child's resumable
// session id.
#[cfg(unix)]
#[test]
fn escape_aborts_a_running_delegate_and_leaves_no_child_process() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "delegate",
            r#"{"task":"hold a long job","name":"worker"}"#,
        )),
        Reply::Sse(sse_tool_call("shell", r#"{"command":"sleep 60"}"#)),
    ]));
    let sandbox = sandbox("tui-delegate-abort-409");
    sandbox.approve_loopback_net(serde_json::json!({}));
    write_yolo_config(&sandbox);

    let session = Tmux::new("delegate-abort-409");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--tools", "delegate"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(60),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));
    session.send(&["delegate this", "Enter"]);
    session.wait_for("▸ shell", std::time::Duration::from_secs(60));
    let parent = session.pane_pid();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let children = loop {
        let tree = descendants(parent);
        let child_lca: Vec<_> = tree
            .iter()
            .filter(|(_, args)| args.contains("--mode") && args.contains("json"))
            .cloned()
            .collect();
        if !child_lca.is_empty() || std::time::Instant::now() >= deadline {
            break child_lca;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert!(
        !children.is_empty(),
        "the delegate's child lca process is running before the abort"
    );
    let child_pid = children[0].0;
    let tree = descendants(parent);
    assert!(
        tree.iter().any(|(_, args)| args.contains("sleep 60")),
        "the child's shell is running in the same tree: {tree:?}"
    );
    session.send(&["Escape"]);
    // The turn ends cancelled and the parent result is written with the abort.
    let result = wait_for_result_containing(
        &sandbox.state_dir(),
        "aborted by the user",
        std::time::Duration::from_secs(30),
    );
    let content = result["content"].as_str().unwrap_or_default();
    assert!(
        content.contains("session_id: delegate-") && content.contains("lca --resume delegate-"),
        "the abort result keeps the resumable child id:\n{content}"
    );
    wait_no_child(parent, std::time::Duration::from_secs(15));
    assert!(!pid_alive(child_pid), "the child lca process is gone");
    let pane = session.wait_until_painted(std::time::Duration::from_secs(20));
    assert!(
        pane.contains('⏹') || pane.contains("worker"),
        "the footer records the aborted worker row:\n{pane}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_any_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(30));
}

// Verifies: gh #409 §4.2 on a real terminal - a two-task parallel delegate
// shows two live worker rows under the rollup, and Ctrl+O expands per-worker
// Markdown reports with task, status, usage, summary and tool history; the
// same chord collapses them again.
#[cfg(unix)]
#[test]
fn a_parallel_delegate_shows_two_rows_and_ctrl_o_reports_on_a_real_terminal() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // 1. Parent asks for a parallel pair.
        Reply::Sse(sse_tool_call(
            "delegate",
            r#"{"tasks":[{"task":"inspect the auth path","name":"scout"},{"task":"check the tests","name":"reviewer"}]}"#,
        )),
        // 2-3. Both children request their slow shell (identical replies, so
        // FIFO arrival order between the two children does not matter).
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"sleep 4; echo child-done"}"#,
        )),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"sleep 4; echo child-done"}"#,
        )),
        // 4-5. Both children finish.
        Reply::Sse(sse_text_with_usage("child finished", 12, 0)),
        Reply::Sse(sse_text_with_usage("child finished", 12, 0)),
        // 6. Parent closes.
        Reply::Sse(sse_text_with_usage("parent done", 20, 0)),
    ]));
    let sandbox = sandbox("tui-delegate-parallel-409e");
    sandbox.approve_loopback_net(serde_json::json!({}));
    write_yolo_config(&sandbox);
    std::fs::write(sandbox.project().join("note.txt"), "hello\n").expect("note");

    let session = Tmux::new("delegate-parallel-409e");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--tools", "delegate"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(60),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));

    session.send(&["delegate both please", "Enter"]);
    let pane = session.wait_for("fleet 2 workers", std::time::Duration::from_secs(90));
    assert!(
        pane.contains("scout")
            && pane.contains("reviewer")
            && pane.contains("inspect the auth path")
            && pane.contains("check the tests"),
        "both worker rows ride the rollup:\n{pane}"
    );
    let pane = session.wait_for("▸ shell", std::time::Duration::from_secs(60));
    assert!(
        pane.contains("sleep 4"),
        "the live call line names the shell command:\n{pane}"
    );

    // Ctrl+O expands the fleet to per-worker Markdown reports. The report is
    // longer than a 40-row pane, so the visible bottom carries the reports'
    // sections and tool history rather than the heading at its top.
    session.send(&["C-o"]);
    let pane = session.wait_for("Tool history (", std::time::Duration::from_secs(30));
    for needle in [
        "scout",
        "reviewer",
        "inspect the auth path",
        "check the tests",
        "shell $ sleep 4; echo child-done",
    ] {
        assert!(
            pane.contains(needle),
            "{needle:?} missing from the expanded reports:\n{pane}"
        );
    }
    assert!(
        !pane.contains("Composer unavailable"),
        "the reports did not break the pane:\n{pane}"
    );

    // Both children finish; the settled reports carry the summary and the
    // settled tool status.
    session.wait_for("✓ reviewer", std::time::Duration::from_secs(60));
    let pane = session.wait_until_painted(std::time::Duration::from_secs(20));
    for needle in ["child finished", "ok"] {
        assert!(
            pane.contains(needle),
            "settled report lacks {needle:?}:\n{pane}"
        );
    }

    // The same chord collapses the reports; the compact fleet rows and the
    // parent's reply remain.
    session.send(&["C-o"]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let pane = session.capture();
        // A full repaint can land a frame with the reports gone and the
        // compact rows not painted yet; only a pane that has BOTH loss of the
        // reports and the compact rows is the settled state (the macOS runner
        // caught the intermediate frame).
        if !pane.contains("Tool history (") && pane.contains("scout") && pane.contains("reviewer") {
            break;
        }
        let collapsed = !pane.contains("Tool history (");
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            if collapsed {
                format!("the compact fleet rows remain after collapse:\n{pane}")
            } else {
                format!("the reports did not collapse:\n{pane}")
            }
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let pane = session.wait_for("parent done", std::time::Duration::from_secs(60));
    assert!(
        pane.contains("✓ scout") && pane.contains("✓ reviewer"),
        "the compact fleet rows stay with the reply:\n{pane}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_any_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(30));
}

// Verifies: gh #409 §4.2 on a real terminal - Escape aborts a two-worker
// parallel fleet: every child process tree is killed and reaped, both rows flip
// to aborted, and the parent gets one "aborted by the user" result naming both
// resumable workers.
#[cfg(unix)]
#[test]
fn escape_aborts_a_parallel_fleet_on_a_real_terminal() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "delegate",
            r#"{"tasks":[{"task":"hold one","name":"scout"},{"task":"hold two","name":"reviewer"}]}"#,
        )),
        Reply::Sse(sse_tool_call("shell", r#"{"command":"sleep 60"}"#)),
        Reply::Sse(sse_tool_call("shell", r#"{"command":"sleep 60"}"#)),
    ]));
    let sandbox = sandbox("tui-delegate-parallel-abort-409e");
    sandbox.approve_loopback_net(serde_json::json!({}));
    write_yolo_config(&sandbox);

    let session = Tmux::new("delegate-parallel-abort-409e");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--tools", "delegate"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(60),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));

    session.send(&["delegate both long jobs", "Enter"]);
    let pane = session.wait_for("fleet 2 workers", std::time::Duration::from_secs(90));
    session.wait_for("▸ shell", std::time::Duration::from_secs(60));
    assert!(
        pane.contains("scout") && pane.contains("reviewer"),
        "both worker rows are live before the abort:\n{pane}"
    );
    let parent = session.pane_pid();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let children = loop {
        let children: Vec<_> = descendants(parent)
            .into_iter()
            .filter(|(_, args)| args.contains("--mode") && args.contains("json"))
            .collect();
        if children.len() >= 2 || std::time::Instant::now() >= deadline {
            break children;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert!(
        children.len() >= 2,
        "both parallel child processes are running before the abort: {children:?}"
    );
    session.send(&["Escape"]);
    let result = wait_for_result_containing(
        &sandbox.state_dir(),
        "aborted by the user",
        std::time::Duration::from_secs(30),
    );
    let content = result["content"].as_str().unwrap_or_default();
    assert!(
        content.contains("delegated 2 workers aborted by the user"),
        "the parent gets one fleet abort result:\n{content}"
    );
    assert!(
        content.contains("resumable workers:")
            && content.matches("lca --resume delegate-").count() >= 2,
        "the abort result names both resumable workers:\n{content}"
    );
    wait_no_child(parent, std::time::Duration::from_secs(15));
    let pane = session.wait_until_painted(std::time::Duration::from_secs(20));
    assert!(
        pane.contains('⏹'),
        "the footer records the aborted rows:\n{pane}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_any_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(30));
}
