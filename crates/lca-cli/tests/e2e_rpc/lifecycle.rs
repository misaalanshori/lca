//! The RPC lifecycle rows (gh #643): an acknowledged follow-up executes,
//! `Draining` refuses new work, `images` is refused in every state, and a
//! finished run never leaves a queue with nothing to run it.

use super::*;

// ---------------------------------------------------------------------------
// gh #643: the lifecycle is a state, and an acknowledged follow-up is never
// dropped.
//
// The old loop encoded `(run, turn_state, follow_ups, steer,
// shutdown_after_run, stdin_open)`, so `Idle` accepted a follow-up into a
// queue no run would drain: the client was told "queued", and a later
// `shutdown`/EOF dropped it. The rows below pin the state table from the
// outside: an idle accept executes, `Draining` refuses work, `images` is
// refused everywhere, and a run end never leaves a message queued with
// nothing to run it.
// ---------------------------------------------------------------------------

/// The sandbox's one session log (the rows below start one session).
fn the_session_log(box_: &common::Sandbox) -> std::path::PathBuf {
    let mut stack = vec![box_.state_dir().join("sessions")];
    let mut logs = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("sessions dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|name| name.to_str()) == Some("log.jsonl") {
                logs.push(path);
            }
        }
    }
    assert_eq!(logs.len(), 1, "exactly one session log: {logs:?}");
    logs.remove(0)
}

/// The response for `id`, with the row's own failure message when absent.
fn response<'a>(records: &'a [serde_json::Value], id: &str) -> &'a serde_json::Value {
    records
        .iter()
        .find(|line| line["type"] == "response" && line["id"] == id)
        .unwrap_or_else(|| panic!("a response for {id}: {records:?}"))
}

// Verifies: gh #643 (the headline) - an `Idle` `follow_up` is acknowledged and
// executes before exit. Before the state machine it answered "queued" into a
// queue that `shutdown` then dropped.
#[test]
fn an_acknowledged_follow_up_executes_before_exit() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("the follow-up ran"))]));
    let box_ = sandbox("rpc-643-idle-follow-up");
    let script = [
        cmd("f1", "follow_up", r#""message":"do the work""#),
        cmd("d1", "shutdown", ""),
    ]
    .concat();
    let output = box_.run_with_stdin(
        Some(&mock),
        &["--yolo", "--model", "zen-free", "--mode", "rpc"],
        &script,
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let records = json_lines(&output);
    assert_eq!(
        response(&records, "f1")["success"],
        true,
        "the follow-up was accepted: {records:?}"
    );
    assert_eq!(
        response(&records, "f1")["data"]["disposition"],
        "started",
        "with no run in flight the accept starts one: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|line| line["type"] == "text" && line["content"] == "the follow-up ran"),
        "and the work actually ran before exit: {records:?}"
    );
    assert_eq!(
        records
            .iter()
            .filter(|line| line["type"] == "turn-end")
            .count(),
        1,
        "one turn, not zero: {records:?}"
    );
    assert!(mock.request_count() >= 1, "the provider was asked");
    let _ = std::fs::remove_dir_all(&box_.root);
}

// Verifies: gh #643 - after `shutdown`, `prompt` and `steer` are refused with
// `success: false` and a reason naming the state. Before the state machine
// `Streaming` had no `Draining` arm, so both were accepted.
#[test]
fn a_prompt_after_shutdown_is_refused() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::SseAfter(
        800,
        sse_text("first done"),
    )]));
    let box_ = sandbox("rpc-643-refuse-prompt");
    let script = [
        cmd("p1", "prompt", r#""message":"one""#),
        cmd("d1", "shutdown", ""),
        cmd("p2", "prompt", r#""message":"two""#),
        cmd("s1", "steer", r#""message":"a note""#),
    ]
    .concat();
    let output = box_.run_with_stdin(
        Some(&mock),
        &["--yolo", "--model", "zen-free", "--mode", "rpc"],
        &script,
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let records = json_lines(&output);
    for id in ["p2", "s1"] {
        let refused = response(&records, id);
        assert_eq!(refused["success"], false, "{id} is refused: {records:?}");
        let reason = refused["error"].as_str().unwrap_or_default();
        assert!(
            reason.contains("shutting down"),
            "{id}'s reason names the state: {reason}"
        );
    }
    assert!(
        records
            .iter()
            .any(|line| line["type"] == "text" && line["content"] == "first done"),
        "the in-flight turn still finished: {records:?}"
    );
    assert!(
        mock.request_count() == 1,
        "the refused prompt never reached the provider (got {})",
        mock.request_count()
    );
    let _ = std::fs::remove_dir_all(&box_.root);
}

// Verifies: gh #643 - `follow_up` is refused after `shutdown`, the same as
// `prompt`: the queue it would join is the one being drained, and accepting it
// would either extend the drain forever or drop it.
#[test]
fn a_follow_up_after_shutdown_is_refused() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::SseAfter(
        800,
        sse_text("first done"),
    )]));
    let box_ = sandbox("rpc-643-refuse-follow-up");
    let script = [
        cmd("p1", "prompt", r#""message":"one""#),
        cmd("d1", "shutdown", ""),
        cmd("f1", "follow_up", r#""message":"too late""#),
    ]
    .concat();
    let output = box_.run_with_stdin(
        Some(&mock),
        &["--yolo", "--model", "zen-free", "--mode", "rpc"],
        &script,
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let records = json_lines(&output);
    let refused = response(&records, "f1");
    assert_eq!(refused["success"], false, "{records:?}");
    assert!(
        refused["error"]
            .as_str()
            .unwrap_or_default()
            .contains("shutting down"),
        "the reason names the state: {refused}"
    );
    assert_eq!(
        records
            .iter()
            .filter(|line| line["type"] == "turn-end")
            .count(),
        1,
        "the refused follow-up ran no turn: {records:?}"
    );
    let _ = std::fs::remove_dir_all(&box_.root);
}

// Verifies: gh #643 - `images` is refused in `Idle` **and** `Streaming`. The v1
// check used to live only in the Idle `prompt` branch, so a streaming prompt
// carrying images was accepted.
#[test]
fn an_image_is_refused_in_idle_and_streaming() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::SseAfter(
        800,
        sse_text("first done"),
    )]));
    let box_ = sandbox("rpc-643-images");
    let script = [
        // Idle: no run in flight, so this is the branch that always refused.
        cmd(
            "i1",
            "prompt",
            r#""message":"see this","images":["not-a-real-image"]"#,
        ),
        cmd("p1", "prompt", r#""message":"one""#),
        // Streaming: the run above is in flight when this arrives.
        cmd(
            "i2",
            "prompt",
            r#""message":"see this too","images":["not-a-real-image"]"#,
        ),
    ]
    .concat();
    let output = box_.run_with_stdin(
        Some(&mock),
        &["--yolo", "--model", "zen-free", "--mode", "rpc"],
        &script,
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let records = json_lines(&output);
    for id in ["i1", "i2"] {
        let refused = response(&records, id);
        assert_eq!(refused["success"], false, "{id} is refused: {records:?}");
        assert!(
            refused["error"]
                .as_str()
                .unwrap_or_default()
                .contains("images are not supported"),
            "{id}'s reason is the v1 refusal: {refused}"
        );
    }
    assert!(
        records
            .iter()
            .any(|line| line["type"] == "text" && line["content"] == "first done"),
        "the ordinary prompt still ran: {records:?}"
    );
    let _ = std::fs::remove_dir_all(&box_.root);
}

// Verifies: gh #643 - a follow-up drained at a run end is visible to a JSON
// client as `queue-flushed`, so the accept and the drain agree (gh #426's rule
// for the steer half). Before this row RPC emitted the accept and then the
// follow-up's turn with no drain line between them.
#[test]
fn a_drained_follow_up_is_announced() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::SseAfter(800, sse_text("first done")),
        Reply::Sse(sse_text("followed up")),
    ]));
    let box_ = sandbox("rpc-643-follow-up-flush");
    let output = drive_interleaved(
        &box_,
        &mock,
        &[
            (ZERO, cmd("p1", "prompt", r#""message":"one""#)),
            (MID_TURN, cmd("f1", "follow_up", r#""message":"later""#)),
        ],
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let records = json_lines(&output);
    let flushed: Vec<&serde_json::Value> = records
        .iter()
        .filter(|line| line["type"] == "queue-flushed")
        .collect();
    assert!(
        flushed
            .iter()
            .any(|line| { line["mode"] == "follow-up" && line["text"] == "later" }),
        "the follow-up's drain is on the stream: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|line| line["type"] == "text" && line["content"] == "followed up"),
        "and the drained message ran: {records:?}"
    );
    let _ = std::fs::remove_dir_all(&box_.root);
}

// Verifies: gh #643 - a run that ends with a stale steer leaves it out of the
// next prompt. The steer was accepted for a turn that was cancelled before a
// model-call boundary; injecting it into the next turn would run a message
// against a turn the client never sent it to. The absent `queue-flushed` is
// the other half: accepted, never injected.
#[test]
fn the_queue_is_never_orphaned_by_a_finished_run() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // A long tool call: the cancel lands inside it, so the turn ends
        // before any model-call boundary can drain the steer.
        Reply::Sse(sse_tool_call("shell", r#"{"command":"sleep 20"}"#)),
        Reply::Sse(sse_text("second done")),
    ]));
    let box_ = sandbox("rpc-643-no-orphan");
    let output = drive_interleaved(
        &box_,
        &mock,
        &[
            (ZERO, cmd("p1", "prompt", r#""message":"long sleep""#)),
            (MID_TURN, cmd("s1", "steer", r#""message":"stale nudge""#)),
            (MID_TURN, cmd("c1", "cancel", "")),
            // Past the cancelled turn: this prompt is the one a leftover steer
            // would hijack at its first model-call boundary.
            (
                std::time::Duration::from_millis(1500),
                cmd("p2", "prompt", r#""message":"two""#),
            ),
        ],
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let records = json_lines(&output);
    assert_eq!(
        response(&records, "s1")["data"]["disposition"],
        "queued",
        "the steer really was accepted: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|line| line["type"] == "turn-end" && line["stop_reason"] == "cancelled"),
        "the first turn was cancelled: {records:?}"
    );
    assert!(
        !records
            .iter()
            .any(|line| line["type"] == "queue-flushed" && line["text"] == "stale nudge"),
        "a steer no boundary drained never claims a drain: {records:?}"
    );
    let prompts = served_prompts(&mock);
    assert!(
        prompts.iter().any(|p| p.contains("two")),
        "the second prompt reached the provider: {prompts:?}"
    );
    assert!(
        !prompts.iter().any(|p| p.contains("stale nudge")),
        "and the stale steer was not injected into any later turn: {prompts:?}"
    );
    let _ = std::fs::remove_dir_all(&box_.root);
}

// Verifies: gh #643 - the sink's `truncated_session` comes from the session the
// RPC server resumed, not a hardcoded `false`. A log cut by a bad line reports
// it on the next `turn-end`, the same envelope `-p --json` uses.
#[test]
fn an_rpc_session_resumed_from_a_truncated_log_says_so() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text("first done")),
        Reply::Sse(sse_text("second done")),
    ]));
    let box_ = sandbox("rpc-643-truncated");
    let first = box_.run_with_stdin(
        Some(&mock),
        &["--yolo", "--model", "zen-free", "--mode", "rpc"],
        &[
            cmd("p1", "prompt", r#""message":"one""#),
            cmd("d1", "shutdown", ""),
        ]
        .concat(),
    );
    assert_eq!(first.status.code(), Some(0), "stderr: {}", stderr(&first));

    // A line the writer cannot have produced: the reader stops there and
    // reports the log truncated (the same fixture the fork rows use).
    {
        use std::io::Write as _;
        let log = the_session_log(&box_);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(log)
            .expect("open session log");
        file.write_all(b"this is not a record\n").expect("corrupt");
    }

    let second = box_.run_with_stdin(
        Some(&mock),
        &["--yolo", "--model", "zen-free", "-c", "--mode", "rpc"],
        &[
            cmd("p2", "prompt", r#""message":"two""#),
            cmd("d1", "shutdown", ""),
        ]
        .concat(),
    );
    assert_eq!(second.status.code(), Some(0), "stderr: {}", stderr(&second));
    let records = json_lines(&second);
    let turn_end = records
        .iter()
        .find(|line| line["type"] == "turn-end")
        .unwrap_or_else(|| panic!("a turn-end: {records:?}"));
    assert_eq!(
        turn_end["truncated_session"], true,
        "the resumed session reports the cut: {records:?}"
    );
    let _ = std::fs::remove_dir_all(&box_.root);
}
