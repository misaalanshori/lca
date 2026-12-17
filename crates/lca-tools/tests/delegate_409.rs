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

fn call_args(call_id: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        call_id: call_id.to_string(),
        name: "delegate".to_string(),
        arguments: args.to_string(),
        parent_call_id: None,
    }
}

fn worker_rows(exec: &ToolExecutor) -> Vec<lca_protocol::fleet::FleetWorker> {
    lca_protocol::fleet::lock(&exec.fleet()).workers().to_vec()
}

// Verifies: gh #409 §4.2 - a parallel delegate starts one isolated child per
// task, both rows live at once with their own session ids, each child's events
// land on its own row, and the parent gets one compact summary per worker plus
// the summed rollup.
#[cfg(unix)]
#[tokio::test]
async fn a_parallel_delegate_runs_each_task_in_its_own_child_with_a_row() {
    let ws = scratch("delegate-parallel");
    let child = script(
        &ws,
        "parallel.sh",
        r#"sid="$4"; prompt="$6"
printf '{"type":"session-start","id":"%s"}\n' "$sid"
printf '{"type":"turn-start"}\n'
: > "started.$sid"
n=0
while [ "$(ls started.delegate-* 2>/dev/null | wc -l)" -lt 2 ] && [ "$n" -lt 100 ]; do sleep 0.05; n=$((n+1)); done
sleep 0.4
printf '%s\n' '{"type":"tool-call","id":"t1","call_id":"t1","name":"read","arguments":"{\"path\":\"note.txt\"}","parent_call_id":null}'
printf '%s\n' '{"type":"tool-result","id":"t1","call_id":"t1","status":"ok"}'
case "$prompt" in
  *alpha*) printf '%s\n' '{"type":"text","content":"result for alpha"}' ;;
  *) printf '%s\n' '{"type":"text","content":"result for bravo"}' ;;
esac
printf '%s\n' '{"type":"usage","input":10,"output":5,"cost":0.01}'
printf '%s\n' '{"type":"turn-end","status":"ok","stop_reason":"stop","truncated_session":false}'"#,
    );
    let mut exec = executor(&ws);
    exec.set_delegate_bin(child);
    let fleet = exec.fleet();
    let call = call_args(
        "call-par",
        serde_json::json!({
            "tasks": [
                {"task": "alpha", "name": "scout"},
                {"task": "bravo", "name": "reviewer"},
            ]
        }),
    );
    let handle =
        tokio::spawn(async move { exec.execute(&call, &mut |_| {}, &CancelFlag::new()).await });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let live = loop {
        let rows = lca_protocol::fleet::lock(&fleet).workers().to_vec();
        let started = std::fs::read_dir(&ws)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with("started.delegate-")
                    })
                    .count()
            })
            .unwrap_or(0);
        let pids: Vec<u32> = rows.iter().filter_map(|w| w.pid).collect();
        if rows.len() == 2 && started == 2 && pids.len() == 2 && pids.iter().all(|pid| alive(*pid))
        {
            break rows;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "both parallel workers never ran together: rows={rows:?} started={started}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(live.len(), 2, "two workers, one row each");
    for row in &live {
        assert_eq!(row.status, FleetStatus::Running);
        assert!(
            row.session_id
                .as_deref()
                .is_some_and(|id| id.starts_with("delegate-")),
            "session id recorded on the live row"
        );
    }
    assert_ne!(
        live[0].session_id, live[1].session_id,
        "each child has its own session id"
    );
    let result = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("parallel delegates finish promptly")
        .expect("task joined");
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    for needle in [
        "delegated 2 workers (2 done, 0 failed)",
        "fleet: 2 workers · 2 turns · ↑20 ↓10 · $0.02",
        "### scout (done)",
        "result for alpha",
        "### reviewer (done)",
        "result for bravo",
    ] {
        assert!(
            result.content.contains(needle),
            "{needle:?} missing:\n{}",
            result.content
        );
    }
    let rows = {
        let fleet = lca_protocol::fleet::lock(&fleet);
        fleet.workers().to_vec()
    };
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|w| w.status == FleetStatus::Completed));
    assert!(rows.iter().all(|w| w.summary.is_some()));
    assert!(
        rows.iter().all(|w| w
            .tool_history
            .iter()
            .any(|call| call.name == "read" && call.status == "ok")),
        "each row keeps the child's tool history: {rows:?}"
    );
}

// Verifies: gh #409 §4.2 - the parallel cap (4) is enforced before any child
// starts: a fifth task is refused with the bound named and the fleet stays
// empty. Also rejects mixed modes and an oversized chain.
#[cfg(unix)]
#[tokio::test]
async fn the_parallel_cap_is_enforced() {
    let ws = scratch("delegate-cap");
    let child = script(&ws, "touched.sh", "touch ran\nsleep 30");
    let mut exec = executor(&ws);
    exec.set_delegate_bin(child);
    let tasks: Vec<String> = (0..5).map(|i| format!("task {i}")).collect();
    let call = call_args("call-cap", serde_json::json!({ "tasks": tasks }));
    let result = exec.execute(&call, &mut |_| {}, &CancelFlag::new()).await;
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result.content.contains("at most 4 parallel tasks"),
        "the refusal names the cap:\n{}",
        result.content
    );
    assert!(
        !ws.join("ran").exists(),
        "no child started when the cap is exceeded"
    );
    assert!(
        worker_rows(&exec).is_empty(),
        "no fleet rows for a refused call"
    );

    let mixed = call_args(
        "call-mixed",
        serde_json::json!({"task": "a", "tasks": ["b"]}),
    );
    let result = exec.execute(&mixed, &mut |_| {}, &CancelFlag::new()).await;
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(result.content.contains("exactly one"), "{}", result.content);
    assert!(worker_rows(&exec).is_empty());

    let chain: Vec<serde_json::Value> =
        (0..9).map(|i| serde_json::json!(format!("s{i}"))).collect();
    let too_long = call_args("call-long", serde_json::json!({ "chain": chain }));
    let result = exec
        .execute(&too_long, &mut |_| {}, &CancelFlag::new())
        .await;
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result.content.contains("at most 8 chain steps"),
        "{}",
        result.content
    );
    assert!(worker_rows(&exec).is_empty());
}

// Verifies: gh #409 §4.2 - a chain runs its steps in order and each worker
// after the first receives the previous worker's summary as part of its prompt
// (`{previous}` or the appended block); the parent sees each compact summary
// and the rollup.
#[cfg(unix)]
#[tokio::test]
async fn a_chained_delegate_feeds_the_previous_summary_into_the_next_task() {
    let ws = scratch("delegate-chain");
    let child = script(
        &ws,
        "chain.sh",
        r#"sid="$4"; prompt="$6"
printf 'BEGIN_PROMPT\n%s\nEND_PROMPT\n' "$prompt" >> prompts.log
printf '{"type":"session-start","id":"%s"}\n' "$sid"
printf '{"type":"turn-start"}\n'
case "$prompt" in
  *STEP_ONE*) summary="SCOUT_FOUND_THE_KEY_42" ;;
  *) summary="WORKER_USED_PREVIOUS" ;;
esac
printf '{"type":"text","content":"%s"}\n' "$summary"
printf '%s\n' '{"type":"usage","input":10,"output":5,"cost":0.01}'
printf '%s\n' '{"type":"turn-end","status":"ok","stop_reason":"stop","truncated_session":false}'"#,
    );
    let mut exec = executor(&ws);
    exec.set_delegate_bin(child);
    let call = call_args(
        "call-chain",
        serde_json::json!({
            "chain": [
                {"task": "STEP_ONE find the key", "name": "scout"},
                {"task": "STEP_TWO use {previous} to finish", "name": "worker"},
            ]
        }),
    );
    let result = exec.execute(&call, &mut |_| {}, &CancelFlag::new()).await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    let log = std::fs::read_to_string(ws.join("prompts.log")).expect("prompt log");
    let prompts: Vec<&str> = log.split("BEGIN_PROMPT\n").skip(1).collect();
    assert_eq!(prompts.len(), 2, "one child per chain step:\n{log}");
    assert!(
        prompts[0].contains("STEP_ONE") && !prompts[0].contains("SCOUT_FOUND_THE_KEY_42"),
        "the first step has no previous summary yet:\n{}",
        prompts[0]
    );
    assert!(
        prompts[1].contains("STEP_TWO") && prompts[1].contains("SCOUT_FOUND_THE_KEY_42"),
        "the second worker's prompt carries the first worker's summary:\n{}",
        prompts[1]
    );
    for needle in [
        "delegated chain of 2 steps (all done)",
        "fleet: 2 workers · 2 turns · ↑20 ↓10 · $0.02",
        "### step 1: scout (done)",
        "SCOUT_FOUND_THE_KEY_42",
        "### step 2: worker (done)",
        "WORKER_USED_PREVIOUS",
    ] {
        assert!(
            result.content.contains(needle),
            "{needle:?} missing:\n{}",
            result.content
        );
    }
    let rows = worker_rows(&exec);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|w| w.status == FleetStatus::Completed));
    assert!(rows.iter().all(|w| w.session_id.is_some()));
}

// Verifies: gh #409 §4.2 - a failed chain step stops the chain: later steps
// never spawn, the result says which step failed, and there is no automatic
// retry (the failed prompt appears once).
#[cfg(unix)]
#[tokio::test]
async fn a_failed_chain_step_stops_the_chain_and_says_which() {
    let ws = scratch("delegate-chain-fail");
    let child = script(
        &ws,
        "chain-fail.sh",
        r#"sid="$4"; prompt="$6"
printf 'BEGIN_PROMPT\n%s\nEND_PROMPT\n' "$prompt" >> prompts.log
printf '{"type":"session-start","id":"%s"}\n' "$sid"
printf '{"type":"turn-start"}\n'
case "$prompt" in
  *FAIL_STEP*)
    printf '%s\n' '{"type":"error","message":"step two exploded"}'
    exit 1 ;;
  *) ;;
esac
printf '%s\n' '{"type":"text","content":"step ok"}'
printf '%s\n' '{"type":"usage","input":10,"output":5,"cost":0.01}'
printf '%s\n' '{"type":"turn-end","status":"ok","stop_reason":"stop","truncated_session":false}'"#,
    );
    let mut exec = executor(&ws);
    exec.set_delegate_bin(child);
    let call = call_args(
        "call-chain-fail",
        serde_json::json!({
            "chain": [
                {"task": "STEP_ONE ok", "name": "scout"},
                {"task": "FAIL_STEP two", "name": "builder"},
                {"task": "STEP_THREE never", "name": "reviewer"},
            ]
        }),
    );
    let result = exec.execute(&call, &mut |_| {}, &CancelFlag::new()).await;
    assert_eq!(result.status, ToolResultStatus::Error);
    for needle in [
        "delegated chain of 3 steps; stopped at step 2 (builder): failed",
        "not started: step 3 (reviewer)",
        "step two exploded",
        "### step 2: builder (failed)",
    ] {
        assert!(
            result.content.contains(needle),
            "{needle:?} missing:\n{}",
            result.content
        );
    }
    let log = std::fs::read_to_string(ws.join("prompts.log")).expect("prompt log");
    assert_eq!(
        log.matches("BEGIN_PROMPT").count(),
        2,
        "the third step never spawned and the failed step ran once:\n{log}"
    );
    assert!(!log.contains("STEP_THREE"), "third step never ran:\n{log}");
    let rows = worker_rows(&exec);
    assert_eq!(rows.len(), 2, "only started steps get rows");
    assert_eq!(rows[0].status, FleetStatus::Completed);
    assert_eq!(rows[1].status, FleetStatus::Failed);
    assert!(
        rows[1]
            .error
            .as_deref()
            .is_some_and(|reason| reason.contains("step two exploded")),
        "{:?}",
        rows[1].error
    );
}

// Verifies: gh #409 §4.2 - Escape (cancel) aborts a parallel fleet: every
// child's process tree is killed and reaped, every row flips to aborted, and
// the parent gets one "aborted by the user" result naming each resumable
// worker's session id.
#[cfg(unix)]
#[tokio::test]
async fn escape_aborts_a_parallel_fleet_and_leaves_no_child_process() {
    let ws = scratch("delegate-parallel-abort");
    let child = script(
        &ws,
        "slow-parallel.sh",
        r#"sid="$4"
echo $$ > "child.$sid.pid"
sleep 30 &
echo $! > "grand.$sid.pid"
printf '{"type":"session-start","id":"%s"}\n' "$sid"
printf '{"type":"turn-start"}\n'
printf '%s\n' '{"type":"tool-call","id":"t1","call_id":"t1","name":"read","arguments":"{\"path\":\"note.txt\"}","parent_call_id":null}'
sleep 30"#,
    );
    let mut exec = executor(&ws);
    exec.set_delegate_bin(child);
    let fleet = exec.fleet();
    let cancel = CancelFlag::new();
    let flag = cancel.clone();
    let call = call_args(
        "call-par-abort",
        serde_json::json!({
            "tasks": [
                {"task": "hold one", "name": "scout"},
                {"task": "hold two", "name": "reviewer"},
            ]
        }),
    );
    let handle = tokio::spawn(async move { exec.execute(&call, &mut |_| {}, &flag).await });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut child_pids = Vec::new();
    let mut grand_pids = Vec::new();
    loop {
        let rows = lca_protocol::fleet::lock(&fleet).workers().to_vec();
        let mut files = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&ws) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("child.") && name.ends_with(".pid") {
                    files.push(entry.path());
                }
            }
        }
        let ready = rows.len() == 2
            && rows.iter().all(|w| {
                w.current_tool
                    .as_deref()
                    .is_some_and(|tool| tool.starts_with("read"))
            })
            && files.len() == 2;
        if ready {
            for row in &rows {
                let sid = row.session_id.clone().expect("session id");
                let child_pid: u32 = std::fs::read_to_string(ws.join(format!("child.{sid}.pid")))
                    .expect("child pid")
                    .trim()
                    .parse()
                    .expect("pid");
                let grand_pid: u32 = std::fs::read_to_string(ws.join(format!("grand.{sid}.pid")))
                    .expect("grand pid")
                    .trim()
                    .parse()
                    .expect("pid");
                child_pids.push(child_pid);
                grand_pids.push(grand_pid);
            }
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "both parallel children never reached their live call: rows={rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for pid in child_pids.iter().chain(grand_pids.iter()) {
        assert!(alive(*pid), "process {pid} is running before the cancel");
    }
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("the parallel abort returns promptly")
        .expect("task joined");
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result.content.contains("aborted by the user"),
        "the parent gets one abort result:\n{}",
        result.content
    );
    for (index, row) in {
        let fleet = lca_protocol::fleet::lock(&fleet);
        fleet.workers().to_vec()
    }
    .iter()
    .enumerate()
    {
        assert_eq!(row.status, FleetStatus::Aborted, "row {index}");
        assert_eq!(row.error.as_deref(), Some("aborted by the user"));
        let sid = row.session_id.as_deref().expect("session id");
        assert!(
            result.content.contains(&format!("lca --resume {sid}")),
            "the result names resumable worker {index} ({sid}):\n{}",
            result.content
        );
    }
    for pid in child_pids.iter().chain(grand_pids.iter()) {
        assert!(!alive(*pid), "process {pid} survived the parallel abort");
    }
    assert_eq!(
        result.extras.get("delegate-status").map(String::as_str),
        Some("aborted")
    );
}
