//! The `TurnEvent` → ACP `session/update` vocabulary mapping (gh #1).
//!
//! The mapping is deliberately explicit about what has no ACP counterpart:
//! lifecycle and usage/retry/compaction/extension rows stay internal, while
//! text, reasoning, user injection, tool calls and tool results cross the
//! wire as the documented v1 update shapes.

use std::collections::HashMap;

use lca_core::{StopReason, TurnEvent, TurnOutcome};
use lca_protocol::ToolCall;
use serde_json::Value;

use super::json_str;

/// Per-turn mapping state (delta dedup and accumulated tool output).
#[derive(Default)]
pub(crate) struct TurnMapping {
    saw_text_delta: bool,
    tool_outputs: HashMap<String, String>,
    error: Option<String>,
}

impl TurnMapping {
    /// One event's ACP update JSON object, when it has a counterpart.
    pub(crate) fn on_event(&mut self, event: &TurnEvent) -> Option<String> {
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
            TurnEvent::ToolStarted(call) => Some(format!(
                r#"{{"sessionUpdate":"tool_call","toolCallId":{},"title":{},"name":{},"kind":{},"status":"pending","rawInput":{}}}"#,
                json_str(&call.call_id),
                json_str(&tool_title(call)),
                json_str(&call.name),
                json_str(tool_kind(&call.name)),
                raw_input(&call.arguments)
            )),
            TurnEvent::ToolOutputChunk { call_id, chunk } => {
                let text = self.tool_outputs.entry(call_id.clone()).or_default();
                text.push_str(chunk);
                let content = format!("[{}]", text_content(text));
                Some(format!(
                    r#"{{"sessionUpdate":"tool_call_update","toolCallId":{},"status":"in_progress","content":{}}}"#,
                    json_str(call_id),
                    content
                ))
            }
            TurnEvent::ToolFinished(result) => {
                self.tool_outputs.remove(&result.call_id);
                let status = match result.status {
                    lca_protocol::ToolResultStatus::Ok => "completed",
                    lca_protocol::ToolResultStatus::Error
                    | lca_protocol::ToolResultStatus::Denied
                    | lca_protocol::ToolResultStatus::Timeout => "failed",
                };
                let content = format!("[{}]", text_content(&result.content));
                let mut update = format!(
                    r#"{{"sessionUpdate":"tool_call_update","toolCallId":{},"status":{},"content":{}}}"#,
                    json_str(&result.call_id),
                    json_str(status),
                    content
                );
                if result.exit_code.is_some() || result.truncated {
                    let exit = result
                        .exit_code
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "null".to_string());
                    let raw_output = format!(
                        r#"{{"content":{},"truncated":{},"exit_code":{}}}"#,
                        json_str(&result.content),
                        result.truncated,
                        exit
                    );
                    update.pop();
                    update.push_str(",\"rawOutput\":");
                    update.push_str(&raw_output);
                    update.push('}');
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

/// The `session/update` notification envelope as one JSON line.
pub(crate) fn session_update(session_id: &str, update: String) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":{},"update":{}}}}}"#,
        json_str(session_id),
        update
    )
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

fn chunk(session_update: &str, text: &str) -> String {
    format!(
        r#"{{"sessionUpdate":{},"content":{{"type":"text","text":{}}}}}"#,
        json_str(session_update),
        json_str(text)
    )
}

fn text_content(text: &str) -> String {
    format!(
        r#"{{"type":"content","content":{{"type":"text","text":{}}}}}"#,
        json_str(text)
    )
}

fn raw_input(arguments: &str) -> String {
    if arguments.trim().is_empty() {
        return "null".to_string();
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(value) => serde_json::to_string(&value).unwrap_or_else(|_| json_str(arguments)),
        Err(_) => json_str(arguments),
    }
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
