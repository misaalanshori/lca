//! The `delegate` built-in (gh #409 §4.2): one child `lca --mode json`
//! worker, a compact parent summary, its live fleet row, and an abort that
//! kills the entire child process group and reaps it (no zombies).
//!
//! The fake child is a `/bin/sh` script emitting the child's documented JSONL
//! events, so the host-side parser, fleet updates and abort path run for real
//! without depending on a provider or a second `lca` build.

#![cfg(unix)] // fake children are /bin/sh scripts
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lca_protocol::fleet::FleetStatus;
use lca_protocol::{ToolCall, ToolResultStatus};
use lca_tools::{CancelFlag, NativeOps, ToolExecutor};

fn scratch(name: &str) -> PathBuf {
    let dir = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn executor(workspace: &Path) -> ToolExecutor {
    ToolExecutor::new(
        Arc::new(NativeOps::default()),
        workspace.to_path_buf(),
        workspace.to_path_buf(),
        65536,
        Some(Duration::from_secs(30)),
    )
}

#[cfg(unix)]
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

fn call(task: &str) -> ToolCall {
    ToolCall {
        call_id: "call-delegate".to_string(),
        name: "delegate".to_string(),
        arguments: serde_json::json!({"task": task, "name": "scout"}).to_string(),
        parent_call_id: None,
    }
}

// Verifies: gh #409 §4.2 - the delegate runs an isolated child, streams its
// JSONL events into the fleet row (turns, usage, current tool, session id) and
// returns only a compact summary to the parent.
#[cfg(unix)]
#[tokio::test]
async fn a_delegate_returns_a_compact_summary_and_tracks_the_workers_events() {
    let ws = scratch("delegate-summary");
    let child = script(
        &ws,
        "child.sh",
        r#"printf '{"type":"session-start","id":"%s"}\n' "$4"
printf '{"type":"turn-start"}\n'
printf '{"type":"tool-call","id":"t1","call_id":"t1","name":"read","arguments":"{\\"path\\":\\"a.txt\\"}","parent_call_id":null}\n'
printf '{"type":"tool-result","id":"t1","call_id":"t1","status":"ok"}\n'
printf '{"type":"text","content":"compact final answer"}\n'
printf '{"type":"usage","input":120,"output":30,"cache_read":0,"cache_write":0,"cache_write_1h":0,"cost":0.02}\n'
printf '{"type":"turn-end","status":"ok","stop_reason":"stop","truncated_session":false}\n'"#,
    );
    let mut exec = executor(&ws);
    exec.set_delegate_bin(child);
    let result = exec
        .execute(&call("do the work"), &mut |_| {}, &CancelFlag::new())
        .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    for needle in [
        "delegated to scout (completed)",
        "turns: 1 · ↑120 ↓30 · $0.02",
        "session_id: delegate-",
        "lca --resume delegate-",
        "compact final answer",
    ] {
        assert!(
            result.content.contains(needle),
            "{needle:?} missing from:\n{}",
            result.content
        );
    }
    let session_id = result
        .extras
        .get("delegate-session-id")
        .cloned()
        .expect("session id extra");
    assert!(session_id.starts_with("delegate-"));
    assert_eq!(
        result.extras.get("delegate-status").map(String::as_str),
        Some("done")
    );

    let fleet = exec.fleet();
    let fleet = lca_protocol::fleet::lock(&fleet);
    let worker = fleet.worker("call-delegate").expect("a fleet row");
    assert_eq!(worker.name, "scout");
    assert_eq!(worker.status, FleetStatus::Completed);
    assert_eq!(worker.turns, 1);
    assert_eq!(worker.usage.input, 120);
    assert_eq!(worker.usage.output, 30);
    assert!(
        (worker.usage.cost - 0.02).abs() < 1e-9,
        "{}",
        worker.usage.cost
    );
    assert_eq!(worker.session_id.as_deref(), Some(session_id.as_str()));
    assert!(worker.current_tool.is_none(), "settled row clears the call");
}

// Verifies: gh #409 §4.2 - the parent gets a bounded summary, never the
// child's bulk: a huge final answer is reduced to the compact summary with an
// omission marker, while the session id still names the resumable child.
#[cfg(unix)]
#[tokio::test]
async fn the_delegate_summary_is_bounded_and_keeps_a_resume_id() {
    let ws = scratch("delegate-bulk");
    let bulk = format!("{}BULK_TAIL_MARKER", "BULK_SENTINEL ".repeat(2000));
    let child = script(
        &ws,
        "big.sh",
        &format!(
            "printf '{{\"type\":\"session-start\",\"id\":\"%s\"}}\\n' \"$4\"\n\
             printf '{{\"type\":\"turn-start\"}}\\n'\n\
             printf '%s\\n' '{{\"type\":\"text\",\"content\":\"{bulk}\"}}'\n\
             printf '%s\\n' '{{\"type\":\"usage\",\"input\":10,\"output\":5,\"cost\":0.0}}'\n\
             printf '%s\\n' '{{\"type\":\"turn-end\",\"status\":\"ok\",\"stop_reason\":\"stop\",\"truncated_session\":false}}'"
        ),
    );
    let mut exec = executor(&ws);
    exec.set_delegate_bin(child);
    let result = exec
        .execute(&call("emit a lot"), &mut |_| {}, &CancelFlag::new())
        .await;
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert!(
        result.content.len() < 6000,
        "the parent summary is bounded ({})",
        result.content.len()
    );
    assert!(
        result.content.matches("BULK_SENTINEL").count() < 300,
        "the child's 2000-line bulk does not ride along"
    );
    assert!(
        result.content.contains("session_id: delegate-"),
        "the summary still carries the resumable id:\n{}",
        result.content
    );
    assert!(
        result.content.contains("showing the first")
            || result.content.contains("showing lines")
            || result.content.contains("omitted"),
        "the truncation is stated, not silent:\n{}",
        result.content
    );
}

fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        std::process::Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

// Verifies: gh #409 §4.2 - Escape cancels while the worker is mid-call:
// the child process group (the shell and its grandchild) is killed and reaped,
// the parent result says "aborted by the user" with the resumable session id,
// and the fleet row records the abort.
#[cfg(unix)]
#[tokio::test]
async fn an_aborted_fleet_leaves_no_child_process_and_records_the_abort() {
    let ws = scratch("delegate-abort");
    let pid_file = ws.join("child.pid");
    let grandchild_file = ws.join("grandchild.pid");
    let child = script(
        &ws,
        "slow.sh",
        &format!(
            "echo $$ > '{pid}'\n\
             sleep 30 & echo $! > '{grand}'\n\
             printf '{{\"type\":\"session-start\",\"id\":\"%s\"}}\\n' \"$4\"\n\
             cat <<'JSON'\n\
             {{\"type\":\"turn-start\"}}\n\
             {{\"type\":\"tool-call\",\"id\":\"t1\",\"call_id\":\"t1\",\"name\":\"read\",\"arguments\":\"{{\\\"path\\\":\\\"note.txt\\\"}}\",\"parent_call_id\":null}}\n\
             JSON\n\
             sleep 30",
            pid = pid_file.display(),
            grand = grandchild_file.display(),
        ),
    );
    let mut exec = executor(&ws);
    exec.set_delegate_bin(child);
    let fleet = exec.fleet();
    let cancel = CancelFlag::new();
    let flag = cancel.clone();
    let call = call("hold the line");
    let handle = tokio::spawn(async move { exec.execute(&call, &mut |_| {}, &flag).await });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    // Wait until the fleet row shows the live call, so the cancel really lands
    // while the worker is inside its tool call.
    while !pid_file.exists()
        || !grandchild_file.exists()
        || !lca_protocol::fleet::lock(&fleet)
            .worker("call-delegate")
            .is_some_and(|worker| {
                worker
                    .current_tool
                    .as_deref()
                    .is_some_and(|tool| tool.starts_with("read"))
            })
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the fake child never started its call"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    while !pid_file.exists() || !grandchild_file.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the fake child never started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let child_pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("child pid")
        .trim()
        .parse()
        .expect("pid");
    let grand_pid: u32 = std::fs::read_to_string(&grandchild_file)
        .expect("grandchild pid")
        .trim()
        .parse()
        .expect("pid");
    assert!(alive(child_pid), "the child is running before the cancel");
    assert!(
        alive(grand_pid),
        "the grandchild is running before the cancel"
    );
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("the abort returns promptly")
        .expect("task joined");
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result.content.contains("aborted by the user"),
        "the parent gets the clear abort result:\n{}",
        result.content
    );
    assert!(
        result.content.contains("session_id: delegate-"),
        "the aborted work keeps its resumable id:\n{}",
        result.content
    );
    assert_eq!(
        result.extras.get("delegate-status").map(String::as_str),
        Some("aborted")
    );
    {
        let fleet = lca_protocol::fleet::lock(&fleet);
        let worker = fleet.worker("call-delegate").expect("the aborted row");
        assert_eq!(worker.status, FleetStatus::Aborted);
        assert_eq!(worker.error.as_deref(), Some("aborted by the user"));
        assert!(worker.current_tool.is_none(), "the row clears the call");
        assert!(
            worker
                .session_id
                .as_deref()
                .is_some_and(|id| id.starts_with("delegate-")),
            "the row records the resumable child session id"
        );
    }
    assert!(!alive(child_pid), "the child process is gone (and reaped)");
    assert!(
        !alive(grand_pid),
        "the child process group's grandchild is gone"
    );
}
