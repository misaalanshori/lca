//! Offline tests for the OpenAI streaming parser: no network, canned bytes
//! only (testing plan section 4).

use lca_protocol::StreamEvent;
use lca_wire_openai::{SseDecoder, classify_status, parse_sse};

fn events_of(body: &str) -> Vec<StreamEvent> {
    let mut sink = Vec::new();
    parse_sse(body.as_bytes(), &mut |event| sink.push(event));
    sink
}

#[test]
fn extracts_text_deltas() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\", world\"}}]}\n\n",
        "data: [DONE]\n\n",
    );
    let text: String = events_of(body)
        .iter()
        .filter_map(|e| match e {
            StreamEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hello, world");
}

#[test]
fn opens_closes_tool_calls_and_carries_argument_fragments() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-7\",\"function\":{\"name\":\"read\",\"arguments\":\"\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"a\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let events = events_of(body);
    let start = events.iter().find_map(|e| match e {
        StreamEvent::ToolCallStart { call_id, name } => Some((call_id.as_str(), name.as_str())),
        _ => None,
    });
    assert_eq!(start, Some(("call-7", "read")), "start precedes any delta");
    let order: Vec<&str> = events
        .iter()
        .map(|e| match e {
            StreamEvent::ToolCallStart { .. } => "start",
            StreamEvent::ToolCallArgDelta { .. } => "delta",
            StreamEvent::ToolCallEnd { .. } => "end",
            _ => "other",
        })
        .collect();
    assert_eq!(order, vec!["start", "delta", "end"], "FR-PROV-7 ordering");
}

#[test]
fn maps_usage_with_cache_fields_from_cached_tokens() {
    let body = concat!(
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1240,\"completion_tokens\":12,\"prompt_tokens_details\":{\"cached_tokens\":1200}}}\n\n",
        "data: [DONE]\n\n",
    );
    let usage = events_of(body)
        .iter()
        .find_map(|e| match e {
            StreamEvent::Usage { usage } => Some(usage.clone()),
            _ => None,
        })
        .expect("usage event");
    assert_eq!(usage.cache_read, 1200);
    assert_eq!(
        usage.input,
        1240 - 1200,
        "billed input excludes cache reads"
    );
    assert_eq!(usage.output, 12);
    assert_eq!(usage.prompt_tokens(), 1240, "prompt total stays stable");
}

#[test]
fn maps_openrouter_cost_field_when_present() {
    let body = concat!(
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":50,\"total_tokens\":150,\"cost\":0.003425}}\n\n",
        "data: [DONE]\n\n",
    );
    let usage = events_of(body)
        .iter()
        .find_map(|e| match e {
            StreamEvent::Usage { usage } => Some(usage.clone()),
            _ => None,
        })
        .expect("usage event");
    assert_eq!(usage.input, 100);
    assert_eq!(usage.output, 50);
    assert!((usage.cost - 0.003425).abs() < 1e-9);
}

#[test]
fn ignores_heartbeats_malformed_lines_and_vendor_noise() {
    let body = concat!(
        ": keep-alive\n\n",
        "data: {not json}\n\n",
        "data: {\"choices\":[{\"delta\":{\"legacy\":\"x\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"kept\"}}]}\n\n",
        "data: [DONE]\n\n",
    );
    let text: String = events_of(body)
        .iter()
        .filter_map(|e| match e {
            StreamEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "kept", "bad lines drop, good lines survive");
}

#[test]
fn server_errors_are_retryable_but_client_errors_are_not() {
    assert!(classify_status(500));
    assert!(classify_status(502));
    assert!(classify_status(429));
    assert!(!classify_status(401));
    assert!(!classify_status(400));
    assert!(!classify_status(404));
}

/// A `length` finish with no budget of ours on the request: chat turns
/// send no `max_tokens`, so there is no number of ours to name and the
/// stream stays as quiet as it was before gh #169.
fn length_body() -> &'static str {
    concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n",
    )
}

// Verifies gh #169 acceptance 3: a budgeted request (the completion
// capability's summarization) that ends on `finish_reason: length` was
// cut mid-generation - the failure says so, names the budget that cut
// it, and is not retryable (the same request would cap again).
#[test]
fn a_capped_generation_names_the_budget_that_cut_it() {
    let mut events = Vec::new();
    let mut decoder = SseDecoder::default().with_max_tokens(Some(4096));
    decoder.feed(length_body().as_bytes(), &mut |event| events.push(event));
    decoder.finish(&mut |event| events.push(event));
    let (message, retryable) = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Error { message, retryable } => Some((message.clone(), *retryable)),
            _ => None,
        })
        .expect("gh #169: the cap is surfaced, not swallowed");
    assert!(
        message.contains("token cap") && message.contains("4096"),
        "the cap with its number: {message}"
    );
    assert!(!retryable, "a cap does not clear itself on retry");
}

// Verifies the scope half of gh #169: without a budget on the request
// (an ordinary chat turn), a `length` finish stays exactly what it was -
// no error of ours is invented where no number of ours exists.
#[test]
fn a_length_finish_stays_quiet_when_no_budget_was_set() {
    let events = events_of(length_body());
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamEvent::Error { .. })),
        "unbudgeted turns keep the old behavior: {events:?}"
    );
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "partial");
}

use lca_protocol::{ChatMessage, ContentBlock, MessageRole, StreamEvent as E2};
use lca_wire_openai::to_wire;

// Verifies: ADR-0029 - a message with an image maps to the OpenAI
// content-part array with a base64 data URI; a text-only message keeps
// the plain string content (no behavior change for the common case).
// Moved with the mapper from `openai-compatible` (gh #189).
#[test]
fn an_image_maps_to_the_vision_content_array() {
    let message = ChatMessage {
        role: MessageRole::User,
        content: vec![
            ContentBlock::Text {
                text: "look".to_string(),
            },
            ContentBlock::Image {
                media_type: "image/png".to_string(),
                bytes: vec![1, 2, 3],
            },
        ],
        tool_calls: Vec::new(),
        tool_call_id: None,
        usage: None,
        extras: Default::default(),
    };
    let wire = to_wire(&[message]);
    let parts = wire[0]["content"].as_array().expect("array content");
    assert_eq!(parts[0]["type"], "text");
    assert_eq!(parts[1]["type"], "image_url");
    assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,AQID");

    let text_only = to_wire(&[ChatMessage::text(MessageRole::User, "hi")]);
    assert_eq!(
        text_only[0]["content"], "hi",
        "no image keeps the string form"
    );
}

#[test]
fn a_body_with_no_sse_frames_reports_an_error() {
    let mut events = Vec::new();
    lca_wire_openai::parse_sse(b"this is not SSE at all\n", &mut |event| events.push(event));
    assert!(
        events.iter().any(|event| matches!(event, E2::Error { .. })),
        "a non-SSE body must surface, not read as an empty success: {events:?}"
    );
}

#[test]
fn a_valid_stream_with_no_content_is_not_an_error() {
    let mut events = Vec::new();
    lca_wire_openai::parse_sse(
        b"data: {\"choices\":[{\"delta\":{}}]}\n\ndata: [DONE]\n\n",
        &mut |event| events.push(event),
    );
    assert!(
        !events.iter().any(|event| matches!(event, E2::Error { .. })),
        "an empty but well-formed stream is a valid empty answer: {events:?}"
    );
}

// Verifies: gh #202 acceptance 1 - HTTP 529 (and its 503/504 siblings)
// classify retryable, pinning the status half of the capacity spec.
#[test]
fn capacity_statuses_are_retryable() {
    assert!(classify_status(529), "HTTP 529 Overloaded retries");
    assert!(classify_status(503), "HTTP 503 retries");
    assert!(classify_status(504), "HTTP 504 retries");
}

// Verifies: gh #202 acceptance 2 - a mid-stream OpenAI error payload
// naming overload surfaces as a retryable error, not a silent drop.
#[test]
fn a_mid_stream_overload_error_is_retryable() {
    let body = "data: {\"error\":{\"message\":\"The engine is currently overloaded, please try again later.\",\"type\":\"server_error\"}}\n\n";
    let (message, retryable) = events_of(body)
        .iter()
        .find_map(|event| match event {
            StreamEvent::Error { message, retryable } => Some((message.clone(), *retryable)),
            _ => None,
        })
        .expect("gh #202: the mid-stream error is surfaced, not swallowed");
    assert!(
        message.contains("overloaded"),
        "the vendor message survives: {message}"
    );
    assert!(retryable, "overload clears itself on retry");
}

// Verifies: gh #202 - a mid-stream error naming nothing capacity-like
// stays non-retryable (the override is capacity-only).
#[test]
fn a_mid_stream_auth_error_stays_non_retryable() {
    let body = "data: {\"error\":{\"message\":\"Invalid API key provided\",\"type\":\"invalid_request_error\"}}\n\n";
    let retryable = events_of(body)
        .iter()
        .find_map(|event| match event {
            StreamEvent::Error { retryable, .. } => Some(*retryable),
            _ => None,
        })
        .expect("gh #202: the mid-stream error is surfaced");
    assert!(!retryable, "an auth refusal does not clear itself on retry");
}

// Verifies: gh #113 - a `tool`-role message carrying images splits:
// the tool message stays text-only (OpenAI rejects image parts in
// `tool` content) and a synthetic user message follows with the
// image parts (pi's approach for providers without native tool
// images). Text-only tool messages are untouched.
#[test]
fn a_tool_image_splits_into_a_following_user_message() {
    let message = ChatMessage {
        role: MessageRole::Tool,
        content: vec![
            ContentBlock::Text {
                text: "seen".to_string(),
            },
            ContentBlock::Image {
                media_type: "image/png".to_string(),
                bytes: vec![1, 2, 3],
            },
        ],
        tool_calls: Vec::new(),
        tool_call_id: Some("call-9".to_string()),
        usage: None,
        extras: Default::default(),
    };
    let wire = to_wire(&[message]);
    assert_eq!(wire.len(), 2, "tool plus one synthetic user message");
    assert_eq!(wire[0]["role"], "tool");
    assert_eq!(wire[0]["content"], "seen");
    assert_eq!(wire[0]["tool_call_id"], "call-9");
    assert_eq!(wire[1]["role"], "user");
    let parts = wire[1]["content"].as_array().expect("array content");
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0]["type"], "image_url");
    assert_eq!(parts[0]["image_url"]["url"], "data:image/png;base64,AQID");

    let text_only = ChatMessage::tool_result("call-9", "seen");
    let wire = to_wire(&[text_only]);
    assert_eq!(wire.len(), 1, "no image means no synthetic message");
    assert_eq!(wire[0]["role"], "tool");
}

// ============================================================================
// gh #390 gap 1: an unbudgeted `length` finish is a truncation, not a quiet end.
// ============================================================================

// Verifies: gh #390 gap 1 - **an ordinary chat turn that the endpoint's own limit
// cut now says so.** Gh #169 deliberately kept this quiet because no budget of
// *ours* could be named; the consequence was that a response cut mid-tool-call was
// indistinguishable from a complete one, and the half-streamed call was then
// re-attempted in a loop. The cut is reported as `Truncated` - a fact, not an
// error - so the host can end the turn as `Length` without inventing a failure or
// a retry.
#[test]
fn an_unbudgeted_length_finish_reports_a_truncation() {
    let events = events_of(length_body());
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::Truncated)),
        "the cut is reported: {events:?}"
    );
    // ...and it stays a *fact*: no error is invented where no number of ours
    // exists, so a script does not see a crashed turn for a usable partial answer.
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamEvent::Error { .. })),
        "no error envelope for an unbudgeted cut: {events:?}"
    );
    // The partial text still arrives: the usable part is not thrown away.
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "partial");
}

// Verifies: gh #390 gap 1 - **a budgeted cut reports both**: the truncation fact
// (so the turn ends as `Length`) *and* the gh #169 failure that names the budget
// we set (a summarization that we capped is a failure of that request, not a
// surprise). One signal would have lost one of the two meanings.
#[test]
fn a_budgeted_length_finish_reports_the_cut_and_the_cap() {
    let mut events = Vec::new();
    let mut decoder = SseDecoder::default().with_max_tokens(Some(4096));
    decoder.feed(length_body().as_bytes(), &mut |event| events.push(event));
    decoder.finish(&mut |event| events.push(event));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::Truncated)),
        "the truncation fact: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            StreamEvent::Error { message, .. } if message.contains("4096")
        )),
        "and the cap that named it: {events:?}"
    );
}

// Gh #624 §1: the decoder must not invent a call's end.
//
// `SseDecoder::finish` used to emit `ToolCallEnd` for every open call so the
// host's accumulator saw "a normal end" - which defeated that accumulator's own
// open-call guard, and a proxy that dropped the connection mid-arguments made
// the host run a JSON prefix. The stream's own end markers are the framing; an
// absent one means the response was cut.
// Verifies: gh #624 §1 (a decoder never fabricates a `ToolCallEnd`)
#[test]
fn a_stream_that_ends_mid_call_leaves_it_open() {
    let mut decoder = SseDecoder::default();
    let mut events = Vec::new();
    decoder.feed(
        b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"write\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\",\\\"content\\\":\\\"hel\"}}]}}]}\n\n",
        &mut |event| events.push(event),
    );
    decoder.finish(&mut |event| events.push(event));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamEvent::ToolCallEnd { .. })),
        "the cut call stays open for the host to report: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::ToolCallArgDelta { .. })),
        "the fragments that did arrive are delivered: {events:?}"
    );
}

// Gh #624 §1: `[DONE]` ends the stream, not the calls. A server that sends it
// with a call still open has not stated that the arguments are complete.
// Verifies: gh #624 §1 (`[DONE]` is not a call's framing)
#[test]
fn done_does_not_close_a_call_the_stream_never_closed() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"pa\"}}]}}]}\n\n",
        "data: [DONE]\n\n",
    );
    let events = events_of(body);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamEvent::ToolCallEnd { .. })),
        "no fabricated end: {events:?}"
    );
}

// Gh #624 §2: the decoder runs on the shared parser, so a CRLF stream streams.
//
// The old framing split on `b"\n\n"` only, which a `\r\n\r\n` body never
// matches: the whole completion buffered until EOF. Live streaming is the
// product, so this is asserted on the decoder rather than only on the parser.
// Verifies: gh #624 §2 (a CRLF completion streams)
#[test]
fn a_crlf_stream_streams_incrementally() {
    let mut decoder = SseDecoder::default();
    let mut first = Vec::new();
    decoder.feed(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\r\n\r\n",
        &mut |event| first.push(event),
    );
    assert!(
        first
            .iter()
            .any(|event| matches!(event, StreamEvent::TextDelta { delta } if delta == "Hel")),
        "the first frame is delivered before EOF: {first:?}"
    );
    let mut rest = Vec::new();
    decoder.feed(
        b"data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n",
        &mut |event| rest.push(event),
    );
    decoder.finish(&mut |event| rest.push(event));
    assert!(
        rest.iter()
            .any(|event| matches!(event, StreamEvent::TextDelta { delta } if delta == "lo")),
        "and so is the second: {rest:?}"
    );
}

// Gh #624 §2: a `data:` frame split over several lines is one payload.
// Verifies: gh #624 §2 (a multi-line frame decodes)
#[test]
fn a_multiline_data_frame_decodes() {
    let body =
        "data: {\"choices\":[{\"delta\":\ndata: {\"content\":\"joined\"}}]}\n\ndata: [DONE]\n\n";
    let events = events_of(body);
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "joined", "the joined payload parsed: {events:?}");
}

// Verifies: gh #641 - a mid-stream rate limit is retryable, by the same table
// the HTTP path uses, and a terminal quota answer is not.
#[test]
fn a_mid_stream_rate_limit_and_terminal_quota_classify_by_code() {
    let retryable = |body: &str| {
        events_of(body)
            .iter()
            .find_map(|event| match event {
                StreamEvent::Error { retryable, .. } => Some(*retryable),
                _ => None,
            })
            .expect("the mid-stream error is surfaced")
    };
    assert!(
        retryable(
            "data: {\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"Rate limit reached for requests per minute\"}}\n\n"
        ),
        "a rate limit clears itself on retry"
    );
    assert!(
        !retryable(
            "data: {\"error\":{\"code\":\"insufficient_quota\",\"message\":\"You exceeded your current quota\"}}\n\n"
        ),
        "a terminal quota answer is not retried, even as a rate limit"
    );
}

// Verifies: gh #641 - a parallel call that omits `index` keeps its own slot:
// keying on `id` when the vendor omits the index means the first call's
// fragments are not attributed to the second call, and neither start evicts the
// other. Before the fix both starts collapsed onto slot 0.
#[test]
fn a_parallel_call_without_an_index_does_not_steal_the_first_slot() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-a\",\"function\":{\"name\":\"read\",\"arguments\":\"\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call-b\",\"function\":{\"name\":\"list\",\"arguments\":\"\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"a\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call-b\",\"function\":{\"arguments\":\"{}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let events = events_of(body);
    let starts: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolCallStart { call_id, name } => Some((call_id.as_str(), name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        starts,
        vec![("call-a", "read"), ("call-b", "list")],
        "both starts survive: {events:?}"
    );
    let deltas: Vec<(&str, &str)> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolCallArgDelta { call_id, delta } => {
                Some((call_id.as_str(), delta.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        deltas,
        vec![("call-a", "{\"path\":\"a\"}"), ("call-b", "{}")],
        "each fragment reaches its own call: {events:?}"
    );
    let ends: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolCallEnd { call_id } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ends, vec!["call-a", "call-b"], "both calls close");
}
