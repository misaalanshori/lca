//! Gh #689: the `--mode json` event envelope lives in `lca-protocol`, and the
//! rows match the golden stream byte for byte.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_protocol::envelope::{
    EnvelopeContext, queue_flushed_json, queue_queued_json, session_start_json, stop_reason_name,
    turn_event_json, turn_outcome_json,
};
use lca_protocol::{StopReason, SubmitMode, TurnEvent, TurnOutcome, TurnStatus, Usage};

/// An exhaustive match gives every [`TurnEvent`] variant its own index, so a
/// new variant fails to compile here as well as in the envelope.
fn variant_index(event: &TurnEvent) -> usize {
    match event {
        TurnEvent::TurnStarted => 0,
        TurnEvent::MessageStarted { .. } => 1,
        TurnEvent::MessageEnded { .. } => 2,
        TurnEvent::TextDelta(_) => 3,
        TurnEvent::ReasoningDelta(_) => 4,
        TurnEvent::AssistantText(_) => 5,
        TurnEvent::Usage(_) => 6,
        TurnEvent::ToolStarted(_) => 7,
        TurnEvent::ToolFinished(_) => 8,
        TurnEvent::ToolOutputChunk { .. } => 9,
        TurnEvent::ToolPreview { .. } => 18,
        TurnEvent::ToolArgsDelta { .. } => 19,
        TurnEvent::RetryScheduled { .. } => 10,
        TurnEvent::RetryFinished { .. } => 11,
        TurnEvent::CompactionStarted { .. } => 12,
        TurnEvent::CompactionEnded { .. } => 13,
        TurnEvent::Error { .. } => 14,
        TurnEvent::ExtensionEvent { .. } => 15,
        TurnEvent::TurnEnded { .. } => 16,
        TurnEvent::UserInjected { .. } => 17,
    }
}

// Verifies: gh #689 + gh #392 - every documented event produces at least one row;
// the interface-only preview/argument-stream events produce none.
#[test]
fn every_turn_event_produces_the_documented_rows() {
    let events = lca_testkit::every_turn_event();
    let mut seen = [false; 20];
    for event in &events {
        let rows = turn_event_json(event, EnvelopeContext::default());
        let interface_only = matches!(
            event,
            TurnEvent::ToolPreview { .. } | TurnEvent::ToolArgsDelta { .. }
        );
        if interface_only {
            assert!(
                rows.is_empty(),
                "an interface-only event emits no headless row: {event:?} -> {rows:?}"
            );
        } else {
            assert!(
                !rows.is_empty(),
                "an event always produces a row: {event:?}"
            );
        }
        assert!(
            rows.iter()
                .all(|row| row.get("type").and_then(|t| t.as_str()).is_some()),
            "every stream row names its type: {rows:?}"
        );
        seen[variant_index(event)] = true;
    }
    assert!(
        seen.iter().all(|seen| *seen),
        "every TurnEvent variant appears in the golden list: {seen:?}"
    );
}

// Verifies: gh #689 - the rows produced by `lca-protocol` alone are the exact
// bytes the pre-move sink wrote to stdout.
#[test]
fn the_rows_match_the_golden_stream() {
    let mut bytes = String::new();
    for row in [
        session_start_json("session-1"),
        queue_queued_json(SubmitMode::Steer),
        queue_flushed_json("steer", "text"),
    ] {
        bytes.push_str(&format!("{row}\n"));
    }
    for truncated_session in [false, true] {
        let context = EnvelopeContext { truncated_session };
        for event in lca_testkit::every_turn_event() {
            for row in turn_event_json(&event, context) {
                bytes.push_str(&format!("{row}\n"));
            }
        }
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/golden/headless-envelope.jsonl");
    let expected =
        std::fs::read_to_string(&path).expect("tests/golden/headless-envelope.jsonl is committed");
    assert_eq!(bytes, expected, "the envelope rows match the golden bytes");
}

// Verifies: gh #689 - `RetryScheduled` is one event and two documented rows:
// the compatibility `error` row first, then `retry-scheduled`.
#[test]
fn a_scheduled_retry_produces_an_error_row_and_then_its_own() {
    let event = TurnEvent::RetryScheduled {
        attempt: 2,
        max: 4,
        delay_ms: 1500,
        error: "rate limited".to_string(),
    };
    let rows = turn_event_json(&event, EnvelopeContext::default());
    assert_eq!(
        rows,
        vec![
            serde_json::json!({
                "type": "error",
                "message": "retry 2/4: rate limited",
                "class": "transport",
                "retryable": true,
            }),
            serde_json::json!({
                "type": "retry-scheduled",
                "attempt": 2,
                "max_attempts": 4,
                "delay_ms": 1500,
                "error": "rate limited",
            }),
        ]
    );
}

// Verifies: gh #689 - the truncation flag is the caller's context, carried on
// the `turn-end` row.
#[test]
fn a_turn_end_reports_the_truncation_it_was_told_about() {
    let event = TurnEvent::TurnEnded {
        status: TurnStatus::Ok,
        stop_reason: StopReason::Stop,
    };
    let untruncated = turn_event_json(
        &event,
        EnvelopeContext {
            truncated_session: false,
        },
    );
    let truncated = turn_event_json(
        &event,
        EnvelopeContext {
            truncated_session: true,
        },
    );
    assert_eq!(
        untruncated,
        vec![serde_json::json!({
            "type": "turn-end",
            "status": "ok",
            "stop_reason": "stop",
            "truncated_session": false,
        })]
    );
    assert_eq!(
        truncated,
        vec![serde_json::json!({
            "type": "turn-end",
            "status": "ok",
            "stop_reason": "stop",
            "truncated_session": true,
        })]
    );
}

// Verifies: gh #689 - a turn outcome carries its error, class and the same six
// usage fields as the `usage` row; it is not a stream row, so it has no type.
#[test]
fn a_turn_outcome_carries_its_error_class_and_usage() {
    let outcome = TurnOutcome {
        status: TurnStatus::Error,
        stop_reason: StopReason::Error,
        usage: Usage {
            input: 11,
            output: 22,
            cache_read: 33,
            cache_write: 44,
            cache_write_1h: 55,
            cost: 0.75,
            cost_input: 0.5,
            cost_cache_read: 0.1,
            cost_cache_write: 0.15,
            extras: [("note".to_string(), "kept out".to_string())].into(),
        },
        error: Some("provider failed".to_string()),
        error_class: Some("transport".to_string()),
    };
    assert_eq!(
        turn_outcome_json(&outcome),
        serde_json::json!({
            "status": "error",
            "stop_reason": "error",
            "error": "provider failed",
            "error_class": "transport",
            "usage": {
                "input": 11,
                "output": 22,
                "cache_read": 33,
                "cache_write": 44,
                "cache_write_1h": 55,
                "cost": 0.75,
            },
        })
    );
    assert!(turn_outcome_json(&outcome).get("type").is_none());
}

// Verifies: gh #689 - the `usage` row carries the six documented fields and
// none of the cost split or extras.
#[test]
fn a_usage_row_carries_the_six_documented_fields() {
    let event = TurnEvent::Usage(Usage {
        input: 1,
        output: 2,
        cache_read: 3,
        cache_write: 4,
        cache_write_1h: 5,
        cost: 0.5,
        cost_input: 0.2,
        cost_cache_read: 0.1,
        cost_cache_write: 0.2,
        extras: [("note".to_string(), "kept out".to_string())].into(),
    });
    assert_eq!(
        turn_event_json(&event, EnvelopeContext::default()),
        vec![serde_json::json!({
            "type": "usage",
            "input": 1,
            "output": 2,
            "cache_read": 3,
            "cache_write": 4,
            "cache_write_1h": 5,
            "cost": 0.5,
        })]
    );
}

// Verifies: gh #689 - every stop reason has its documented wire name.
#[test]
fn every_stop_reason_has_its_documented_name() {
    assert_eq!(stop_reason_name(StopReason::Stop), "stop");
    assert_eq!(
        stop_reason_name(StopReason::IterationLimit),
        "iteration-limit"
    );
    assert_eq!(stop_reason_name(StopReason::Cancelled), "cancelled");
    assert_eq!(stop_reason_name(StopReason::Error), "error");
    assert_eq!(stop_reason_name(StopReason::Length), "length");
}
