//! The Kimi stream against the mock gateway (gh #187): typed events
//! out of the recorded fixture, the token bearer on the wire.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::Arc;

mod common;

use common::{mock_server, sandbox};

fn live_cap(mock: &common::Mock, name: &str) -> Arc<lca_tools::Capabilities> {
    let cap = sandbox("kimi-coding", name, mock, kimi_coding::manifest_grants());
    cap.credentials_set("access", "kimi-live").expect("seed");
    cap.credentials_set("refresh", &format!("kimi-live-refresh-{name}"))
        .expect("seed");
    cap.credentials_set("expires", &format!("{}", u64::MAX - 60))
        .expect("seed");
    cap
}

fn user_request(model: &str) -> lca_protocol::CompletionRequest {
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
        tools: Vec::new(),
        model: model.to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    }
}

// Verifies: gh #187 - a turn streams typed events over the Kimi coding
// base with the token bearer.
#[test]
fn a_turn_streams_typed_events_over_the_kimi_shape() {
    let mock = mock_server();
    let cap = live_cap(&mock, "stream");
    let request = user_request("kimi-k2-coding");
    let mut events = Vec::new();
    kimi_coding::run_provider_stream(cap.as_ref(), &request, &mut |event| {
        events.push(event);
        true
    })
    .expect("stream completes");

    let text: String = events
        .iter()
        .filter_map(|event| match event {
            lca_protocol::StreamEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        text.contains("Hi there"),
        "the fixture's text streams: {text}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, lca_protocol::StreamEvent::Usage { .. })),
        "usage streams"
    );

    let calls = mock.requests_of("/chat/completions");
    assert_eq!(calls.len(), 1, "one call: {calls:?}");
    let call = &calls[0];
    assert!(call.contains("Bearer kimi-live"), "the token rides");
    assert!(call.contains("kimi-k2-coding"), "the model rides");
    assert!(cap.denials().is_empty(), "everything was granted");
}

/// An expired access token with a usable refresh token: the turn must refresh.
fn expired_cap(mock: &common::Mock, name: &str) -> Arc<lca_tools::Capabilities> {
    let cap = sandbox("kimi-coding", name, mock, kimi_coding::manifest_grants());
    cap.credentials_set("access", "kimi-stale").expect("seed");
    cap.credentials_set("refresh", "kimi-refresh")
        .expect("seed");
    cap.credentials_set("expires", "0").expect("seed");
    cap
}

// Verifies: gh #633 §2 - a 401 on the inference call refreshes once and retries
// the same request with the new bearer. Before the rule, a 401 surfaced as an
// auth failure (and in the refresh path's case purged the login).
#[test]
fn a_401_refreshes_and_retries_exactly_once() {
    let mock = mock_server();
    let cap = live_cap(&mock, "retry-401");
    mock.fail_once("/chat/completions", 401, None);
    mock.fail_once(
        "/api/oauth/token",
        200,
        Some(r#"{"access_token":"kimi-refreshed","refresh_token":"kimi-r2","expires_in":3600}"#),
    );
    let request = user_request("kimi-k2-coding");
    let mut events = Vec::new();
    kimi_coding::run_provider_stream(cap.as_ref(), &request, &mut |event| {
        events.push(event);
        true
    })
    .expect("the retry succeeded");

    let chat = mock.requests_of("/chat/completions");
    assert_eq!(chat.len(), 2, "one request, one retry: {chat:?}");
    assert!(
        chat[1].contains("Bearer kimi-refreshed"),
        "the retry carries the refreshed bearer, got: {}",
        chat[1]
    );
    assert_eq!(
        mock.requests_of("/api/oauth/token").len(),
        1,
        "exactly one refresh"
    );
    let record = lca_subscription::Credentials::load(cap.as_ref()).expect("record");
    assert_eq!(record.access, "kimi-refreshed");
    assert_eq!(record.refresh.as_deref(), Some("kimi-r2"));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, lca_protocol::StreamEvent::TextDelta { .. })),
        "the retried stream still produced text"
    );
}

// Verifies: gh #633 §2 - a second 401 asks the user to sign in again and KEEPS
// the credential. The old behaviour deleted it, which is the "kimi logs itself
// out" symptom.
#[test]
fn a_second_401_asks_the_user_to_sign_in_again_and_keeps_the_credential() {
    let mock = mock_server();
    let cap = live_cap(&mock, "retry-401-twice");
    mock.fail_once("/chat/completions", 401, None);
    mock.fail_once("/chat/completions", 401, None);
    mock.fail_once(
        "/api/oauth/token",
        200,
        Some(r#"{"access_token":"kimi-refreshed","refresh_token":"kimi-r2","expires_in":3600}"#),
    );
    let request = user_request("kimi-k2-coding");
    let err = kimi_coding::run_provider_stream(cap.as_ref(), &request, &mut |_| true)
        .expect_err("refused twice");
    assert_eq!(err.class, "auth");
    assert!(!err.retryable, "a refusal is not worth retrying blindly");
    assert!(
        err.message.contains("/login kimi-coding") && err.message.contains("kept"),
        "the copy says what to do and that nothing was deleted, got: {}",
        err.message
    );
    let record = lca_subscription::Credentials::load(cap.as_ref())
        .expect("the credential is kept, not purged");
    assert_eq!(record.refresh.as_deref(), Some("kimi-r2"));
}

// Verifies: gh #633 §1 - a refresh reply that omits `refresh_token` keeps the
// stored one (RFC 6749 §6). Treating the omission as a failure made this
// provider retry a consumed token until it collected `invalid_grant` and
// purged the login.
#[test]
fn a_refresh_reply_without_a_rotated_token_keeps_the_stored_one() {
    let mock = mock_server();
    let cap = expired_cap(&mock, "refresh-no-rotation");
    mock.fail_once(
        "/api/oauth/token",
        200,
        Some(r#"{"access_token":"kimi-fresh","expires_in":3600}"#),
    );
    let request = user_request("kimi-k2-coding");
    kimi_coding::run_provider_stream(cap.as_ref(), &request, &mut |_| true)
        .expect("the turn completes on the kept refresh token");
    let record = lca_subscription::Credentials::load(cap.as_ref()).expect("record");
    assert_eq!(record.access, "kimi-fresh");
    assert_eq!(
        record.refresh.as_deref(),
        Some("kimi-refresh"),
        "the only refresh token the server knows is still the stored one"
    );
}
