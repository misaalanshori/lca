//! The Codex stream against the mock gateway (gh #180): typed
//! events out, wire shapes asserted on the recorded request.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::Arc;

mod common;

use common::{mock_server, sandbox};

fn live_cap(mock: &common::Mock, name: &str) -> Arc<lca_tools::Capabilities> {
    let cap = sandbox("codex", name, mock, codex::manifest_grants(), "test-client");
    cap.credentials_set("access", "live-access").expect("seed");
    cap.credentials_set("refresh", "live-refresh")
        .expect("seed");
    cap.credentials_set("account_id", "acct-1").expect("seed");
    cap.credentials_set("expires", &format!("{}", u64::MAX - 60))
        .expect("seed");
    cap
}

fn user_request(
    model: &str,
    tools: Vec<lca_protocol::ToolSpec>,
) -> lca_protocol::CompletionRequest {
    lca_protocol::CompletionRequest {
        messages: vec![lca_protocol::ChatMessage {
            role: lca_protocol::MessageRole::User,
            content: vec![lca_protocol::ContentBlock::Text {
                text: "hi".to_string(),
            }],
            tool_calls: Vec::new(),
            tool_call_id: None,
            usage: None,
            extras: Default::default(),
        }],
        tools,
        model: model.to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    }
}

// Verifies: gh #180 - a turn streams typed events (text, a tool call
// with its arguments, usage) and the wire carries the Codex shape:
// the responses path, `store: false`, the JWT account header, and
// pi's `originator` spelled for this agent.
#[test]
fn a_turn_streams_typed_events_over_the_codex_shape() {
    let mock = mock_server();
    let cap = live_cap(&mock, "stream");
    let request = user_request(
        "gpt-5.4-mini",
        vec![lca_protocol::ToolSpec {
            name: "read".to_string(),
            description: "read".to_string(),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: None,
            exposure: lca_protocol::ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: Default::default(),
        }],
    );
    let mut events = Vec::new();
    codex::run_provider_stream(cap.as_ref(), &request, &mut |event| {
        events.push(event);
        true
    })
    .expect("stream completes");

    let text: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            lca_protocol::StreamEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, vec!["Hi"]);
    let order: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            lca_protocol::StreamEvent::ToolCallStart { name, .. } => Some(format!("start:{name}")),
            lca_protocol::StreamEvent::ToolCallArgDelta { .. } => Some("delta".to_string()),
            lca_protocol::StreamEvent::ToolCallEnd { .. } => Some("end".to_string()),
            lca_protocol::StreamEvent::Usage { usage } => {
                Some(format!("usage:{}:{}", usage.input, usage.output))
            }
            _ => None,
        })
        .collect();
    assert_eq!(order, vec!["start:read", "delta", "end", "usage:11:4"]);

    let calls = mock.requests_of("/codex/responses");
    assert_eq!(calls.len(), 1, "one responses call: {calls:?}");
    assert!(
        calls[0].contains(r#""store":false"#),
        "store false: {}",
        calls[0]
    );
    assert!(
        calls[0].contains(r#""model":"gpt-5.4-mini""#),
        "the model rides: {}",
        calls[0]
    );
    assert!(
        calls[0].contains("chatgpt-account-id"),
        "the JWT account header: {}",
        calls[0]
    );
    assert!(
        calls[0].contains("originator") && calls[0].contains("lca"),
        "this agent's originator: {}",
        calls[0]
    );
    assert!(cap.denials().is_empty());
}

// Verifies: gh #633 §2 - a 401 on the stream refreshes once and retries the
// request. This replaces gh #180's "a 401 purges the namespace": deleting a
// valid refresh token on an inference 401 is the "broken until I re-login"
// defect.
#[test]
fn a_401_refreshes_and_retries_the_request() {
    let mock = mock_server();
    let cap = live_cap(&mock, "retry-401");
    mock.fail_once(
        "/codex/responses",
        401,
        Some(r#"{"error":{"message":"invalid credentials"}}"#),
    );
    let request = user_request("gpt-5.4-mini", Vec::new());
    let mut events = Vec::new();
    codex::run_provider_stream(cap.as_ref(), &request, &mut |event| {
        events.push(event);
        true
    })
    .expect("the refresh and retry recover the turn");

    let calls = mock.requests_of("/codex/responses");
    assert_eq!(calls.len(), 2, "one call, one retry: {calls:?}");
    assert_eq!(
        mock.requests_of("/oauth/token").len() + mock.requests_of("/token").len(),
        1,
        "exactly one refresh, not a loop"
    );
    let record = lca_subscription::Credentials::load(cap.as_ref()).expect("the record");
    assert!(!record.access.is_empty(), "the rotated token is stored");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, lca_protocol::StreamEvent::TextDelta { .. })),
        "the retried stream produced text"
    );
}

#[test]
fn a_second_401_asks_the_user_to_sign_in_again_and_keeps_the_credential() {
    let mock = mock_server();
    let cap = live_cap(&mock, "retry-401-twice");
    for _ in 0..2 {
        mock.fail_once(
            "/codex/responses",
            401,
            Some(r#"{"error":{"message":"invalid credentials"}}"#),
        );
    }
    let request = user_request("gpt-5.4-mini", Vec::new());
    let err = codex::run_provider_stream(cap.as_ref(), &request, &mut |_| true)
        .expect_err("refused twice");
    assert_eq!(err.class, "auth");
    assert!(!err.retryable);
    assert!(
        err.message.contains("/login codex") && err.message.contains("kept"),
        "the copy says what to do and that nothing was deleted, got: {}",
        err.message
    );
    assert!(
        lca_subscription::Credentials::load(cap.as_ref()).is_some(),
        "a second 401 must not delete the login"
    );
}

// Verifies: gh #731 - a request that replays a past tool call sends its
// arguments as a JSON string, and the mock (which refuses a non-string) accepts
// the turn.
#[test]
fn a_turn_after_a_tool_call_is_accepted() {
    let mock = mock_server();
    let cap = live_cap(&mock, "replay");
    use lca_protocol::{ChatMessage, CompletionRequest, MessageRole, ToolCall, ToolSpec};
    let request = CompletionRequest {
        messages: vec![
            ChatMessage::text(MessageRole::User, "read it"),
            ChatMessage {
                role: MessageRole::Assistant,
                content: Vec::new(),
                tool_calls: vec![ToolCall {
                    call_id: "call-1".to_string(),
                    name: "read".to_string(),
                    arguments: r#"{"path":"a.txt"}"#.to_string(),
                    parent_call_id: None,
                }],
                tool_call_id: None,
                usage: None,
                extras: Default::default(),
            },
            ChatMessage::tool_result("call-1", "file contents"),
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
        model: "gpt-5.4-mini".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    let mut events = Vec::new();
    codex::run_provider_stream(cap.as_ref(), &request, &mut |event| {
        events.push(event);
        true
    })
    .expect("a turn after a tool call is accepted");
    let calls = mock.requests_of("/codex/responses");
    assert_eq!(calls.len(), 1, "one responses call: {calls:?}");
    assert!(
        calls[0].contains(r#""arguments":"{\"path\":\"a.txt\"}""#),
        "past tool-call arguments are a JSON string: {}",
        calls[0]
    );
}
