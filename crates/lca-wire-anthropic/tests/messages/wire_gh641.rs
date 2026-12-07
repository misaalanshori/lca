//! Gh #641 wire rows: the cache-only usage mapping and the thinking-block
//! boundaries the host pairs by index. Kept beside the engine contract rows in
//! the parent file, split only for gate 11.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_protocol::StreamEvent;
use lca_wire_anthropic::messages::{AnthropicStream, build_messages_body};

use super::user_request;

// Verifies: gh #641 - a 100%-cache-hit prompt reports its cache buckets even
// though both fresh-token buckets are zero; only a genuinely empty usage is
// `None`. Keying on input/output alone dropped the cache read the turn paid for.
#[test]
fn a_fully_cached_message_start_still_reports_its_buckets() {
    let mut stream = AnthropicStream::new();
    let events = stream.feed(&serde_json::json!({
        "type": "message_start",
        "message": {"usage": {
            "input_tokens": 0,
            "output_tokens": 0,
            "cache_read_input_tokens": 5000,
            "cache_creation_input_tokens": 0,
        }},
    }));
    let usage = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Usage { usage } => Some(usage.clone()),
            _ => None,
        })
        .expect("a cache-only usage is still a usage");
    assert_eq!(usage.input, 0);
    assert_eq!(usage.output, 0);
    assert_eq!(usage.cache_read, 5000, "the cache read survived");

    // Every bucket zero really is no usage at all.
    let mut stream = AnthropicStream::new();
    let events = stream.feed(&serde_json::json!({
        "type": "message_start",
        "message": {"usage": {
            "input_tokens": 0,
            "output_tokens": 0,
            "cache_read_input_tokens": 0,
            "cache_creation_input_tokens": 0,
            "cache_creation": {"ephemeral_1h_input_tokens": 0},
        }},
    }));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamEvent::Usage { .. })),
        "no bucket, no usage: {events:?}"
    );
}

// Verifies: gh #641 - two thinking blocks carry two block indices and two
// signatures, so the host can pair each signature with its own text instead of
// keeping only the last one.
#[test]
fn two_thinking_blocks_keep_their_indices_and_signatures() {
    let frames = [
        serde_json::json!({
            "type": "content_block_start", "index": 0,
            "content_block": {"type": "thinking", "thinking": "first"},
        }),
        serde_json::json!({
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "signature_delta", "signature": "sig-one"},
        }),
        serde_json::json!({"type": "content_block_stop", "index": 0}),
        serde_json::json!({
            "type": "content_block_start", "index": 1,
            "content_block": {"type": "thinking", "thinking": "second"},
        }),
        serde_json::json!({
            "type": "content_block_delta", "index": 1,
            "delta": {"type": "signature_delta", "signature": "sig-two"},
        }),
        serde_json::json!({"type": "content_block_stop", "index": 1}),
    ];
    let mut stream = AnthropicStream::new();
    let events: Vec<StreamEvent> = frames.iter().flat_map(|frame| stream.feed(frame)).collect();

    let starts: Vec<u64> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::VendorEvent { kind, payload }
                if kind == lca_protocol::THINKING_START_KIND =>
            {
                payload.get("index").and_then(serde_json::Value::as_u64)
            }
            _ => None,
        })
        .collect();
    assert_eq!(starts, vec![0, 1], "one start per block: {events:?}");

    let signatures: Vec<(u64, String)> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::VendorEvent { kind, payload }
                if kind == lca_protocol::THINKING_SIGNATURE_KIND =>
            {
                Some((
                    payload.get("index").and_then(serde_json::Value::as_u64)?,
                    payload.get("signature")?.as_str()?.to_string(),
                ))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        signatures,
        vec![(0, "sig-one".to_string()), (1, "sig-two".to_string())],
        "each signature names its own block: {events:?}"
    );
}

// Verifies: gh #641 - a thinking budget below Anthropic's 1024 floor is raised
// to the floor (and the ceiling to the smallest legal thinking request), never
// sent as 0..1023, which the API rejects.
#[test]
fn a_thinking_budget_below_the_floor_is_raised_not_dropped() {
    let mut request = user_request();
    request
        .extras
        .insert("thinking-budget-tokens".to_string(), "8192".to_string());
    let body = build_messages_body(&request, "", "m", 1024, false);
    assert_eq!(
        body["max_tokens"], 2048,
        "the ceiling grows to the legal floor"
    );
    assert_eq!(body["thinking"]["budget_tokens"], 1024);

    // A caller budget below the vendor floor is raised to it too.
    request
        .extras
        .insert("thinking-budget-tokens".to_string(), "512".to_string());
    let body = build_messages_body(&request, "", "m", 4096, false);
    assert_eq!(body["thinking"]["budget_tokens"], 1024);

    // And the existing room rule still clamps a large budget under a small
    // ceiling.
    request
        .extras
        .insert("thinking-budget-tokens".to_string(), "8192".to_string());
    let body = build_messages_body(&request, "", "m", 2048, false);
    assert_eq!(body["thinking"]["budget_tokens"], 1024);
    assert_eq!(body["max_tokens"], 2048);
}
