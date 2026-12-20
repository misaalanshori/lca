//! The `TurnEvent` → ACP `session/update` vocabulary mapping (gh #1).
//!
//! The mapping is deliberately explicit about what has no ACP counterpart:
//! lifecycle and usage/retry/compaction/extension rows stay internal, while
//! text, reasoning, user injection, tool calls and tool results cross the
//! wire as the documented v1 update shapes.

use std::collections::HashMap;

use lca_core::{StopReason, TurnEvent, TurnOutcome};
use lca_protocol::ToolCall;
use serde_json::{Value, json};

/// Per-turn mapping state (delta dedup and accumulated tool output).
#[derive(Default)]
pub(crate) struct TurnMapping {
    saw_text_delta: bool,
    tool_outputs: HashMap<String, String>,
    error: Option<String>,
}

impl TurnMapping {
    /// One event's ACP update, when it has a counterpart.
    pub(crate) fn on_event(&mut self, event: &TurnEvent) -> Option<Value> {
        match event {
            TurnEvent::MessageStarted { role } if *role == "assistant" => {
                self.saw_text_delta = false;
                None
            }
            TurnEvent::TextDelta(delta) => {
                self.saw_text_delta = true;
                Some(chunk("agent_message_chunk", delta))
            }
            TurnEvent::ReasoningDelta(delta) => Some(chunk("agent_thought_chunk", delta)),
            // Headless emits both deltas and the final whole text; ACP has one
            // agent message stream, so the final text is used only when no
            // delta was sent for this message.
            TurnEvent::AssistantText(text) => {
                if self.saw_text_delta {
                    None
                } else {
                    Some(chunk("agent_message_chunk", text))
                }
            }
            TurnEvent::UserInjected { text, .. } => Some(chunk("user_message_chunk", text)),
            TurnEvent::ToolStarted(call) => Some(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": call.call_id,
                "title": tool_title(call),
                "name": call.name,
                "kind": tool_kind(&call.name),
                "status": "pending",
                "rawInput": raw_input(&call.arguments)
            })),
            TurnEvent::ToolOutputChunk { call_id, chunk } => {
                let text = self.tool_outputs.entry(call_id.clone()).or_default();
                text.push_str(chunk);
                let full = text.clone();
                Some(json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": call_id,
                    "status": "in_progress",
                    "content": [text_content(&full)]
                }))
            }
            TurnEvent::ToolFinished(result) => {
                self.tool_outputs.remove(&result.call_id);
                let status = match result.status {
                    lca_protocol::ToolResultStatus::Ok => "completed",
                    lca_protocol::ToolResultStatus::Error
                    | lca_protocol::ToolResultStatus::Denied
                    | lca_protocol::ToolResultStatus::Timeout => "failed",
                };
                let mut update = json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": result.call_id,
                    "status": status,
                    "content": [text_content(&result.content)]
                });
                if result.exit_code.is_some() || result.truncated {
                    update["rawOutput"] = json!({
                        "content": result.content,
                        "truncated": result.truncated,
                        "exit_code": result.exit_code
                    });
                }
                Some(update)
            }
            TurnEvent::Error { message, .. } => {
                self.error = Some(message.clone());
                None
            }
            // Turn/message framing, usage, retries, compaction, extension
            // lifecycle and turn-end have no ACP v1 update of their own; the
            // final stop reason carries the turn's outcome.
            _ => None,
        }
    }

    /// The last surfaced error, if any, for the terminal update's metadata.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// The `session/update` notification envelope.
pub(crate) fn session_update(session_id: &str, update: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": session_id,
            "update": update
        }
    })
}

/// The ACP v1 stop reason for a completed turn.
///
/// ACP v1 has no `error` stop reason; a failed turn maps to `refusal`, the
/// nearest schema value. Cancellation keeps its own exact name.
pub(crate) fn stop_reason(outcome: &TurnOutcome) -> &'static str {
    match outcome.stop_reason {
        StopReason::Stop => "end_turn",
        StopReason::Length => "max_tokens",
        StopReason::IterationLimit => "max_turn_requests",
        StopReason::Cancelled => "cancelled",
        StopReason::Error => "refusal",
    }
}

fn chunk(session_update: &str, text: &str) -> Value {
    json!({
        "sessionUpdate": session_update,
        "content": {"type": "text", "text": text}
    })
}

fn text_content(text: &str) -> Value {
    json!({
        "type": "content",
        "content": {"type": "text", "text": text}
    })
}

fn raw_input(arguments: &str) -> Value {
    if arguments.trim().is_empty() {
        return Value::Null;
    }
    serde_json::from_str(arguments).unwrap_or_else(|_| Value::String(arguments.to_string()))
}

fn tool_kind(name: &str) -> &'static str {
    match name {
        "read" | "list" => "read",
        "write" | "edit" => "edit",
        "delete" => "delete",
        "shell" => "execute",
        "glob" | "grep" => "search",
        "webfetch" => "fetch",
        _ => "other",
    }
}

fn tool_title(call: &ToolCall) -> String {
    let parsed = serde_json::from_str::<Value>(&call.arguments).ok();
    let detail = parsed.as_ref().and_then(|args| {
        if let Some(command) = args.get("command").and_then(Value::as_str) {
            Some(command.to_string())
        } else if let Some(path) = args.get("path").and_then(Value::as_str) {
            Some(format!("{} {path}", call.name))
        } else {
            args.get("pattern")
                .and_then(Value::as_str)
                .map(|pattern| format!("{} {pattern}", call.name))
        }
    });
    let title = detail.unwrap_or_else(|| match call.arguments.trim() {
        "" => call.name.clone(),
        arguments => format!("{} {}", call.name, arguments),
    });
    title.chars().take(200).collect()
}
