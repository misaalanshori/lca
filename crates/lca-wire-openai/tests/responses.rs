//! The Responses engine's contract (gh #63, moved to the wire kit
//! gh #189): the request-body shape and the SSE event mapper — no
//! sockets, no network.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use lca_wire_openai::responses::{ResponsesStream, build_responses_body};

// Verifies: gh #63 - the Responses body pins pi's shape: `store`
// false, instructions, input items, tools, and the effort mapping.
#[test]
fn the_responses_body_pins_pi_shape() {
    use lca_protocol::{CompletionRequest, ContentBlock, MessageRole, ToolSpec};
    let request = CompletionRequest {
        messages: vec![
            lca_protocol::ChatMessage {
                role: MessageRole::User,
                content: vec![ContentBlock::Text {
                    text: "hi".to_string(),
                }],
                tool_calls: Vec::new(),
                tool_call_id: None,
                usage: None,
                extras: Default::default(),
            },
            lca_protocol::ChatMessage {
                role: MessageRole::Tool,
                content: vec![ContentBlock::Text {
                    text: "out".to_string(),
                }],
                tool_calls: Vec::new(),
                tool_call_id: Some("c1".to_string()),
                usage: None,
                extras: Default::default(),
            },
        ],
        tools: vec![ToolSpec {
            name: "read".to_string(),
            description: "read".to_string(),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: None,
            exposure: lca_protocol::ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: Default::default(),
        }],
        model: "m".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    let body = build_responses_body(&request, "sys", "m", Some("minimal"));
    assert_eq!(body["store"], false);
    assert_eq!(body["model"], "m");
    assert_eq!(body["instructions"], "sys");
    assert_eq!(body["input"][0]["content"][0]["type"], "input_text");
    assert_eq!(body["input"][1]["type"], "function_call_output");
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["reasoning"]["effort"], "low", "minimal maps to low");
}

// Verifies: gh #63 - the SSE mapper turns the Responses event shapes
// into typed events, closing calls on `.done` with whole arguments
// when no deltas came.
#[test]
fn the_sse_mapper_turns_responses_events_typed() {
    use lca_protocol::StreamEvent;
    let mut stream = ResponsesStream::new();
    let mut event = |payload: serde_json::Value| stream.feed(&payload);
    let added = serde_json::json!({
        "type": "response.output_item.added",
        "output_index": 0,
        "item": {"type": "function_call", "call_id": "c1", "name": "read"},
    });
    assert_eq!(
        event(added),
        vec![StreamEvent::ToolCallStart {
            call_id: "c1".to_string(),
            name: "read".to_string(),
        }]
    );
    let delta = serde_json::json!({
        "type": "response.function_call_arguments.delta",
        "output_index": 0,
        "delta": "{\"path\":",
    });
    assert!(matches!(
        event(delta)[..],
        [StreamEvent::ToolCallArgDelta { .. }]
    ));
    let done = serde_json::json!({
        "type": "response.function_call_arguments.done",
        "output_index": 0,
        "arguments": "{\"path\":\"a.txt\"}",
    });
    let events = event(done);
    assert!(
        events.iter().any(|event| matches!(
            event,
            StreamEvent::ToolCallArgDelta { delta, .. } if delta == "\"a.txt\"}"
        )),
        "the suffix past the fragments streams: {events:?}"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::ToolCallEnd { call_id } if call_id == "c1"
    )));
    let completed = serde_json::json!({
        "type": "response.completed",
        "response": {"usage": {"input_tokens": 10, "output_tokens": 3}},
    });
    assert!(matches!(event(completed)[..], [StreamEvent::Usage { .. }]));
}

// Verifies: gh #202 acceptance 2 - a Responses `response.failed` naming
// capacity surfaces as a retryable error.
#[test]
fn a_failed_response_naming_capacity_is_retryable() {
    use lca_protocol::StreamEvent;
    let mut stream = ResponsesStream::new();
    let events = stream.feed(&serde_json::json!({
        "type": "response.failed",
        "error": {"message": "Selected model is at capacity"},
    }));
    let (message, retryable) = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Error { message, retryable } => Some((message.clone(), *retryable)),
            _ => None,
        })
        .expect("gh #202: the failed response is surfaced");
    assert!(
        message.contains("at capacity"),
        "the vendor message survives: {message}"
    );
    assert!(retryable, "capacity clears itself on retry");
}

// Verifies: gh #641 - `response.failed` nests its envelope under
// `response.error`, so the old read produced "vendor error" for every rate limit
// or overflow. The message now survives, and the retry verdict follows the same
// table the HTTP path uses (`429`/`5xx` retry, `4xx`/auth not, terminal quota
// not).
#[test]
fn a_failed_response_reads_the_nested_error_and_its_class() {
    use lca_protocol::StreamEvent;
    let failed = |code: &str, message: &str| {
        let mut stream = ResponsesStream::new();
        let events = stream.feed(&serde_json::json!({
            "type": "response.failed",
            "response": {"error": {"code": code, "message": message}},
        }));
        events
            .iter()
            .find_map(|event| match event {
                StreamEvent::Error { message, retryable } => Some((message.clone(), *retryable)),
                _ => None,
            })
            .expect("the failed response is surfaced")
    };

    let (message, retryable) = failed(
        "rate_limit_exceeded",
        "Rate limit reached for requests per minute",
    );
    assert!(
        message.contains("Rate limit reached"),
        "the nested message survives: {message}"
    );
    assert!(retryable, "a rate limit clears itself on retry");

    assert!(
        failed("server_error", "The server had an error").1,
        "a server error is retried"
    );
    assert!(
        !failed(
            "context_length_exceeded",
            "Your input exceeds the context window"
        )
        .1,
        "a request-shape refusal is not retried"
    );
    assert!(
        !failed("insufficient_quota", "You exceeded your current quota").1,
        "a terminal quota answer is not retried, even as a rate limit"
    );
    assert!(
        !failed("invalid_api_key", "Incorrect API key provided").1,
        "an auth refusal is not retried"
    );
}

// Verifies: gh #641 - a top-level `error` frame carries its `code` too, so the
// same classification reaches the other Responses error shape.
#[test]
fn a_top_level_error_frame_uses_its_code() {
    use lca_protocol::StreamEvent;
    let mut stream = ResponsesStream::new();
    let events = stream.feed(&serde_json::json!({
        "type": "error",
        "code": "rate_limit_exceeded",
        "message": "Rate limit reached",
    }));
    let (message, retryable) = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Error { message, retryable } => Some((message.clone(), *retryable)),
            _ => None,
        })
        .expect("the error frame is surfaced");
    assert!(message.contains("Rate limit reached"), "{message}");
    assert!(retryable, "the code classifies the frame");
}

// Gh #624 §2: the Responses driver runs on the same shared parser, so a CRLF
// stream parses. The driver owns a socket, so this drives the parser the driver
// uses through the mapper the driver owns - the pairing that was broken when
// each kit carried its own split.
// Verifies: gh #624 §2 (a CRLF Responses stream parses)
#[test]
fn a_crlf_responses_stream_parses() {
    let mut parser = lca_wire_openai::sse::SseParser::new();
    let mut frames = Vec::new();
    parser.feed(
        b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\r\n\r\n",
        &mut |frame| frames.push(frame),
    );
    assert_eq!(frames.len(), 1, "the CRLF frame dispatched before EOF");
    let mut mapper = lca_wire_openai::ResponsesStream::new();
    let value: serde_json::Value = serde_json::from_str(&frames[0].data).expect("json");
    let events = mapper.feed(&value);
    assert!(
        events.iter().any(
            |event| matches!(event, lca_protocol::StreamEvent::TextDelta { delta } if delta == "hi")
        ),
        "the text delta survived the framing: {events:?}"
    );
}

// Gh #624 §3: the terminal `.done` event is the provider's last word on the
// arguments. When it disagrees with the fragments, the host is **told** to
// replace them - before this, the mapper updated its own copy silently and the
// accumulator ran the stale prefix.
// Verifies: gh #624 §3 (a rewritten `.done` reaches the host)
#[test]
fn a_non_prefix_done_replaces_the_arguments() {
    let mut mapper = lca_wire_openai::ResponsesStream::new();
    let mut events = Vec::new();
    for value in [
        serde_json::json!({"type":"response.output_item.added","output_index":0,
            "item":{"type":"function_call","call_id":"c1","name":"read"}}),
        serde_json::json!({"type":"response.function_call_arguments.delta","output_index":0,
            "delta":"{\"a\":1"}),
        serde_json::json!({"type":"response.function_call_arguments.done","output_index":0,
            "arguments":"{\"a\": 1, \"b\": 2}"}),
    ] {
        events.extend(mapper.feed(&value));
    }
    let replace = events.iter().find_map(|event| match event {
        lca_protocol::StreamEvent::ToolCallArgsReplace { call_id, arguments } => {
            Some((call_id.as_str(), arguments.as_str()))
        }
        _ => None,
    });
    assert_eq!(
        replace,
        Some(("c1", "{\"a\": 1, \"b\": 2}")),
        "the terminal payload is delivered whole: {events:?}"
    );

    // And the host ends up with it, not with the fragments.
    let mut acc = lca_provider::ToolCallAccumulator::default();
    for event in events {
        acc.handle(event);
    }
    let done = acc.finish();
    assert_eq!(done.calls.len(), 1);
    assert_eq!(
        done.calls[0].arguments, "{\"a\": 1, \"b\": 2}",
        "the call carries the terminal payload"
    );
}

// Gh #624 §3: a terminal event that merely extends the fragments stays a delta
// (no replacement, no duplicate payload).
// Verifies: gh #624 §3 (an extending `.done` appends its suffix once)
#[test]
fn a_prefix_done_appends_only_its_suffix() {
    let mut mapper = lca_wire_openai::ResponsesStream::new();
    let mut events = Vec::new();
    for value in [
        serde_json::json!({"type":"response.output_item.added","output_index":0,
            "item":{"type":"function_call","call_id":"c1","name":"read"}}),
        serde_json::json!({"type":"response.function_call_arguments.delta","output_index":0,
            "delta":"{\"a\":1"}),
        serde_json::json!({"type":"response.function_call_arguments.done","output_index":0,
            "arguments":"{\"a\":1}"}),
    ] {
        events.extend(mapper.feed(&value));
    }
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, lca_protocol::StreamEvent::ToolCallArgsReplace { .. })),
        "no replacement when the fragments are the payload's prefix: {events:?}"
    );
    let mut acc = lca_provider::ToolCallAccumulator::default();
    for event in events {
        acc.handle(event);
    }
    assert_eq!(acc.finish().calls[0].arguments, "{\"a\":1}");
}

// Gh #624 §3: `response.incomplete` is a cut, not a clean stop - the host's
// typed `Truncated` fact is what makes the turn end as `Length`.
// Verifies: gh #624 §3 (`response.incomplete` reports a truncation)
#[test]
fn an_incomplete_response_is_a_truncation() {
    let mut mapper = lca_wire_openai::ResponsesStream::new();
    let events = mapper.feed(&serde_json::json!({
        "type":"response.incomplete",
        "response":{"usage":{"input_tokens":5,"output_tokens":2},
                    "incomplete_details":{"reason":"max_output_tokens"}}
    }));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, lca_protocol::StreamEvent::Truncated)),
        "the cut reaches the host: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, lca_protocol::StreamEvent::Usage { .. })),
        "and so does the terminal event's usage: {events:?}"
    );
}

// Gh #624 §3: the terminal event's usage wins over an earlier estimate.
// Verifies: gh #624 §3 (the terminal usage is honoured)
#[test]
fn the_terminal_usage_wins() {
    let mut mapper = lca_wire_openai::ResponsesStream::new();
    let mut usage = lca_protocol::Usage::default();
    for value in [
        serde_json::json!({"type":"response.completed",
            "response":{"usage":{"input_tokens":11,"output_tokens":1}}}),
        serde_json::json!({"type":"response.done",
            "response":{"usage":{"input_tokens":40,"output_tokens":9}}}),
    ] {
        for event in mapper.feed(&value) {
            if let lca_protocol::StreamEvent::Usage { usage: reported } = event {
                usage.absorb(&reported);
            }
        }
    }
    assert_eq!(usage.input, 40, "the last word wins");
    assert_eq!(usage.output, 9);
}

// Verifies: gh #402 - OpenAI's terminal input_transformations report of removed
// reasoning items becomes a vendor event, skipping turn-boundary noise.
#[test]
fn input_transformations_report_removed_reasoning() {
    let mut stream = ResponsesStream::new();
    let events = stream.feed(&serde_json::json!({
        "type": "response.completed",
        "response": {
            "input_transformations": [
                {"type": "reasoning", "action": "removed", "reason": "prefix_mismatch"},
                {"type": "reasoning", "action": "removed", "reason": "turn_boundary"},
                {"type": "reasoning", "action": "removed", "reason": "other_org"}
            ]
        }
    }));
    assert!(
        events.iter().any(|event| matches!(
            event,
            lca_protocol::StreamEvent::VendorEvent { kind, payload }
                if kind == lca_protocol::REASONING_DROPPED_KIND
                    && payload["count"] == 2
        )),
        "two real removals count; turn_boundary is ignored: {events:?}"
    );
}
