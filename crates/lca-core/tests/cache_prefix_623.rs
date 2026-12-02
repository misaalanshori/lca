//! The cache claim is a claim on what the provider **accepted** (gh #623,
//! FR-CACHE-5).
//!
//! `sent_stable` records the fingerprints of the last request's messages so the
//! next assembly can narrow its stable boundary against them. It used to be
//! written while the request was being assembled - before the provider had seen
//! a byte - so a call that failed (a 429, a refused connection) told the next
//! turn that its prefix was already sent. The claim is now staged at assembly
//! and committed only when the provider answers (any event, or a clean stream
//! end), and discarded otherwise.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;
use lca_core::TurnStatus;
use lca_protocol::{CompletionRequest, ModelInfo, StreamEvent, Usage};
use lca_provider::{BoxFuture, EventSender, Provider, ProviderError};
use lca_testkit::{FakeProvider, fake_usage};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A provider whose **first** call fails before any event - the shape a 429 or
/// a refused connection has on the wire (the request never reached the model, so
/// nothing was read), which `FakeProvider` cannot express because its failures
/// are in-stream error frames.
struct RefusesFirst {
    calls: AtomicUsize,
}

impl Provider for RefusesFirst {
    fn name(&self) -> &str {
        "refusing"
    }
    fn list_models(&self) -> Vec<ModelInfo> {
        Vec::new()
    }
    fn stream(
        &self,
        _request: CompletionRequest,
        tx: EventSender,
    ) -> BoxFuture<Result<(), ProviderError>> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if call == 0 {
                return Err(ProviderError::new(
                    "provider returned HTTP 429: slow down",
                    "rate-limit",
                    false,
                ));
            }
            let _ = tx
                .send(StreamEvent::TextDelta {
                    delta: "the answer".to_string(),
                })
                .await;
            let _ = tx
                .send(StreamEvent::Usage {
                    usage: Usage::default(),
                })
                .await;
            Ok(())
        })
    }
}

fn claimed(h: &Harness) -> Option<Vec<String>> {
    h.config.sent_stable.lock().expect("lock").clone()
}

/// One turn against `provider`, reusing the harness's store/session/grants.
async fn run_one(
    h: &Harness,
    provider: &dyn Provider,
    input: &str,
    sink: &mut CollectingSink,
    prompt: &mut Prompt,
) -> lca_core::TurnOutcome {
    let mut tools = lca_tools::ToolExecutor::new(
        std::sync::Arc::new(lca_tools::NativeOps::default()),
        h.project.clone(),
        h.project.clone(),
        65536,
        Some(std::time::Duration::from_secs(30)),
    );
    let mut agent = lca_core::Agent::new(
        &h.store,
        &h.session,
        provider,
        &mut tools,
        h.grants.clone(),
        prompt,
        None,
        h.config.clone(),
    );
    agent
        .run_turn(input, sink, &lca_tools::CancelFlag::new())
        .await
}

// Verifies: gh #623 §3 - **a failed request does not advance the stable
// prefix**, and the next successful one does. The first turn's only attempt
// fails before any delta (a 429), so nothing was sent; the claim must stay
// empty, and the following turn must be free to claim what it actually sent.
#[tokio::test]
async fn a_failed_request_does_not_advance_the_stable_prefix() {
    let mut config = default_config();
    // Zero retries: the turn fails on the first attempt, which is the shape
    // "the provider never read it".
    config.retry_limit = 0;
    // The harness supplies the store, session and grants; this row drives its
    // own provider (the harness's scripted one cannot fail before a byte).
    let h = harness(
        "cache-623-failed",
        FakeProvider::builder().build(),
        config.clone(),
    );
    let provider = RefusesFirst {
        calls: AtomicUsize::new(0),
    };
    assert_eq!(claimed(&h), None, "nothing claimed before any request");

    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let failed = run_one(&h, &provider, "first", &mut sink, &mut prompt).await;
    assert_eq!(failed.status, TurnStatus::Error, "{failed:?}");
    assert_eq!(
        claimed(&h),
        None,
        "a request the provider never accepted claims nothing"
    );

    let ok = run_one(&h, &provider, "second", &mut sink, &mut prompt).await;
    assert_eq!(ok.status, TurnStatus::Ok, "{ok:?}");
    let fingerprints = claimed(&h).expect("the accepted request advanced the claim");
    assert!(!fingerprints.is_empty(), "and it names what was sent");
    assert!(
        fingerprints.iter().any(|line| line.contains("second")),
        "the claim covers this turn's user message: {fingerprints:?}"
    );
}

// Verifies: gh #623 §3's other branch - **a request the provider read is
// claimed even when the stream failed.** A stream that committed text and then
// broke was accepted (the prompt was processed and billed), so the prefix is a
// real claim; only a request that never arrived is discarded.
#[tokio::test]
async fn a_request_the_provider_read_is_claimed_even_when_its_stream_failed() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("half an answer ")
                .error("upstream reset", true)
                .usage(fake_usage(20, 5, 0, 0))
        })
        .build();
    let mut h = harness("cache-623-accepted", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let outcome = turn(&mut h, "go", &mut sink, &mut prompt).await;
    assert_eq!(outcome.status, TurnStatus::Error, "the turn still fails");
    assert!(
        claimed(&h).is_some(),
        "but the prompt the provider read is claimed"
    );
}

// Verifies: gh #623 §3 - a **retried** request commits on the attempt that was
// accepted, not on the first one. Attempt 0 fails before any byte; attempt 1
// answers. The claim must exist afterwards, and it must be attempt 1's (which
// carries the same bytes).
#[tokio::test]
async fn a_retry_commits_the_attempt_the_provider_accepted() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.error("connection refused", true)
                .usage(fake_usage(0, 0, 0, 0))
        })
        .turn(|t| t.text("second attempt").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("cache-623-retry", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let outcome = turn(&mut h, "go", &mut sink, &mut prompt).await;
    assert_eq!(outcome.status, TurnStatus::Ok);
    assert_eq!(h.provider.call_count(), 2, "the retry ran");
    assert!(
        claimed(&h).is_some(),
        "the attempt the provider answered commits the claim"
    );
}
