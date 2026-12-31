//! Gh #732 wire rows: an empty thinking block replays as signed `thinking`,
//! a redacted block keeps `redacted_thinking`, and `thinking: disabled` leaves
//! earlier blocks out. Also pins the adaptive/off request shapes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_protocol::{ChatMessage, CompletionRequest, ContentBlock, MessageRole, StreamEvent};
use lca_wire_anthropic::messages::{
    AnthropicStream, THINKING_SIGNATURE_KIND, Thinking, build_messages_body,
    build_messages_body_with,
};

fn request_with_reasoning(reasoning: &str, signature: Option<&str>) -> CompletionRequest {
    CompletionRequest {
        messages: vec![ChatMessage {
            role: MessageRole::Assistant,
            content: vec![
                ContentBlock::Reasoning {
                    reasoning: reasoning.to_string(),
                    signature: signature.map(str::to_string),
                },
                ContentBlock::Text {
                    text: "answer".to_string(),
                },
            ],
            tool_calls: Vec::new(),
            tool_call_id: None,
            usage: None,
            extras: Default::default(),
        }],
        tools: Vec::new(),
        model: "m".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    }
}

fn signature_event(events: &[StreamEvent]) -> String {
    events
        .iter()
        .find_map(|event| match event {
            StreamEvent::VendorEvent { kind, payload } if kind == THINKING_SIGNATURE_KIND => {
                payload
                    .get("signature")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            }
            _ => None,
        })
        .expect("the thinking block closed with a signature event")
}

// Verifies: gh #732 - a thinking block that closed with no text goes back as a
// signed `thinking` block with empty text and its exact signature.
#[test]
fn an_empty_thinking_block_goes_back_as_thinking() {
    let mut stream = AnthropicStream::new();
    let frames = [
        serde_json::json!({
            "type": "content_block_start", "index": 0,
            "content_block": {"type": "thinking", "thinking": ""},
        }),
        serde_json::json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "signature_delta", "signature": "sig-empty"},
        }),
        serde_json::json!({"type": "content_block_stop", "index": 0}),
    ];
    let events: Vec<StreamEvent> = frames.iter().flat_map(|frame| stream.feed(frame)).collect();
    let signature = signature_event(&events);
    assert_eq!(
        signature, "empty-thinking:sig-empty",
        "the stream marks a zero-text thinking block"
    );

    let body = build_messages_body(
        &request_with_reasoning("", Some(&signature)),
        "sys",
        "m",
        1024,
        false,
    );
    let block = &body["messages"][0]["content"][0];
    assert_eq!(block["type"], "thinking");
    assert_eq!(block["thinking"], "");
    assert_eq!(block["signature"], "sig-empty");
}

// Verifies: gh #732 - a redacted block (or an old stored empty block without
// the marker) still goes back as `redacted_thinking`.
#[test]
fn a_redacted_block_still_goes_back_as_redacted() {
    let mut stream = AnthropicStream::new();
    let frames = [
        serde_json::json!({
            "type": "content_block_start", "index": 0,
            "content_block": {"type": "redacted_thinking", "data": "opaque-bytes"},
        }),
        serde_json::json!({"type": "content_block_stop", "index": 0}),
    ];
    let events: Vec<StreamEvent> = frames.iter().flat_map(|frame| stream.feed(frame)).collect();
    let signature = signature_event(&events);
    assert_eq!(signature, "opaque-bytes", "redacted data is not prefixed");

    for sig in [signature.as_str(), "old-redacted-bytes"] {
        let body = build_messages_body(
            &request_with_reasoning("", Some(sig)),
            "sys",
            "m",
            1024,
            false,
        );
        let block = &body["messages"][0]["content"][0];
        assert_eq!(block["type"], "redacted_thinking");
        assert_eq!(block["data"], sig);
    }
}

// Verifies: gh #732 - `thinking: disabled` leaves earlier thinking blocks out
// of the request and sends no output_config.
#[test]
fn thinking_off_leaves_earlier_blocks_out() {
    let request = request_with_reasoning("because", Some("sig-bytes"));
    let body = build_messages_body_with(&request, "sys", "m", 4096, false, Thinking::Off);
    assert_eq!(body["thinking"]["type"], "disabled");
    assert!(body.get("output_config").is_none());
    assert_eq!(body["max_tokens"], 4096);
    let blocks = body["messages"][0]["content"]
        .as_array()
        .expect("content array");
    assert_eq!(blocks.len(), 1, "only the text block remains: {blocks:?}");
    assert_eq!(blocks[0]["type"], "text");
}

// Verifies: gh #732 - the adaptive body carries display, binding controls, and
// effort only when one is named.
#[test]
fn adaptive_thinking_sends_display_and_binding_controls() {
    let request = request_with_reasoning("because", Some("sig-bytes"));
    let body = build_messages_body_with(
        &request,
        "sys",
        "m",
        4096,
        false,
        Thinking::Adaptive {
            effort: Some("high"),
            show: true,
        },
    );
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["thinking"]["display"], "summarized");
    assert_eq!(
        body["thinking"]["block_binding"]["prefix_mismatch_behavior"],
        "drop_block"
    );
    assert_eq!(body["output_config"]["effort"], "high");
    assert!(body["thinking"].get("budget_tokens").is_none());
    assert_eq!(body["messages"][0]["content"][0]["type"], "thinking");

    let plain = build_messages_body_with(
        &request,
        "sys",
        "m",
        4096,
        false,
        Thinking::Adaptive {
            effort: None,
            show: false,
        },
    );
    assert_eq!(plain["thinking"]["display"], "omitted");
    assert!(plain.get("output_config").is_none());
    assert!(plain["thinking"].get("budget_tokens").is_none());
}

// Verifies: gh #402 - Anthropic's input_transformations report of withheld
// thinking blocks becomes one vendor event with the count.
#[test]
fn input_transformations_report_dropped_thinking() {
    let mut stream = lca_wire_anthropic::AnthropicStream::new();
    let events = stream.feed(&serde_json::json!({
        "type": "message_delta",
        "input_transformations": [
            {"type": "thinking_dropped", "reason": "prefix_mismatch"},
            {"type": "thinking_dropped", "reason": "org_mismatch"},
            {"type": "other"}
        ]
    }));
    assert!(
        events.iter().any(|event| matches!(
            event,
            lca_protocol::StreamEvent::VendorEvent { kind, payload }
                if kind == lca_protocol::REASONING_DROPPED_KIND
                    && payload["count"] == 2
        )),
        "the dropped count rides a vendor event: {events:?}"
    );
}
