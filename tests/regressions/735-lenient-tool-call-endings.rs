//! Gh #735: complete tool calls were refused when a server ended with `stop`,
//! repeated the call id and name on every fragment, reused an index, or sent
//! arguments as an object.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_provider::{Accumulated, ToolCallAccumulator};
use lca_wire_openai::parse_sse;

fn tool_chunk(call: serde_json::Value) -> String {
    let value = serde_json::json!({"choices":[{"delta":{"tool_calls":[call]}}]});
    format!("data: {value}\n\n")
}

fn finish_chunk(reason: &str) -> String {
    let value = serde_json::json!({"choices":[{"delta":{},"finish_reason":reason}]});
    format!("data: {value}\n\n")
}

fn call(index: Option<u64>, id: Option<&str>, name: Option<&str>, arguments: &str) -> String {
    let mut value = serde_json::json!({
        "function": {"arguments": arguments}
    });
    if let Some(index) = index {
        value["index"] = serde_json::json!(index);
    }
    if let Some(id) = id {
        value["id"] = serde_json::json!(id);
    }
    if let Some(name) = name {
        value["function"]["name"] = serde_json::json!(name);
    }
    tool_chunk(value)
}

fn run(body: &str) -> Accumulated {
    let mut accumulator = ToolCallAccumulator::default();
    parse_sse(body.as_bytes(), &mut |event| accumulator.handle(event));
    accumulator.finish()
}

// Verifies: gh #735 - a complete call that ends with `stop` runs, with and
// without `[DONE]`.
#[test]
fn a_stop_finish_closes_a_complete_tool_call() {
    for suffix in ["data: [DONE]\n\n", ""] {
        let body = format!(
            "{}{}{}{}",
            call(Some(0), Some("call-1"), Some("read"), ""),
            call(Some(0), None, None, r#"{"path":"a"}"#),
            finish_chunk("stop"),
            suffix
        );
        let done = run(&body);
        assert_eq!(done.calls.len(), 1, "{done:?}");
        assert_eq!(done.calls[0].call_id, "call-1");
        assert_eq!(done.calls[0].name, "read");
        assert_eq!(done.calls[0].arguments, r#"{"path":"a"}"#);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert!(done.incomplete.is_empty(), "{:?}", done.incomplete);
    }
}

// Verifies: gh #735 - a call with no argument fragments closes as `{}`.
#[test]
fn a_stop_finish_closes_a_call_without_arguments() {
    let body = format!(
        "{}{}data: [DONE]\n\n",
        call(Some(0), Some("call-1"), Some("read"), ""),
        finish_chunk("stop")
    );
    let done = run(&body);
    assert_eq!(done.calls.len(), 1, "{done:?}");
    assert_eq!(done.calls[0].arguments, "{}");
    assert!(done.errors.is_empty(), "{:?}", done.errors);
}

// Verifies: gh #735 - a cut call stays open, so the host reports it.
#[test]
fn a_stop_finish_leaves_a_cut_call_open() {
    let body = format!(
        "{}{}{}{}data: [DONE]\n\n",
        call(Some(0), Some("a"), Some("read"), r#"{"path":"a"}"#),
        call(Some(1), Some("b"), Some("read"), r#"{"pa"#),
        finish_chunk("stop"),
        ""
    );
    let done = run(&body);
    assert_eq!(done.incomplete, vec!["b".to_string()], "{done:?}");
    assert!(
        done.errors.iter().any(|err| matches!(
            err,
            lca_provider::ProtocolError::StreamEndedWithOpenCall { call_id } if call_id == "b"
        )),
        "{:?}",
        done.errors
    );
}

// Verifies: gh #735 - `stop` between fragments neither closes the call nor
// loses a fragment.
#[test]
fn a_stop_between_two_fragments_does_not_end_the_call() {
    let body = format!(
        "{}{}{}{}{}{}{}{}data: [DONE]\n\n",
        call(Some(0), Some("call-1"), Some("read"), r#"{"pa"#),
        finish_chunk("stop"),
        call(Some(0), None, None, r#"th":"#),
        finish_chunk("stop"),
        call(Some(0), None, None, r#""a"}"#),
        finish_chunk("stop"),
        "",
        ""
    );
    let done = run(&body);
    assert_eq!(done.calls.len(), 1, "{done:?}");
    assert_eq!(done.calls[0].arguments, r#"{"path":"a"}"#);
    assert!(done.errors.is_empty(), "{:?}", done.errors);
    assert!(done.incomplete.is_empty(), "{:?}", done.incomplete);
}

// Verifies: gh #735 - a stream that only ends, with no `stop`, closes nothing.
#[test]
fn a_stream_that_only_ends_still_closes_nothing() {
    let body = format!(
        "{}data: [DONE]\n\n",
        call(Some(0), Some("call-1"), Some("read"), "{}")
    );
    let done = run(&body);
    assert!(done.calls.is_empty(), "{done:?}");
    assert_eq!(done.incomplete, vec!["call-1".to_string()]);
}

// Verifies: gh #735 - a repeated id and name on every fragment is one call,
// not a second start.
#[test]
fn a_repeated_id_and_name_is_a_delta() {
    let body = format!(
        "{}{}{}{}data: [DONE]\n\n",
        call(Some(0), Some("call-1"), Some("read"), r#"{"pa"#),
        call(Some(0), Some("call-1"), Some("read"), r#"th":"#),
        call(Some(0), Some("call-1"), Some("read"), r#""a"}"#),
        finish_chunk("stop")
    );
    let done = run(&body);
    assert_eq!(done.calls.len(), 1, "{done:?}");
    assert_eq!(done.calls[0].arguments, r#"{"path":"a"}"#);
    assert!(done.errors.is_empty(), "{:?}", done.errors);
}

// Verifies: gh #735 - a server that resends everything so far yields each part
// once.
#[test]
fn a_server_that_resends_everything_yields_each_part_once() {
    let body = format!(
        "{}{}{}{}{}data: [DONE]\n\n",
        call(Some(0), Some("call-1"), Some("read"), r#"{"pa"#),
        call(Some(0), Some("call-1"), Some("read"), r#"{"path":"#),
        call(Some(0), Some("call-1"), Some("read"), r#"{"path":"a"}"#),
        call(Some(0), Some("call-1"), Some("read"), r#"{"path":"a"}"#),
        finish_chunk("stop")
    );
    let done = run(&body);
    assert_eq!(done.calls.len(), 1, "{done:?}");
    assert_eq!(done.calls[0].arguments, r#"{"path":"a"}"#);
    assert!(done.errors.is_empty(), "{:?}", done.errors);
}

// Verifies: gh #735 - two calls at one index both end and both run.
#[test]
fn two_calls_at_one_index_both_end() {
    let body = format!(
        "{}{}{}data: [DONE]\n\n",
        call(Some(0), Some("a"), Some("read"), r#"{"path":"a"}"#),
        call(Some(0), Some("b"), Some("write"), r#"{"path":"b"}"#),
        finish_chunk("tool_calls")
    );
    let done = run(&body);
    assert_eq!(done.calls.len(), 2, "{done:?}");
    let names: Vec<&str> = done.calls.iter().map(|call| call.name.as_str()).collect();
    assert_eq!(names, vec!["read", "write"]);
    assert!(done.errors.is_empty(), "{:?}", done.errors);
}

// Verifies: gh #735 - arguments sent as a JSON object keep their JSON text.
#[test]
fn arguments_sent_as_an_object_are_kept() {
    let body = format!(
        "{}{}data: [DONE]\n\n",
        tool_chunk(serde_json::json!({
            "index": 0,
            "id": "call-1",
            "function": {"name": "read", "arguments": {"path": "a"}}
        })),
        finish_chunk("tool_calls")
    );
    let done = run(&body);
    assert_eq!(done.calls.len(), 1, "{done:?}");
    assert_eq!(done.calls[0].arguments, r#"{"path":"a"}"#);
    assert!(done.errors.is_empty(), "{:?}", done.errors);
}
