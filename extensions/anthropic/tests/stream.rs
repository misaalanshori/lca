//! The Anthropic stream against the mock gateway (gh #183): typed
//! events out of the recorded fixture, wire shapes asserted on the
//! recorded request.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::Arc;

mod common;

use common::{mock_server, sandbox};

fn live_cap(mock: &common::Mock, name: &str) -> Arc<lca_tools::Capabilities> {
    let cap = sandbox("anthropic", name, mock, anthropic::manifest_grants());
    cap.credentials_set("access", "live-access").expect("seed");
    cap.credentials_set("refresh", &format!("live-refresh-{name}"))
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
        tools: vec![lca_protocol::ToolSpec {
            name: "read".to_string(),
            description: "read".to_string(),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: None,
            exposure: lca_protocol::ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: Default::default(),
        }],
        model: model.to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    }
}

// Verifies: gh #183 - a turn streams typed events (reasoning, the
// thinking signature, text, a tool call with its arguments, usage
// with both cache buckets) and the wire carries the Messages shape:
// the path, the version and beta headers, the subscription identity,
// cache breakpoints, and a token budget.
#[test]
fn a_turn_streams_typed_events_over_the_messages_shape() {
    let mock = mock_server();
    let cap = live_cap(&mock, "stream");
    let request = user_request("claude-sonnet-5-6");
    let mut events = Vec::new();
    anthropic::run_provider_stream(cap.as_ref(), &request, &mut |event| {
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
    let reasoning: String = events
        .iter()
        .filter_map(|event| match event {
            lca_protocol::StreamEvent::ReasoningDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        reasoning.contains("let me think"),
        "the thinking streams: {reasoning}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            lca_protocol::StreamEvent::VendorEvent { kind, payload }
            if kind == "thinking-signature"
                && payload.get("signature").and_then(|v| v.as_str()) == Some("sig-bytes")
        )),
        "the signature crosses for continuity"
    );
    let (call_id, name, args): (String, String, String) = events.iter().fold(
        (String::new(), String::new(), String::new()),
        |mut acc, event| {
            match event {
                lca_protocol::StreamEvent::ToolCallStart { call_id, name } => {
                    acc.0 = call_id.clone();
                    acc.1 = name.clone();
                }
                lca_protocol::StreamEvent::ToolCallArgDelta { delta, .. } => acc.2.push_str(delta),
                _ => {}
            }
            acc
        },
    );
    assert_eq!(name, "read");
    assert!(!call_id.is_empty());
    assert!(args.contains("a.txt"), "arguments reassemble: {args}");
    let usage = events.iter().find_map(|event| match event {
        lca_protocol::StreamEvent::Usage { usage } => Some(usage),
        _ => None,
    });
    let usage = usage.expect("usage streams");
    assert!(usage.input > 0 && usage.output > 0);
    assert!(
        usage.cache_read > 0 && usage.cache_write > 0,
        "both cache buckets report: {usage:?}"
    );

    let calls = mock.requests_of("/v1/messages");
    assert_eq!(calls.len(), 1, "one call: {calls:?}");
    let call = &calls[0];
    assert!(call.contains("x-api-key"), "the key header rides");
    assert!(
        call.contains("live-access"),
        "the subscription token authenticates"
    );
    assert!(call.contains("2023-06-01"), "the API version rides: {call}");
    assert!(
        !call.contains("prompt-caching-2024-07-31") && !call.contains("thinking-2025-02-19"),
        "the retired betas are gone: {call}"
    );
    assert!(
        call.contains("thinking-binding-controls-2026-08-01"),
        "the adaptive-thinking binding beta rides: {call}"
    );
    assert!(
        call.contains("oauth-2025-04-20"),
        "the subscription identity rides: {call}"
    );
    assert!(call.contains("x-app"), "the x-app header rides: {call}");
    assert!(
        call.contains("claude-cli"),
        "the claude-cli user agent rides: {call}"
    );
    assert!(call.contains("cache_control"), "breakpoints plant: {call}");
    assert!(call.contains("max_tokens"), "a budget rides: {call}");
    assert!(cap.denials().is_empty(), "everything was granted");
}

// Verifies: gh #183 - an API key authenticates without the OAuth
// identity betas: plain billing, no subscription headers.
#[test]
fn an_api_key_turn_carries_no_subscription_identity() {
    let mock = mock_server();
    let cap = sandbox("anthropic", "keyturn", &mock, anthropic::manifest_grants());
    cap.credentials_set("api_key", "sk-ant-test").expect("seed");
    let request = user_request("claude-haiku-5-5");
    let mut events = Vec::new();
    anthropic::run_provider_stream(cap.as_ref(), &request, &mut |event| {
        events.push(event);
        true
    })
    .expect("stream completes");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, lca_protocol::StreamEvent::TextDelta { .. })),
        "the turn streams"
    );
    let calls = mock.requests_of("/v1/messages");
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains("sk-ant-test"), "the key rides");
    assert!(
        !calls[0].contains("oauth-2025-04-20"),
        "no subscription identity on a key call"
    );
    assert!(
        !calls[0].contains("x-app"),
        "api key turn carries no subscription x-app"
    );
}

// Verifies: gh #633 §2 - a 401 on a subscription call refreshes once and
// retries the request with the new token.
//
// This is the row that replaced "a rejected subscription purges its tokens"
// (gh #183's shape): deleting a valid refresh token on an inference 401 is the
// defect, not the fix. The old row asserted the purge; the new contract is that
// a 401 is recoverable and a *second* one asks the user to sign in again.
#[test]
fn a_401_refreshes_and_retries_exactly_once() {
    let mock = mock_server();
    mock.fail_once(
        "/v1/messages",
        401,
        Some(
            r#"{"type":"error","error":{"type":"authentication_error","message":"invalid token"}}"#,
        ),
    );
    let cap = live_cap(&mock, "retry-401");
    let request = user_request("claude-sonnet-5-6");
    let mut events = Vec::new();
    anthropic::run_provider_stream(cap.as_ref(), &request, &mut |event| {
        events.push(event);
        true
    })
    .expect("the refresh and retry recover the turn");

    let calls = mock.requests_of("/v1/messages");
    assert_eq!(calls.len(), 2, "one call, one retry: {calls:?}");
    assert!(
        calls[1].contains("mock-access"),
        "the retry carries the refreshed token, got: {}",
        calls[1]
    );
    assert_eq!(
        mock.requests_of("/token").len(),
        1,
        "exactly one refresh, not a loop"
    );
    let record = lca_subscription::Credentials::load(cap.as_ref()).expect("the record");
    assert_eq!(
        record.access, "mock-access",
        "the rotated token is what the record holds"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, lca_protocol::StreamEvent::TextDelta { .. })),
        "the retried stream still produced text"
    );
}

// Verifies: gh #633 §2 - a second 401 asks the user to sign in again and keeps
// the credential. The old behaviour deleted it, which is the "the tool is
// broken until I re-login" symptom.
#[test]
fn a_second_401_asks_the_user_to_sign_in_again_and_keeps_the_credential() {
    let mock = mock_server();
    for _ in 0..2 {
        mock.fail_once(
            "/v1/messages",
            401,
            Some(
                r#"{"type":"error","error":{"type":"authentication_error","message":"invalid token"}}"#,
            ),
        );
    }
    let cap = live_cap(&mock, "retry-401-twice");
    let request = user_request("claude-sonnet-5-6");
    let err = anthropic::run_provider_stream(cap.as_ref(), &request, &mut |_| true)
        .expect_err("refused twice");
    assert_eq!(err.class, "auth");
    assert!(!err.retryable);
    assert!(
        err.message.contains("/login anthropic") && err.message.contains("kept"),
        "the copy says what to do and that nothing was deleted, got: {}",
        err.message
    );
    assert!(
        lca_subscription::Credentials::load(cap.as_ref()).is_some(),
        "a second 401 must not delete the login"
    );
}

// Verifies: gh #633 §2 - a 401 on an API-key call does not refresh: a key
// cannot be refreshed, so the refusal surfaces as it arrived.
#[test]
fn a_401_on_an_api_key_call_does_not_refresh() {
    let mock = mock_server();
    mock.fail_once(
        "/v1/messages",
        401,
        Some(r#"{"error":{"message":"bad key"}}"#),
    );
    let cap = sandbox("anthropic", "key-401", &mock, anthropic::manifest_grants());
    cap.credentials_set("api_key", "sk-ant-test").expect("seed");
    let request = user_request("claude-sonnet-5-6");
    let err = anthropic::run_provider_stream(cap.as_ref(), &request, &mut |_| true)
        .expect_err("the refusal surfaces");
    assert!(err.message.contains("bad key"), "got: {}", err.message);
    assert_eq!(
        mock.requests_of("/token").len(),
        0,
        "no token endpoint call for a key"
    );
}

/// A scripted transport: 429 once, with a `retry-after` header, so the
/// producer path is pinned without touching the mock gateway's fixed
/// headers.
struct ThrottledCap {
    reads: std::sync::Mutex<u32>,
}

impl lca_protocol::ProviderCap for ThrottledCap {
    fn net_request(
        &self,
        _method: &str,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: Option<&[u8]>,
    ) -> Result<u32, lca_protocol::CapabilityError> {
        Ok(1)
    }
    fn net_response_status(&self, _handle: u32) -> Result<u16, lca_protocol::CapabilityError> {
        Ok(429)
    }
    fn net_read_body(
        &self,
        _handle: u32,
        _max: usize,
    ) -> Result<Option<Vec<u8>>, lca_protocol::CapabilityError> {
        let mut reads = self.reads.lock().expect("reads");
        *reads += 1;
        if *reads == 1 {
            Ok(Some(
                br#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#
                    .to_vec(),
            ))
        } else {
            Ok(None)
        }
    }
    fn net_close_response(&self, _handle: u32) -> Result<(), lca_protocol::CapabilityError> {
        Ok(())
    }
    fn net_response_headers(
        &self,
        _handle: u32,
    ) -> Result<Vec<(String, String)>, lca_protocol::CapabilityError> {
        Ok(vec![("retry-after".to_string(), "7".to_string())])
    }
    fn credentials_get(&self, _key: &str) -> Option<String> {
        None
    }
    fn credentials_set(
        &self,
        _key: &str,
        _value: &str,
    ) -> Result<(), lca_protocol::CapabilityError> {
        Ok(())
    }
    fn credentials_delete(&self, _key: &str) -> Result<(), lca_protocol::CapabilityError> {
        Ok(())
    }
}

// Verifies: gh #52 - a throttled response carries the server's delay
// on the error text (`retry-after: 7`), the token the host's retry
// honors across the string-only WIT boundary.
#[test]
fn a_throttled_response_carries_its_retry_after() {
    let cap = ThrottledCap {
        reads: std::sync::Mutex::new(0),
    };
    let err = match anthropic::MessagesDriver::open(&cap, "https://mock/v1/messages", &[], b"{}") {
        Err(err) => err.failure,
        Ok(_) => panic!("the 429 surfaces"),
    };
    assert!(err.retryable, "a 429 stays retryable");
    assert!(
        err.message.contains("retry-after: 7"),
        "the server delay rides the message: {}",
        err.message
    );
}

// ---------------------------------------------------------------------------
// gh #278: the header must be read before the handle is closed
// ---------------------------------------------------------------------------

/// A capability that models the host's real handle lifecycle: closing a
/// response **removes** it, so any header read afterwards is `NotFound`.
///
/// The existing `ThrottledCap` returns headers unconditionally, which is why
/// `a_throttled_response_carries_its_retry_after` passed while the extension
/// closed first and read second (gh #278). A double that cannot fail the way
/// the real host fails proves nothing about ordering.
struct LifecycleCap {
    reads: std::sync::Mutex<u32>,
    closed: std::sync::atomic::AtomicBool,
    /// What the response carries as `retry-after`, if anything.
    retry_after: Option<&'static str>,
    status: u16,
}

impl LifecycleCap {
    fn throttled(retry_after: Option<&'static str>) -> LifecycleCap {
        LifecycleCap {
            reads: std::sync::Mutex::new(0),
            closed: std::sync::atomic::AtomicBool::new(false),
            retry_after,
            status: 429,
        }
    }
}

impl lca_protocol::ProviderCap for LifecycleCap {
    fn net_request(
        &self,
        _method: &str,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: Option<&[u8]>,
    ) -> Result<u32, lca_protocol::CapabilityError> {
        Ok(1)
    }
    fn net_response_status(&self, _handle: u32) -> Result<u16, lca_protocol::CapabilityError> {
        Ok(self.status)
    }
    fn net_read_body(
        &self,
        _handle: u32,
        _max: usize,
    ) -> Result<Option<Vec<u8>>, lca_protocol::CapabilityError> {
        let mut reads = self.reads.lock().expect("reads");
        *reads += 1;
        if *reads == 1 {
            Ok(Some(
                br#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#
                    .to_vec(),
            ))
        } else {
            Ok(None)
        }
    }
    fn net_close_response(&self, _handle: u32) -> Result<(), lca_protocol::CapabilityError> {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    fn net_response_headers(
        &self,
        _handle: u32,
    ) -> Result<Vec<(String, String)>, lca_protocol::CapabilityError> {
        // The host's behaviour: a closed handle is gone from the table.
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(lca_protocol::CapabilityError::NotFound(
                "unknown handle 1".to_string(),
            ));
        }
        Ok(self
            .retry_after
            .map(|value| vec![("retry-after".to_string(), value.to_string())])
            .unwrap_or_default())
    }
    fn credentials_get(&self, _key: &str) -> Option<String> {
        None
    }
    fn credentials_set(
        &self,
        _key: &str,
        _value: &str,
    ) -> Result<(), lca_protocol::CapabilityError> {
        Ok(())
    }
    fn credentials_delete(&self, _key: &str) -> Result<(), lca_protocol::CapabilityError> {
        Ok(())
    }
}

// Verifies: gh #278 acceptance 1 - the `retry-after` value survives to the
// error text when the double enforces the real handle lifecycle. Against the
// pre-fix ordering this row fails: the header read happens after close, hits
// `NotFound`, and the delay is silently lost.
#[test]
fn the_retry_after_header_is_read_before_the_handle_closes() {
    let cap = LifecycleCap::throttled(Some("7"));
    let err = match anthropic::MessagesDriver::open(&cap, "https://mock/v1/messages", &[], b"{}") {
        Err(err) => err.failure,
        Ok(_) => panic!("the 429 surfaces"),
    };
    assert!(err.retryable, "a 429 stays retryable");
    assert!(
        err.message.contains("retry-after: 7"),
        "the server delay survives: {}",
        err.message
    );
}

// Verifies: gh #278 acceptance 2 - the handle is still closed. Reading
// headers first must not leak the response; the close is mandatory, not
// optional.
#[test]
fn the_handle_is_closed_after_the_headers_are_read() {
    let cap = LifecycleCap::throttled(Some("3"));
    let _ = anthropic::MessagesDriver::open(&cap, "https://mock/v1/messages", &[], b"{}");
    assert!(
        cap.closed.load(std::sync::atomic::Ordering::SeqCst),
        "the response handle is closed on the error path"
    );
}

// Verifies: gh #278 design rule 3 - a response with no `retry-after` falls
// back to the host's own backoff, and the message does not invent a delay.
#[test]
fn a_throttle_without_the_header_carries_no_delay() {
    let cap = LifecycleCap::throttled(None);
    let err = match anthropic::MessagesDriver::open(&cap, "https://mock/v1/messages", &[], b"{}") {
        Err(err) => err.failure,
        Ok(_) => panic!("the 429 surfaces"),
    };
    assert!(
        !err.message.contains("retry-after"),
        "no header, no token: {}",
        err.message
    );
    assert!(cap.closed.load(std::sync::atomic::Ordering::SeqCst));
}

// Verifies: gh #278 - the value rides verbatim, including the HTTP-date
// form the host's parser understands (pi accepts both). The extension must
// not try to interpret it; it forwards the server's words.
#[test]
fn an_http_date_retry_after_rides_verbatim() {
    let cap = LifecycleCap::throttled(Some("Wed, 21 Oct 2026 07:28:00 GMT"));
    let err = match anthropic::MessagesDriver::open(&cap, "https://mock/v1/messages", &[], b"{}") {
        Err(err) => err.failure,
        Ok(_) => panic!("the 429 surfaces"),
    };
    assert!(
        err.message
            .contains("retry-after: Wed, 21 Oct 2026 07:28:00 GMT"),
        "the date form is forwarded, not reinterpreted: {}",
        err.message
    );
}

// Verifies: gh #633 §2 - a refused **API key** says what to do about it.
//
// A key cannot be refreshed, so the 401 is the whole story. It used to surface as
// the provider's own `HTTP 401` with no way forward - and with a stale
// subscription record beside it that `access_token` never consulted, `/login` was
// the fix nobody named. The row also pins that no refresh is attempted: a key
// record has nothing to refresh with, and trying would burn the stale record's
// rotation on a credential the user is not using.
#[test]
fn an_expired_api_key_still_reports_the_right_remedy() {
    let mock = mock_server();
    let cap = sandbox(
        "anthropic",
        "key-refused",
        &mock,
        anthropic::manifest_grants(),
    );
    lca_subscription::Credentials::api_key("sk-ant-revoked")
        .store(cap.as_ref())
        .expect("seed a key record");
    mock.fail_once(
        "/v1/messages",
        401,
        Some(r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#),
    );
    let request = user_request("claude-sonnet-5-6");
    let err = anthropic::run_provider_stream(cap.as_ref(), &request, &mut |_| true)
        .expect_err("a revoked key cannot authenticate");
    assert!(
        err.message.contains("/login anthropic"),
        "the remedy is named: {}",
        err.message
    );
    assert!(
        err.message.contains("ANTHROPIC_API_KEY"),
        "and the env override, which wins over a stored login: {}",
        err.message
    );
    assert_eq!(
        mock.requests_of("refresh_token").len(),
        0,
        "a key is never refreshed"
    );
    // The record survives: a refused key is the provider's verdict on the key,
    // not evidence that the store is broken.
    assert!(
        lca_subscription::Credentials::load(cap.as_ref())
            .expect("record")
            .is_api_key()
    );
}

fn built(
    cap: &std::sync::Arc<lca_tools::Capabilities>,
    request: &lca_protocol::CompletionRequest,
) -> (serde_json::Value, String) {
    let (_url, headers, bytes, _oauth) =
        anthropic::build_request(cap.as_ref(), request, "tok", false).expect("request builds");
    let body: serde_json::Value = serde_json::from_slice(&bytes).expect("body JSON");
    let header_text = headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}"))
        .collect::<Vec<_>>()
        .join("\n");
    (body, header_text)
}

// Verifies: gh #732 §3 - every level mapping of an adaptive model sends
// `adaptive`, the expected effort/display, and never a budget.
#[test]
fn an_adaptive_model_gets_effort_and_no_budget() {
    let mock = mock_server();
    let cap = sandbox(
        "anthropic",
        "adaptive-levels",
        &mock,
        anthropic::manifest_grants(),
    );
    let cases: [(&str, Option<&str>, Option<&str>, &str); 9] = [
        ("claude-opus-5-6", None, None, "summarized"),
        ("claude-opus-5-6", Some("off"), Some("low"), "omitted"),
        (
            "claude-opus-5-6",
            Some("minimal"),
            Some("low"),
            "summarized",
        ),
        ("claude-opus-5-6", Some("low"), Some("low"), "summarized"),
        (
            "claude-opus-5-6",
            Some("medium"),
            Some("medium"),
            "summarized",
        ),
        ("claude-opus-5-6", Some("high"), Some("high"), "summarized"),
        (
            "claude-opus-5-6",
            Some("xhigh"),
            Some("xhigh"),
            "summarized",
        ),
        ("claude-opus-5-6", Some("max"), Some("max"), "summarized"),
        ("claude-opus-4-6", Some("xhigh"), Some("high"), "summarized"),
    ];
    for (model, level, effort, display) in cases {
        let mut request = user_request(model);
        if let Some(level) = level {
            request
                .extras
                .insert("reasoning-effort".to_string(), level.to_string());
            request
                .extras
                .insert("thinking-budget-tokens".to_string(), "8192".to_string());
        }
        let (body, headers) = built(&cap, &request);
        assert_eq!(body["thinking"]["type"], "adaptive", "{model} {level:?}");
        assert_eq!(
            body["thinking"]["display"], display,
            "{model} {level:?} display"
        );
        assert_eq!(
            body["thinking"]["block_binding"]["prefix_mismatch_behavior"], "drop_block",
            "{model} {level:?} binding"
        );
        match effort {
            Some(effort) => assert_eq!(
                body["output_config"]["effort"], effort,
                "{model} {level:?} effort"
            ),
            None => assert!(
                body.get("output_config").is_none(),
                "{model} {level:?} sends no effort so the model default applies"
            ),
        }
        assert!(
            body.pointer("/thinking/budget_tokens").is_none(),
            "{model} {level:?} never contains budget_tokens"
        );
        assert!(
            headers.contains("anthropic-beta: thinking-binding-controls-2026-08-01"),
            "{model} {level:?} header: {headers}"
        );
        assert!(!headers.contains("prompt-caching-2024-07-31"));
        assert!(!headers.contains("thinking-2025-02-19"));
        assert_eq!(body["max_tokens"], 128_000, "current model ceiling");
    }

    // A summary request carrying its own `max-tokens` uses low and hides text.
    let mut summary = user_request("claude-opus-5-6");
    summary
        .extras
        .insert("max-tokens".to_string(), "2048".to_string());
    let (body, _) = built(&cap, &summary);
    assert_eq!(body["thinking"]["display"], "omitted");
    assert_eq!(body["output_config"]["effort"], "low");
    assert_eq!(body["max_tokens"], 2048);

    // `off` turns thinking off only where the model allows it.
    let mut off = user_request("claude-haiku-5-5");
    off.extras
        .insert("reasoning-effort".to_string(), "off".to_string());
    let (body, headers) = built(&cap, &off);
    assert_eq!(body["thinking"]["type"], "disabled");
    assert!(body.get("output_config").is_none());
    assert!(
        !headers.contains("anthropic-beta"),
        "no adaptive body, no beta header: {headers}"
    );
}

// Verifies: gh #732 §3 - an older budget model still gets `enabled` and its
// token budget, including through an undated alias.
#[test]
fn an_older_model_still_gets_a_budget() {
    let mock = mock_server();
    let cap = sandbox(
        "anthropic",
        "budget-model",
        &mock,
        anthropic::manifest_grants(),
    );
    for model in ["claude-haiku-4-5-20251001", "claude-haiku-4-5"] {
        let mut request = user_request(model);
        request
            .extras
            .insert("reasoning-effort".to_string(), "high".to_string());
        request
            .extras
            .insert("thinking-budget-tokens".to_string(), "8192".to_string());
        let (body, headers) = built(&cap, &request);
        assert_eq!(body["thinking"]["type"], "enabled", "{model}");
        assert_eq!(body["thinking"]["budget_tokens"], 8192, "{model}");
        assert!(
            !headers.contains("thinking-binding-controls-2026-08-01"),
            "budget body carries no adaptive beta: {headers}"
        );
    }
}

// Verifies: gh #732 §2 - an id in neither the list nor the table is treated as
// a current adaptive model, except a `-4-5` id which takes a budget.
#[test]
fn an_unknown_model_is_treated_as_a_current_one() {
    let mock = mock_server();
    let cap = sandbox(
        "anthropic",
        "unknown-model",
        &mock,
        anthropic::manifest_grants(),
    );
    let mut current = user_request("claude-future-99");
    current
        .extras
        .insert("reasoning-effort".to_string(), "high".to_string());
    current
        .extras
        .insert("thinking-budget-tokens".to_string(), "8192".to_string());
    let (body, headers) = built(&cap, &current);
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["output_config"]["effort"], "high");
    assert!(body.pointer("/thinking/budget_tokens").is_none());
    assert!(headers.contains("thinking-binding-controls-2026-08-01"));
    assert_eq!(body["max_tokens"], 64_000, "unknown output ceiling");

    let mut older = user_request("claude-opus-4-5-20990101");
    older
        .extras
        .insert("reasoning-effort".to_string(), "high".to_string());
    older
        .extras
        .insert("thinking-budget-tokens".to_string(), "8192".to_string());
    let (body, headers) = built(&cap, &older);
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["thinking"]["budget_tokens"], 8192);
    assert!(!headers.contains("thinking-binding-controls-2026-08-01"));
}
