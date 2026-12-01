//! The framing contract on its own channel (gh #621): `--mode json` is what a
//! host actually pairs, so the rows here drive the binary and read stdout.
//!
//! `docs/headless.md` "Framing guarantees" is the claim. A failing turn used to
//! emit `turn-start` with no `turn-end`, which is the shape that hangs a client
//! that waits for the end; the row below is that client, one turn later.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::{Reply, json_lines, rt, sandbox, start_mock, stderr};

fn kinds(lines: &[serde_json::Value]) -> Vec<String> {
    lines
        .iter()
        .map(|line| line["type"].as_str().expect("type field").to_string())
        .collect()
}

// Verifies: gh #621 §1 - **a turn that fails still emits its pair**, in order,
// on the channel a host reads. The mock answers with a non-retryable provider
// error, so the turn ends before any delta - the exit that used to leave
// `turn-start` open forever.
#[test]
fn a_failed_turn_still_closes_its_pairs_in_json_mode() {
    let runtime = rt();
    // 400 is not retryable: the turn fails now rather than after a backoff.
    let mock = runtime.block_on(start_mock(vec![Reply::Status(400)]));
    let box_ = sandbox("framing-json-failed");
    let output = box_.run(Some(&mock), &["-p", "hi", "--mode", "json"]);

    assert_eq!(
        output.status.code(),
        Some(3),
        "a provider error exits 3; stderr: {}",
        stderr(&output)
    );
    let lines = json_lines(&output);
    let kinds = kinds(&lines);
    assert_eq!(
        kinds,
        vec![
            "session-start",
            "turn-start",
            "message-start", // user
            "message-end",   // user
            "message-start", // assistant
            "error",
            "message-end", // assistant
            "turn-end",
        ],
        "the whole turn, in order: {kinds:?}"
    );
    let turn_end = lines.last().expect("a last line");
    assert_eq!(turn_end["status"], "error");
    assert_eq!(turn_end["stop_reason"], "error");
    assert_eq!(lines[2]["role"], "user");
    assert_eq!(lines[4]["role"], "assistant");
    assert_eq!(
        lines[6]["role"], "assistant",
        "the assistant end pairs its start"
    );
}

// Verifies: gh #621 §2 - **a stream that fails after its first delta is not
// retried, and the transcript shows one answer.** The mock sends a text delta
// and then drops the connection mid-body; the consumer must see one
// `message-start`, one `text-delta` run, one `message-end`, and a `turn-end`
// with the error - never two `message-start`s with both attempts' text.
#[test]
fn a_stream_that_dies_mid_answer_is_not_retried_in_json_mode() {
    let runtime = rt();
    // A delta, then a mid-stream error object - the shape a gateway sends when
    // it fails after the answer started (gh #202's in-stream error).
    let half = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"half an \"}}]}\n\n",
        "data: {\"error\":{\"message\":\"upstream overloaded\"}}\n\n",
    )
    .to_string();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(half)]));
    let box_ = sandbox("framing-json-committed");
    let output = box_.run(Some(&mock), &["-p", "hi", "--mode", "json"]);

    let lines = json_lines(&output);
    let kinds = kinds(&lines);
    assert_eq!(
        kinds.iter().filter(|kind| *kind == "message-start").count(),
        2,
        "one user and one assistant message, not one per attempt: {kinds:?}"
    );
    let assistant_starts = lines
        .iter()
        .filter(|line| line["type"] == "message-start" && line["role"] == "assistant")
        .count();
    assert_eq!(assistant_starts, 1, "exactly one assistant message");
    let assistant_ends = lines
        .iter()
        .filter(|line| line["type"] == "message-end" && line["role"] == "assistant")
        .count();
    assert_eq!(assistant_ends, 1, "and it closes");
    let deltas: Vec<String> = lines
        .iter()
        .filter(|line| line["type"] == "text-delta")
        .map(|line| line["delta"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(
        deltas.concat(),
        "half an ",
        "the partial text, once: {deltas:?}"
    );
    assert_eq!(
        lines.last().map(|line| line["type"].clone()),
        Some(serde_json::Value::String("turn-end".to_string())),
        "and the turn ended"
    );
    assert_eq!(lines.last().unwrap()["status"], "error");
    assert!(
        mock.request_count() <= 1,
        "the committed attempt was not retried (requests: {})",
        mock.request_count()
    );
}
