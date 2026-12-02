//! The turn's framing contract, pinned from the outside (gh #621).
//!
//! `docs/headless.md` promises every host four pairs: `turn-start`/`turn-end`,
//! `message-start`/`message-end`, `tool-call`/`tool-result`,
//! `retry-scheduled`/`retry-end`. These rows drive real turns through the loop
//! and read the sink, because the contract belongs to the consumer: a pair that
//! is opened and never closed is a hang, and text from two attempts appended to
//! one message is a corrupted answer.
//!
//! The rows also pin the three decisions the fix rests on:
//!
//! * a stream that has **committed** (emitted a delta) is not retried;
//! * what a failed or cancelled attempt **billed** reaches the outcome and the
//!   `usage` row;
//! * a steer that arrives while the turn runs is delivered **by that turn**,
//!   including when it arrives during a tool-less round.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use std::sync::Arc;
use std::time::Duration;

use common::hooks::RejectingTransform;
use common::*;
use lca_core::{TurnEvent, TurnStatus};
use lca_permissions::Decision;
use lca_protocol::{QueueMode, Record, StopReason, SubmitMode, Usage};
use lca_session::ViewMode;
use lca_testkit::{FakeProvider, fake_usage};
use lca_tools::CancelFlag;

/// Every `TurnEvent` the sink saw, in order.
fn events(sink: &CollectingSink) -> Vec<TurnEvent> {
    sink.events.clone()
}

fn deltas(sink: &CollectingSink) -> String {
    sink.texts()
}

fn count(sink: &CollectingSink, want: impl Fn(&TurnEvent) -> bool) -> usize {
    sink.events.iter().filter(|event| want(event)).count()
}

fn started_assistant(sink: &CollectingSink) -> usize {
    count(
        sink,
        |event| matches!(event, TurnEvent::MessageStarted { role } if *role == "assistant"),
    )
}

fn ended_assistant(sink: &CollectingSink) -> usize {
    count(
        sink,
        |event| matches!(event, TurnEvent::MessageEnded { role } if *role == "assistant"),
    )
}

/// The pairing audit: every start in the stream has exactly one end, in order,
/// and the turn's own pair brackets the rest.
///
/// A table over the sequences real turns emit, not over generated events: a
/// generator would only test this auditor, while the defect was in what the loop
/// emitted. Each scenario below calls it, and
/// [`every_emitted_pair_is_closed`] runs the whole table through it once more so
/// the invariant has its own row.
fn pairing_violations(events: &[TurnEvent]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut turns = 0i32;
    let mut open_message: Option<&'static str> = None;
    let mut open_tools: Vec<String> = Vec::new();
    let mut open_retry = false;
    for (index, event) in events.iter().enumerate() {
        match event {
            TurnEvent::TurnStarted => {
                turns += 1;
                if turns != 1 {
                    problems.push(format!("{index}: a second turn-start"));
                }
            }
            TurnEvent::TurnEnded { .. } => {
                turns -= 1;
                if let Some(role) = open_message {
                    problems.push(format!("{index}: turn-end with an open {role} message"));
                }
                if let Some(call) = open_tools.first() {
                    problems.push(format!("{index}: turn-end with tool {call} open"));
                }
                if open_retry {
                    problems.push(format!("{index}: turn-end with a retry open"));
                }
            }
            TurnEvent::MessageStarted { role } => {
                if let Some(open) = open_message {
                    problems.push(format!(
                        "{index}: message-start({role}) while message({open}) is open"
                    ));
                }
                open_message = Some(role);
            }
            TurnEvent::MessageEnded { role } => match open_message {
                Some(open) if open == *role => open_message = None,
                Some(open) => problems.push(format!(
                    "{index}: message-end({role}) closes message({open})"
                )),
                None => problems.push(format!("{index}: message-end({role}) with none open")),
            },
            TurnEvent::ToolStarted(call) => open_tools.push(call.call_id.clone()),
            TurnEvent::ToolFinished(result) => {
                if let Some(position) = open_tools
                    .iter()
                    .position(|call_id| *call_id == result.call_id)
                {
                    open_tools.remove(position);
                } else {
                    problems.push(format!(
                        "{index}: tool-end({}) with no start",
                        result.call_id
                    ));
                }
            }
            TurnEvent::RetryScheduled { .. } => {
                if open_retry {
                    problems.push(format!("{index}: two retries open"));
                }
                open_retry = true;
            }
            TurnEvent::RetryFinished { .. } => {
                if !open_retry {
                    problems.push(format!("{index}: retry-end with none open"));
                }
                open_retry = false;
            }
            _ => {}
        }
    }
    if turns != 0 {
        problems.push(format!("the turn is left {} open", turns));
    }
    problems
}

// Verifies: gh #621 §1 - **a turn that fails before its first round still
// pairs `turn-start` with `turn-end`.** The pre-round failures are the
// prologue's: a rejected context transform ends the turn with no provider call
// at all, after `TurnStarted` and the user message. Fourteen `fail()` exits
// used to emit the start and no end, so a `--mode json` client waited forever.
#[tokio::test]
async fn a_turn_that_fails_before_its_first_round_still_pairs_turn_start_and_end() {
    let mut registry = lca_core::ExtensionRegistry::new();
    registry.register(Arc::new(RejectingTransform::new(
        "the property refused this request",
    )));
    let provider = FakeProvider::builder().build();
    let mut h = common::hooks::harness("frame-pre-round", provider, registry);
    let mut sink = CollectingSink::default();
    let outcome = common::hooks::turn(&mut h, "hello", &mut sink).await;

    assert_eq!(outcome.status, TurnStatus::Error, "the turn failed");
    assert_eq!(
        h.provider.call_count(),
        0,
        "and no provider call ever happened"
    );
    assert_eq!(
        count(&sink, |e| matches!(e, TurnEvent::TurnStarted)),
        1,
        "one turn-start"
    );
    let ends: Vec<&TurnEvent> = sink
        .events
        .iter()
        .filter(|e| matches!(e, TurnEvent::TurnEnded { .. }))
        .collect();
    assert_eq!(ends.len(), 1, "exactly one turn-end");
    match ends[0] {
        TurnEvent::TurnEnded {
            status,
            stop_reason,
        } => {
            assert_eq!(*status, TurnStatus::Error);
            assert_eq!(*stop_reason, StopReason::Error);
        }
        other => panic!("not a turn-end: {other:?}"),
    }
    assert!(
        sink.events
            .iter()
            .any(|e| matches!(e, TurnEvent::Error { message, .. } if message.contains("refused"))),
        "the reason reaches the consumer before the end"
    );
    assert_eq!(pairing_violations(&events(&sink)), Vec::<String>::new());
}

// Verifies: gh #621 §1 - a denied tool call pairs `tool-call` with
// `tool-result`. The denial itself is not a failure (the turn goes on), but the
// *card* the start opens has to settle, or a transcript shows a call that is
// still running forever.
#[tokio::test]
async fn a_denied_tool_call_pairs_started_and_finished() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("write", "{\"path\":\".env\",\"content\":\"x\"}")
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("understood").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("frame-denied", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![Decision::Denied],
        asked: vec![],
    };
    let outcome = turn(&mut h, "write it", &mut sink, &mut prompt).await;

    assert_eq!(outcome.status, TurnStatus::Ok, "a denial is not a failure");
    assert_eq!(
        count(&sink, |e| matches!(e, TurnEvent::ToolStarted(_))),
        1,
        "the call was started"
    );
    match sink
        .events
        .iter()
        .find(|e| matches!(e, TurnEvent::ToolFinished(_)))
    {
        Some(TurnEvent::ToolFinished(result)) => {
            assert_eq!(result.status, lca_protocol::ToolResultStatus::Denied);
            assert_eq!(result.call_id, "call-0", "the same call's id");
        }
        other => panic!("expected one tool-result, saw {other:?}"),
    }
    assert_eq!(pairing_violations(&events(&sink)), Vec::<String>::new());
}

// Verifies: gh #621 §1 - a retry pairs `retry-scheduled` with `retry-end`.
// The exhausted case is the one that used to emit only the start.
#[tokio::test]
async fn a_retry_pairs_scheduled_and_finished() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.error("connection reset by peer", true)
                .usage(fake_usage(0, 0, 0, 0))
        })
        .turn(|t| {
            t.error("connection reset by peer", true)
                .usage(fake_usage(0, 0, 0, 0))
        })
        .build();
    let mut config = default_config();
    config.retry_limit = 1;
    let mut h = harness("frame-retry-exhausted", provider, config);
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let outcome = turn(&mut h, "go", &mut sink, &mut prompt).await;

    assert_eq!(outcome.status, TurnStatus::Error);
    assert_eq!(
        count(&sink, |e| matches!(e, TurnEvent::RetryScheduled { .. })),
        1,
        "one retry was scheduled"
    );
    assert_eq!(
        count(&sink, |e| matches!(e, TurnEvent::RetryFinished { .. })),
        1,
        "and it finished"
    );
    assert!(
        sink.events
            .iter()
            .any(|e| matches!(e, TurnEvent::RetryFinished { success: false })),
        "as a failure, which is what happened"
    );
    assert_eq!(pairing_violations(&events(&sink)), Vec::<String>::new());
}

// Verifies: gh #621 §1 - a retry cancelled **during its backoff** still closes
// its pair before the turn's end. The old code returned `Cancelled` from the
// sleep and the `retry-end` never came.
#[tokio::test]
async fn a_retry_cancelled_in_its_backoff_still_pairs() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.error("rate limited", true)
                .usage_event(fake_usage(7, 0, 0, 0))
                .usage(fake_usage(0, 0, 0, 0))
        })
        .build();
    let mut config = default_config();
    config.retry_limit = 3;
    config.retry_base_delay = Duration::from_millis(600);
    let mut h = harness("frame-retry-cancel", provider, config);
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let cancel = CancelFlag::new();
    let flag = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        flag.cancel();
    });
    let mut agent = lca_core::Agent::new(
        &h.store,
        &h.session,
        h.provider.as_ref(),
        &mut h.tools,
        h.grants.clone(),
        &mut prompt,
        None,
        h.config.clone(),
    );
    let outcome = agent.run_turn("go", &mut sink, &cancel).await;
    canceller.join().expect("canceller");

    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    let positions: Vec<usize> = sink
        .events
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            matches!(
                e,
                TurnEvent::RetryScheduled { .. } | TurnEvent::RetryFinished { .. }
            )
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(positions.len(), 2, "the retry opened and closed once");
    assert!(
        positions[0] < positions[1],
        "and in order: scheduled then finished"
    );
    // The retry closes **itself**, before the turn reports what the failed
    // attempt billed: a closer that waited for the turn's end would put the
    // `usage` row first, and a consumer reading the backoff would see the turn's
    // numbers before it knew the retry was over.
    let usage_at = sink
        .events
        .iter()
        .position(|e| matches!(e, TurnEvent::Usage(_)))
        .expect("the cancelled attempt's billed usage is reported");
    assert!(
        positions[1] < usage_at,
        "retry-end ({}) comes before the usage row ({usage_at})",
        positions[1]
    );
    assert_eq!(pairing_violations(&events(&sink)), Vec::<String>::new());
}

// Verifies: gh #621 §2 - **a stream that fails after its first delta is not
// retried.** It cannot be: the consumer has painted the partial answer, and a
// second attempt's `MessageStarted` + deltas would either duplicate the text or
// interleave two answers. The turn ends with the transport error and the error
// says why no retry happened.
#[tokio::test]
async fn a_stream_that_fails_after_its_first_delta_is_not_retried() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("Hello ")
                .error("connection reset by peer", true)
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("second attempt").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("frame-committed", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let outcome = turn(&mut h, "go", &mut sink, &mut prompt).await;

    assert_eq!(
        h.provider.call_count(),
        1,
        "one attempt, no retry after the text was painted"
    );
    assert_eq!(deltas(&sink), "Hello ", "the partial text, once");
    assert_eq!(started_assistant(&sink), 1, "exactly one message-start");
    assert_eq!(ended_assistant(&sink), 1, "and exactly one message-end");
    assert_eq!(outcome.status, TurnStatus::Error);
    assert_eq!(outcome.stop_reason, StopReason::Error);
    let error = outcome.error.as_deref().unwrap_or_default();
    assert!(
        error.contains("already started streaming"),
        "the copy tells the user why it was not retried: {error}"
    );
    assert_eq!(pairing_violations(&events(&sink)), Vec::<String>::new());
}

// Verifies: gh #621 §2's anti-regression - a **pre**-commit failure still
// retries. The rule is "committed", not "failed once": a connection that never
// delivered a delta costs the consumer nothing to reopen, and FR-CORE-6's retry
// is the whole point of the backoff.
#[tokio::test]
async fn a_failure_before_the_first_delta_still_retries() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.error("connection refused", true)
                .usage(fake_usage(0, 0, 0, 0))
        })
        .turn(|t| t.text("the answer").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("frame-pre-commit", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let outcome = turn(&mut h, "go", &mut sink, &mut prompt).await;

    assert_eq!(outcome.status, TurnStatus::Ok);
    assert_eq!(h.provider.call_count(), 2, "the retry ran");
    assert_eq!(
        deltas(&sink),
        "the answer",
        "only the successful attempt's text"
    );
    assert_eq!(
        started_assistant(&sink),
        1,
        "one message per call, not one per attempt"
    );
    assert_eq!(ended_assistant(&sink), 1);
    assert!(
        sink.events
            .iter()
            .any(|e| matches!(e, TurnEvent::RetryFinished { success: true })),
        "the retry that worked says so"
    );
    assert_eq!(pairing_violations(&events(&sink)), Vec::<String>::new());
}

// Verifies: gh #621 §3 - **a turn that fails after billing still reports its
// usage.** The provider reported tokens, then failed; those tokens were bought.
// The `usage` row and the outcome both carry them (FR-CORE-8).
#[tokio::test]
async fn a_turn_that_fails_after_billing_still_reports_its_usage() {
    let billed = Usage {
        input: 1_200,
        output: 40,
        cache_read: 900,
        cache_write: 0,
        cache_write_1h: 0,
        cost: 0.25,
        cost_input: 0.06,
        cost_cache_read: 0.04,
        cost_cache_write: 0.0,
        extras: Default::default(),
    };
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("partial")
                .usage_event(billed.clone())
                .error("the model was cut off", false)
                .usage(fake_usage(0, 0, 0, 0))
        })
        .build();
    let mut h = harness("frame-billed", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let outcome = turn(&mut h, "go", &mut sink, &mut prompt).await;

    assert_eq!(outcome.status, TurnStatus::Error);
    assert_eq!(
        outcome.usage.input, billed.input,
        "the outcome keeps what the provider billed"
    );
    assert_eq!(outcome.usage.output, billed.output);
    assert_eq!(outcome.usage.cache_read, billed.cache_read);
    assert!((outcome.usage.cost - billed.cost).abs() < f64::EPSILON);
    assert!(
        sink.events.iter().any(|event| matches!(
            event,
            TurnEvent::Usage(reported)
                if reported.input == billed.input && reported.output == billed.output
        )),
        "and the stream says so before its own end"
    );
    assert_eq!(pairing_violations(&events(&sink)), Vec::<String>::new());
}

// Verifies: gh #621 (INV-4) - the turn's **cost breakdown** accumulates like
// its token counters. `cost` alone used to move, so `cost_input`,
// `cost_cache_read` and `cost_cache_write` stayed 0.0 and the cache-waste
// attribution divided by a dollar figure that was always zero (ADR-0017).
#[tokio::test]
async fn a_turns_cost_breakdown_sums_its_rounds() {
    let per_round = |cost_input: f64, cost_cache_read: f64| Usage {
        cost: cost_input + cost_cache_read,
        cost_input,
        cost_cache_read,
        ..fake_usage(100, 10, 50, 0)
    };
    let provider = FakeProvider::builder()
        .turn({
            let usage = per_round(0.5, 0.25);
            move |t| {
                t.tool_call("read", "{\"path\":\"inside.txt\"}")
                    .usage(usage.clone())
            }
        })
        .turn({
            let usage = per_round(0.75, 0.5);
            move |t| t.text("done").usage(usage.clone())
        })
        .build();
    let mut h = harness("frame-cost-buckets", provider, default_config());
    // The first round's tool must run without a prompt: a real file inside the
    // workspace is the shape the row needs.
    std::fs::write(h.project.join("inside.txt"), "hello").expect("write");
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let outcome = turn(&mut h, "go", &mut sink, &mut prompt).await;

    assert_eq!(outcome.status, TurnStatus::Ok);
    assert!(
        (outcome.usage.cost_input - 1.25).abs() < 1e-9,
        "{:?}",
        outcome.usage
    );
    assert!(
        (outcome.usage.cost_cache_read - 0.75).abs() < 1e-9,
        "{:?}",
        outcome.usage
    );
    assert!(
        (outcome.usage.cost - 2.0).abs() < 1e-9,
        "{:?}",
        outcome.usage
    );
}

/// Queues a steer and cancels on the round's first delta: both facts happen
/// while the stream is live, with no clock involved.
struct CancelOnFirstDelta {
    inner: CollectingSink,
    steer: lca_protocol::SteerQueue,
    cancel: CancelFlag,
    fired: bool,
}

impl lca_core::TurnSink for CancelOnFirstDelta {
    fn on_event(&mut self, event: TurnEvent) {
        if !self.fired && matches!(event, TurnEvent::TextDelta(_)) {
            self.fired = true;
            self.steer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(lca_protocol::QueuedMessage {
                    text: "steer before cancel".to_string(),
                    mode: SubmitMode::Steer,
                });
            self.cancel.cancel();
        }
        self.inner.on_event(event);
    }
}

/// What the steer rows push, and when: a sink that queues a message the moment
/// the round's assistant text lands, which is the tool-less round's own point.
struct SteeringSink {
    inner: CollectingSink,
    steer: lca_protocol::SteerQueue,
    texts: Vec<String>,
    pushed: usize,
}

impl lca_core::TurnSink for SteeringSink {
    fn on_event(&mut self, event: TurnEvent) {
        if matches!(event, TurnEvent::AssistantText(_))
            && let Some(text) = self.texts.get(self.pushed).cloned()
        {
            self.steer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(lca_protocol::QueuedMessage {
                    text,
                    mode: SubmitMode::Steer,
                });
            self.pushed += 1;
        }
        self.inner.on_event(event);
    }
}

// Verifies: gh #621 §4 (ADR-0038's INV-3) - **a steer that arrives during a
// tool-less round is delivered by this turn.** The settle point is a boundary;
// it used to end the turn without looking, which stranded the message into the
// next user turn, after that prompt's own record.
#[tokio::test]
async fn a_steer_that_arrives_in_a_tool_less_round_is_delivered_before_the_turn_ends() {
    let provider = FakeProvider::builder()
        .turn(|t| t.text("first answer").usage(fake_usage(10, 5, 0, 0)))
        .turn(|t| t.text("second answer").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("frame-steer-settle", provider, default_config());
    let steer = h.config.steer.clone();
    let mut sink = SteeringSink {
        inner: CollectingSink::default(),
        steer,
        texts: vec!["wait, use the other file".to_string()],
        pushed: 0,
    };
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let mut agent = lca_core::Agent::new(
        &h.store,
        &h.session,
        h.provider.as_ref(),
        &mut h.tools,
        h.grants.clone(),
        &mut prompt,
        None,
        h.config.clone(),
    );
    let outcome = agent.run_turn("go", &mut sink, &CancelFlag::new()).await;

    assert_eq!(outcome.stop_reason, StopReason::Stop);
    assert_eq!(
        h.provider.call_count(),
        2,
        "the steer earned a second model call inside the same turn"
    );
    let requests = h.provider.requests();
    let second: String = requests[1]
        .messages
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            lca_protocol::ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        second.contains("wait, use the other file"),
        "the steer joined the turn's next request: {second}"
    );
    assert_eq!(
        count(&sink.inner, |e| matches!(e, TurnEvent::UserInjected { .. })),
        1,
        "and the interface was told"
    );
    assert_eq!(
        count(&sink.inner, |e| matches!(e, TurnEvent::TurnStarted)),
        1,
        "one turn, not two"
    );
    assert!(
        h.config.steer.lock().expect("lock").is_empty(),
        "the queue is empty: nothing is left for a later turn"
    );
}

// Verifies: gh #621 §4 (the issue's fourth checklist item) - in
// `one-at-a-time` mode with **two** steers queued during a tool-less round,
// *every* steer drains before the turn stops: each settle point continues, the
// drain takes one, and the turn only ends when the queue is empty. The old
// behaviour ended the turn at the first settle and pushed both into turn two.
#[tokio::test]
async fn every_steer_drains_before_the_turn_stops_in_one_at_a_time_mode() {
    let provider = FakeProvider::builder()
        .turn(|t| t.text("first").usage(fake_usage(10, 5, 0, 0)))
        .turn(|t| t.text("second").usage(fake_usage(10, 5, 0, 0)))
        .turn(|t| t.text("third").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut config = default_config();
    config.steering_mode = QueueMode::OneAtATime;
    let mut h = harness("frame-steer-settle-once", provider, config);
    let steer = h.config.steer.clone();
    let mut sink = SteeringSink {
        inner: CollectingSink::default(),
        steer,
        texts: vec!["steer-A".to_string(), "steer-B".to_string()],
        pushed: 0,
    };
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let mut agent = lca_core::Agent::new(
        &h.store,
        &h.session,
        h.provider.as_ref(),
        &mut h.tools,
        h.grants.clone(),
        &mut prompt,
        None,
        h.config.clone(),
    );
    let outcome = agent.run_turn("go", &mut sink, &CancelFlag::new()).await;

    assert_eq!(outcome.stop_reason, StopReason::Stop);
    assert_eq!(
        h.provider.call_count(),
        3,
        "one call per boundary: the round, then one per drained steer"
    );
    assert_eq!(
        count(&sink.inner, |e| matches!(e, TurnEvent::UserInjected { .. })),
        2,
        "both steers were injected into this turn"
    );
    assert_eq!(
        count(&sink.inner, |e| matches!(e, TurnEvent::TurnStarted)),
        1,
        "still one turn"
    );
    assert!(
        h.config.steer.lock().expect("lock").is_empty(),
        "and the queue is empty when the turn stops"
    );
}

// Verifies: gh #621 §4's other half - a steer that arrives **after** the turn
// ended is not lost: it is the next turn's, and the log says it was a steer
// (ADR-0038's marker), so the transcript never reads as the user answering
// themselves inside a turn they did not belong to.
#[tokio::test]
async fn a_steer_that_arrives_after_the_turn_ends_belongs_to_the_next_turn() {
    let provider = FakeProvider::builder()
        .turn(|t| t.text("first").usage(fake_usage(10, 5, 0, 0)))
        .turn(|t| t.text("second").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("frame-steer-late", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let first = turn(&mut h, "go", &mut sink, &mut prompt).await;
    assert_eq!(first.stop_reason, StopReason::Stop);
    assert_eq!(h.provider.call_count(), 1, "the first turn was one call");

    // Queued with no turn running: the interface's own next-turn queue.
    h.config
        .steer
        .lock()
        .expect("lock")
        .push(lca_protocol::QueuedMessage {
            text: "next, please".to_string(),
            mode: SubmitMode::Steer,
        });
    let second = turn(&mut h, "another prompt", &mut sink, &mut prompt).await;
    assert_eq!(second.stop_reason, StopReason::Stop);

    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2, "the second turn made one call");
    let carried = requests[1]
        .messages
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            lca_protocol::ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .any(|text| text.contains("next, please"));
    assert!(carried, "the queued steer reached the second turn");

    let log = h
        .store
        .read_with(&h.session, ViewMode::Display)
        .expect("read")
        .records;
    let queued: Vec<&Record> = log
        .iter()
        .filter(|record| matches!(record, Record::User { queue: Some(marker), .. } if marker == "steer"))
        .collect();
    assert_eq!(queued.len(), 1, "the record says it was a steer");
}

// Verifies: gh #621 §4's exit-path decision - **a cancelled turn does not
// swallow a steer.** Delivering it would mean starting a new round in a turn the
// user just stopped, so it stays queued, and the *interface* returns it to the
// editor (ADR-0038); a headless host's next turn drains it with its marker. The
// row pins that the queue is untouched by the cancel, which is what makes the
// restore possible.
#[tokio::test]
async fn a_cancelled_turn_leaves_a_pending_steer_for_the_next_turn() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("slow ")
                .pause(300)
                .text("answer")
                .usage(fake_usage(10, 5, 0, 0))
        })
        .build();
    let mut h = harness("frame-steer-cancel", provider, default_config());
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    // Queued **while the round streams**, and the cancel fires from the sink on
    // the first delta - not from a timer thread. A timer raced the stream on a
    // slow runner: if the pause elapsed first, the settle point drained the
    // steer into the same turn and a second provider call had no script to
    // answer it (the row then saw `Error`, not `Cancelled`).
    let cancel = CancelFlag::new();
    let mut sink = CancelOnFirstDelta {
        inner: CollectingSink::default(),
        steer: h.config.steer.clone(),
        cancel: cancel.clone(),
        fired: false,
    };
    let mut agent = lca_core::Agent::new(
        &h.store,
        &h.session,
        h.provider.as_ref(),
        &mut h.tools,
        h.grants.clone(),
        &mut prompt,
        None,
        h.config.clone(),
    );
    let outcome = agent.run_turn("go", &mut sink, &cancel).await;

    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    assert_eq!(
        h.config.steer.lock().expect("lock").len(),
        1,
        "the steer is still queued: the cancelled turn neither delivered nor dropped it"
    );
    assert_eq!(pairing_violations(&sink.inner.events), Vec::<String>::new());
}

// Verifies: gh #621 §1 - **the pairing invariant over the whole table.** Each
// scenario above is one real turn; this row runs a representative of every shape
// (ok, pre-round failure, denied call, retry, committed failure, cancel) and
// asserts the audit finds nothing. It is the row that fails when a future edit
// opens a pair on a path none of the shape-specific rows covers.
#[tokio::test]
async fn every_emitted_pair_is_closed() {
    // ok
    let provider = FakeProvider::builder()
        .turn(|t| t.text("fine").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("frame-audit-ok", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    turn(&mut h, "go", &mut sink, &mut prompt).await;
    assert_eq!(
        pairing_violations(&events(&sink)),
        Vec::<String>::new(),
        "ok"
    );

    // pre-round failure
    let mut registry = lca_core::ExtensionRegistry::new();
    registry.register(Arc::new(RejectingTransform::new("no")));
    let mut h = common::hooks::harness(
        "frame-audit-transform",
        FakeProvider::builder().build(),
        registry,
    );
    let mut sink = CollectingSink::default();
    common::hooks::turn(&mut h, "go", &mut sink).await;
    assert_eq!(
        pairing_violations(&events(&sink)),
        Vec::<String>::new(),
        "transform refusal"
    );

    // denied tool + a second round
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("write", "{\"path\":\".env\",\"content\":\"x\"}")
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("ok").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("frame-audit-denied", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![Decision::Denied],
        asked: vec![],
    };
    turn(&mut h, "go", &mut sink, &mut prompt).await;
    assert_eq!(
        pairing_violations(&events(&sink)),
        Vec::<String>::new(),
        "denied tool"
    );

    // retry, committed failure
    let provider = FakeProvider::builder()
        .turn(|t| t.error("reset", true).usage(fake_usage(0, 0, 0, 0)))
        .turn(|t| {
            t.text("half")
                .error("reset again", true)
                .usage(fake_usage(5, 1, 0, 0))
        })
        .build();
    let mut h = harness("frame-audit-retry", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    turn(&mut h, "go", &mut sink, &mut prompt).await;
    assert_eq!(
        pairing_violations(&events(&sink)),
        Vec::<String>::new(),
        "retry then committed failure"
    );

    // cancellation mid-stream
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("slow")
                .pause(300)
                .text("later")
                .usage(fake_usage(10, 5, 0, 0))
        })
        .build();
    let mut h = harness("frame-audit-cancel", provider, default_config());
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };
    let cancel = Arc::new(CancelFlag::new());
    let flag = Arc::clone(&cancel);
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        flag.cancel();
    });
    let mut agent = lca_core::Agent::new(
        &h.store,
        &h.session,
        h.provider.as_ref(),
        &mut h.tools,
        h.grants.clone(),
        &mut prompt,
        None,
        h.config.clone(),
    );
    agent.run_turn("go", &mut sink, cancel.as_ref()).await;
    canceller.join().expect("canceller");
    assert_eq!(
        pairing_violations(&events(&sink)),
        Vec::<String>::new(),
        "cancel"
    );
}
