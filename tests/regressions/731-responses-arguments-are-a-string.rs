//! Gh #731: the Responses wire defines `function_call.arguments` as a JSON
//! string, but LCA replayed past tool calls with an object (and replaced
//! non-JSON arguments with `{}`). The model's own text now goes back unchanged
//! as a string.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_protocol::{ChatMessage, CompletionRequest, MessageRole, ToolCall};

fn body_for(arguments: &str) -> serde_json::Value {
    let request = CompletionRequest {
        messages: vec![ChatMessage {
            role: MessageRole::Assistant,
            content: vec![],
            tool_calls: vec![ToolCall {
                call_id: "call-1".to_string(),
                name: "read".to_string(),
                arguments: arguments.to_string(),
                parent_call_id: None,
            }],
            tool_call_id: None,
            usage: None,
            extras: Default::default(),
        }],
        tools: vec![],
        model: "m".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    lca_wire_openai::build_responses_body(&request, "sys", "m", None)
}

// Verifies: gh #731 - a past tool call's JSON text is sent as a string with
// the exact characters and order the model wrote.
#[test]
fn a_replayed_tool_call_sends_its_arguments_as_a_json_string() {
    let raw = r#"{"b": 1, "a": 2}"#;
    let body = body_for(raw);
    let arguments = &body["input"][0]["arguments"];
    assert!(
        arguments.is_string(),
        "arguments is a JSON string, not an object: {arguments:?}"
    );
    assert_eq!(arguments, raw);
}

// Brief-named row for gh #731: same contract under the manager brief's
// spelling.
#[test]
fn the_responses_wire_sends_past_tool_call_arguments_as_a_json_string() {
    a_replayed_tool_call_sends_its_arguments_as_a_json_string();
}

// Verifies: gh #731 - empty or blank arguments are sent as `"{}"`.
#[test]
fn empty_arguments_are_sent_as_an_empty_object_in_a_string() {
    for raw in ["", "  "] {
        let body = body_for(raw);
        assert_eq!(
            body["input"][0]["arguments"], "{}",
            "empty arguments {raw:?} become the empty object string"
        );
    }
}

// Verifies: gh #731 - arguments that are not valid JSON are sent unchanged
// rather than silently replaced by `{}`.
#[test]
fn arguments_that_are_not_json_are_sent_unchanged() {
    let raw = r#"{"path": "a.txt"#;
    let body = body_for(raw);
    assert_eq!(body["input"][0]["arguments"], raw);
}
