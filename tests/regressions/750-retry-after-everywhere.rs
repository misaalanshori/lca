//! Gh #750: Codex, Grok and Antigravity ignored the server's `retry-after`.
//!
//! Verifies: gh #750 - a 429 on the Responses driver carries the server's delay
//! so the turn waits 1 s and recovers; a broken error-body read keeps the status
//! and delay and closes once; and a Responses frame that is not JSON is reported
//! instead of silently dropped.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_core::{Agent, AgentConfig, TurnEvent, TurnSink};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff};
use lca_protocol::{CapabilityError, CompletionRequest, ProviderCap, StreamEvent, StreamFailure};
use lca_provider::{BoxFuture, EventSender, Provider, ProviderError};
use lca_session::SessionStore;
use lca_tools::CancelFlag;
use lca_wire_openai::ResponseStreamDriver;

#[derive(Clone)]
struct Answer {
    status: u16,
    retry_after: Option<&'static str>,
    body: Vec<u8>,
    fail_body: bool,
}

struct State {
    answers: VecDeque<Answer>,
    current: Option<Answer>,
    body_taken: bool,
}

/// A capability like the #278 lifecycle double: each request takes the next
/// scripted answer, and headers after the close are `NotFound`.
struct Cap {
    state: Mutex<State>,
    closed: AtomicBool,
    closes: AtomicUsize,
}

impl Cap {
    fn new(answers: Vec<Answer>) -> Cap {
        Cap {
            state: Mutex::new(State {
                answers: answers.into(),
                current: None,
                body_taken: false,
            }),
            closed: AtomicBool::new(false),
            closes: AtomicUsize::new(0),
        }
    }
    fn closes(&self) -> usize {
        self.closes.load(Ordering::SeqCst)
    }
}

impl ProviderCap for Cap {
    fn net_request(
        &self,
        _method: &str,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        let mut state = self.state.lock().expect("state");
        state.current = state.answers.pop_front();
        state.body_taken = false;
        self.closed.store(false, Ordering::SeqCst);
        if state.current.is_some() {
            Ok(1)
        } else {
            Err(CapabilityError::Io("no scripted answer".to_string()))
        }
    }
    fn net_response_status(&self, _handle: u32) -> Result<u16, CapabilityError> {
        self.state
            .lock()
            .expect("state")
            .current
            .as_ref()
            .map(|answer| answer.status)
            .ok_or_else(|| CapabilityError::NotFound("no current answer".to_string()))
    }
    fn net_read_body(&self, _handle: u32, _max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        let mut state = self.state.lock().expect("state");
        if state.body_taken {
            return Ok(None);
        }
        state.body_taken = true;
        let Some(answer) = state.current.as_ref() else {
            return Ok(None);
        };
        if answer.fail_body {
            return Err(CapabilityError::Io("body read broke off".to_string()));
        }
        Ok(Some(answer.body.clone()))
    }
    fn net_response_headers(&self, _handle: u32) -> Result<Vec<(String, String)>, CapabilityError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(CapabilityError::NotFound("response is closed".to_string()));
        }
        Ok(self
            .state
            .lock()
            .expect("state")
            .current
            .as_ref()
            .and_then(|answer| answer.retry_after)
            .map(|value| vec![("retry-after".to_string(), value.to_string())])
            .unwrap_or_default())
    }
    fn net_close_response(&self, _handle: u32) -> Result<(), CapabilityError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn credentials_get(&self, _key: &str) -> Option<String> {
        None
    }
    fn credentials_set(&self, _key: &str, _value: &str) -> Result<(), CapabilityError> {
        Ok(())
    }
    fn credentials_delete(&self, _key: &str) -> Result<(), CapabilityError> {
        Ok(())
    }
}

/// A provider that opens `ResponseStreamDriver` on the scripted capability and
/// maps its AttemptFailure to the core's ProviderError, the way Codex/Grok do.
struct ResponsesProvider {
    cap: Arc<Cap>,
}

impl Provider for ResponsesProvider {
    fn name(&self) -> &str {
        "codex-cap"
    }
    fn list_models(&self) -> Vec<lca_protocol::ModelInfo> {
        Vec::new()
    }
    fn stream(
        &self,
        _request: CompletionRequest,
        tx: EventSender,
    ) -> BoxFuture<Result<(), ProviderError>> {
        let cap = Arc::clone(&self.cap);
        Box::pin(async move {
            let mut driver =
                ResponseStreamDriver::open(&*cap, "https://mock/responses", &[], b"{}").map_err(
                    |attempt| {
                        ProviderError::new(
                            attempt.failure.message,
                            attempt.failure.class,
                            attempt.failure.retryable,
                        )
                    },
                )?;
            while let Some(event) = driver.next_event() {
                let event = event.map_err(|failure| {
                    ProviderError::new(failure.message, failure.class, failure.retryable)
                })?;
                let _ = tx.send(event).await;
            }
            Ok(())
        })
    }
}

#[derive(Default)]
struct Sink(Vec<TurnEvent>);

impl TurnSink for Sink {
    fn on_event(&mut self, event: TurnEvent) {
        self.0.push(event);
    }
}

struct Deny;
impl PermissionPrompt for Deny {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Denied
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

// Verifies: gh #750 - a rate-limited Responses turn waits the server's 1 s
// (one RetryScheduled with delay_ms 1000) and then succeeds.
#[tokio::test]
async fn a_rate_limited_codex_turn_waits_for_the_servers_delay() {
    let cap = Arc::new(Cap::new(vec![
        Answer {
            status: 429,
            retry_after: Some("1"),
            body: br#"{"error":{"message":"rate limited"}}"#.to_vec(),
            fail_body: false,
        },
        Answer {
            status: 200,
            retry_after: None,
            body: b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"done\"}\n\n"
                .to_vec(),
            fail_body: false,
        },
    ]));
    let provider = ResponsesProvider {
        cap: Arc::clone(&cap),
    };
    let root = lca_testkit::scratch_path("reg750-codex-turn");
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = SessionStore::new(root.join("data"));
    let session = store.create_session(&project, "test").expect("session");
    let mut tools = lca_tools::ToolExecutor::new(
        Arc::new(lca_tools::NativeOps::default()),
        project.clone(),
        project.clone(),
        65536,
        Some(Duration::from_secs(30)),
    );
    let grants = Arc::new(Mutex::new(GrantStore::empty()));
    let config = AgentConfig {
        provider: "codex-cap".to_string(),
        model: "m".to_string(),
        retry_limit: 3,
        retry_base_delay: Duration::ZERO,
        max_iterations: 5,
        ..AgentConfig::default()
    };
    let mut sink = Sink::default();
    let mut prompt = Deny;
    let mut agent = Agent::new(
        &store,
        &session,
        &provider,
        &mut tools,
        grants,
        &mut prompt,
        None,
        config,
    );
    let outcome = agent.run_turn("hi", &mut sink, &CancelFlag::new()).await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    let delays: Vec<u64> = sink
        .0
        .iter()
        .filter_map(|event| match event {
            TurnEvent::RetryScheduled { delay_ms, .. } => Some(*delay_ms),
            _ => None,
        })
        .collect();
    assert_eq!(delays, vec![1000], "one retry waited the server's second");
    let text: String = sink
        .0
        .iter()
        .filter_map(|event| match event {
            TurnEvent::TextDelta(delta) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "done");
}

// Verifies: gh #750 - a broken body read keeps the status and the delay, and
// closes the failed answer once.
#[test]
fn a_broken_error_body_keeps_the_status_and_the_delay() {
    let cap = Cap::new(vec![Answer {
        status: 429,
        retry_after: Some("7"),
        body: Vec::new(),
        fail_body: true,
    }]);
    let attempt = match ResponseStreamDriver::open(&cap, "https://mock/responses", &[], b"{}") {
        Err(attempt) => attempt,
        Ok(_) => panic!("a 429 must surface"),
    };
    assert_eq!(attempt.status, Some(429));
    assert!(
        attempt.failure.message.ends_with("retry-after: 7"),
        "{}",
        attempt.failure.message
    );
    assert_eq!(cap.closes(), 1, "the failed answer was closed exactly once");
}

// Verifies: gh #750 - a Responses frame that is not JSON is reported with its
// start, and no second error is added at end of stream.
#[test]
fn a_responses_frame_that_is_not_json_is_reported() {
    let cap = Cap::new(vec![Answer {
        status: 200,
        retry_after: None,
        body: b"data: {not json}\n\n".to_vec(),
        fail_body: false,
    }]);
    let mut driver = ResponseStreamDriver::open(&cap, "https://mock/responses", &[], b"{}")
        .expect("a 200 opens");
    let mut events = Vec::new();
    while let Some(event) = driver.next_event() {
        events.push(event.expect("the driver reports an event, not a stream failure"));
    }
    let errors: Vec<&StreamEvent> = events
        .iter()
        .filter(|event| matches!(event, StreamEvent::Error { .. }))
        .collect();
    assert_eq!(errors.len(), 1, "exactly one error event: {events:?}");
    let StreamEvent::Error { message, .. } = errors[0] else {
        unreachable!();
    };
    assert!(message.contains("{not json}"), "{message}");
    drop(driver);
    assert_eq!(cap.closes(), 1, "dropping the driver closed once");
    // Referenced to keep the imported failure type visible to the compiler.
    let _: Option<StreamFailure> = None;
}
