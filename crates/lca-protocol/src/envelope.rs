//! The `--mode json` event envelope (`docs/headless.md`).
//!
//! One function turns a [`TurnEvent`] into the documented JSON rows, below
//! `lca-cli` so `--mode json`, RPC mode and the web SDK deliver the same
//! stream (gh #689). The rows are the stable contract; deriving `Serialize`
//! on `TurnEvent` would publish a second vocabulary with Rust's names.

use serde_json::{Map, Value, json};

use crate::{StopReason, SubmitMode, TurnEvent, TurnOutcome, Usage};

/// What a row needs that its event does not carry.
#[derive(Debug, Clone, Copy, Default)]
pub struct EnvelopeContext {
    /// The session was loaded with a truncation warning (`turn-end.truncated_session`).
    pub truncated_session: bool,
}

/// Every row one event produces, in emission order. Never empty.
#[deny(clippy::wildcard_enum_match_arm)]
pub fn turn_event_json(event: &TurnEvent, context: EnvelopeContext) -> Vec<Value> {
    match event {
        TurnEvent::TurnStarted => vec![json!({ "type": "turn-start" })],
        TurnEvent::MessageStarted { role } => {
            vec![json!({ "type": "message-start", "role": role })]
        }
        TurnEvent::MessageEnded { role } => {
            vec![json!({ "type": "message-end", "role": role })]
        }
        TurnEvent::TextDelta(delta) => vec![json!({ "type": "text-delta", "delta": delta })],
        TurnEvent::ReasoningDelta(delta) => {
            vec![json!({ "type": "thinking-delta", "delta": delta })]
        }
        TurnEvent::AssistantText(text) => vec![json!({ "type": "text", "content": text })],
        TurnEvent::Usage(usage) => {
            let mut row = json!({ "type": "usage" });
            if let Some(map) = row.as_object_mut() {
                map.extend(usage_fields(usage));
            }
            vec![row]
        }
        TurnEvent::ToolStarted(call) => vec![json!({
            "type": "tool-call",
            "id": call.call_id,
            "call_id": call.call_id,
            "name": call.name,
            "arguments": call.arguments,
            // Gh #77's nesting: the calling tool's id, null for model calls.
            "parent_call_id": call.parent_call_id,
        })],
        TurnEvent::ToolOutputChunk { call_id, chunk } => vec![json!({
            "type": "tool-update",
            "call_id": call_id,
            "chunk": chunk,
        })],
        // Gh #392: the pre-execution preview and argument-stream events are
        // interface-only. They have no documented headless envelope row.
        TurnEvent::ToolPreview { .. } | TurnEvent::ToolArgsDelta { .. } => Vec::new(),
        TurnEvent::ToolFinished(result) => vec![json!({
            "type": "tool-result",
            "id": result.call_id,
            "call_id": result.call_id,
            "status": result.status,
            "content": result.content,
            "truncated": result.truncated,
            "exit_code": result.exit_code,
            "full_output_path": result.full_output_path,
            // Gh #77's bounded record rides the envelope the session log keeps.
            "nested": result.nested.iter().map(|entry| json!({
                "name": entry.name,
                "status": entry.status,
                "content_head": entry.content_head,
            })).collect::<Vec<_>>(),
        })],
        TurnEvent::RetryScheduled {
            attempt,
            max,
            delay_ms,
            error,
        } => vec![
            // The `error` row stays: scripts may match on it, and the headless
            // contract removes nothing.
            json!({
                "type": "error",
                "message": format!("retry {attempt}/{max}: {error}"),
                "class": "transport",
                "retryable": true,
            }),
            json!({
                "type": "retry-scheduled",
                "attempt": attempt,
                "max_attempts": max,
                "delay_ms": delay_ms,
                "error": error,
            }),
        ],
        TurnEvent::RetryFinished { success } => {
            vec![json!({ "type": "retry-end", "success": success })]
        }
        TurnEvent::CompactionStarted { reason } => {
            vec![json!({ "type": "compaction-start", "reason": reason })]
        }
        TurnEvent::CompactionEnded {
            reason, success, ..
        } => vec![json!({
            "type": "compaction-end",
            "reason": reason,
            "success": success,
        })],
        TurnEvent::ExtensionEvent {
            extension,
            event,
            detail,
        } => vec![json!({
            "type": "extension-event",
            "extension": extension,
            "event": event,
            "detail": detail,
        })],
        TurnEvent::UserInjected { text, mode } => vec![queue_flushed_json(mode, text)],
        TurnEvent::Error {
            message,
            class,
            retryable,
        } => vec![json!({
            "type": "error",
            "message": message,
            "class": class,
            "retryable": retryable,
        })],
        TurnEvent::TurnEnded {
            status,
            stop_reason,
        } => vec![json!({
            "type": "turn-end",
            // Gh #149: the turn-end vocabulary is stated once, on the type.
            "status": status.as_str(),
            "stop_reason": stop_reason_name(*stop_reason),
            "truncated_session": context.truncated_session,
        })],
    }
}

/// The `session-start` header row pi's JSON mode opens with.
pub fn session_start_json(id: &str) -> Value {
    json!({ "type": "session-start", "id": id })
}

/// The `queue-queued` accept row (gh #426): the submit mode, never a default.
pub fn queue_queued_json(mode: SubmitMode) -> Value {
    json!({
        "type": "queue-queued",
        "mode": mode.marker(),
    })
}

/// The `queue-flushed` drain row (gh #643).
pub fn queue_flushed_json(mode: &str, text: &str) -> Value {
    json!({
        "type": "queue-flushed",
        "mode": mode,
        "text": text,
    })
}

/// A finished turn, for a host that called `send` and wants the answer (used
/// by #690). Not a stream row: it has no `type`.
pub fn turn_outcome_json(outcome: &TurnOutcome) -> Value {
    let mut row = json!({
        "status": outcome.status.as_str(),
        "stop_reason": stop_reason_name(outcome.stop_reason),
        "error": outcome.error,
        "error_class": outcome.error_class,
    });
    if let Some(map) = row.as_object_mut() {
        map.insert(
            "usage".to_string(),
            Value::Object(usage_fields(&outcome.usage)),
        );
    }
    row
}

/// The six documented usage fields, shared by the `usage` row and a turn
/// outcome (`cost_*` and `extras` are deliberately not emitted).
fn usage_fields(usage: &Usage) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("input".to_string(), json!(usage.input));
    fields.insert("output".to_string(), json!(usage.output));
    fields.insert("cache_read".to_string(), json!(usage.cache_read));
    fields.insert("cache_write".to_string(), json!(usage.cache_write));
    fields.insert("cache_write_1h".to_string(), json!(usage.cache_write_1h));
    fields.insert("cost".to_string(), json!(usage.cost));
    fields
}

/// The wire spelling of a [`StopReason`] on `turn-end.stop_reason`.
pub fn stop_reason_name(reason: StopReason) -> &'static str {
    match reason {
        StopReason::Stop => "stop",
        StopReason::IterationLimit => "iteration-limit",
        StopReason::Cancelled => "cancelled",
        StopReason::Error => "error",
        // Pi's own name for the value (`finish_reason: "length"`), so a script
        // reading the envelope matches what the provider said.
        StopReason::Length => "length",
    }
}
