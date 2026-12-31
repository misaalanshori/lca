//! The Responses SSE event mapper: typed events from the vendor's frame shapes,
//! the open-call bookkeeping, and the top-level error envelope.
//!
//! The decoder is a state machine over **complete** frames (gh #337: bytes until a
//! frame exists, then each frame on its own), so a codepoint straddling a chunk
//! boundary cannot be corrupted and one bad frame cannot poison a whole body.

use lca_protocol::StreamEvent;

use super::body::responses_usage;

/// One open tool call tracked by output index.
struct OpenCall {
    index: u64,
    id: String,
    args: String,
}

/// The Responses SSE mapper: feed decoded `data:` payloads, collect
/// typed events. Tool calls open on `output_item.added`, stream args
/// on `function_call_arguments.delta`, and close on `.done` (or on the
/// `output_item.done` whole, when deltas never came).
pub struct ResponsesStream {
    open: Vec<OpenCall>,
}

impl ResponsesStream {
    /// An empty mapper.
    pub fn new() -> Self {
        ResponsesStream { open: Vec::new() }
    }

    /// Map one decoded event payload into typed events.
    pub fn feed(&mut self, value: &serde_json::Value) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        let Some(event_type) = value.get("type").and_then(|kind| kind.as_str()) else {
            return out;
        };
        match event_type {
            "response.output_item.added" => {
                let index = value.get("output_index").and_then(|i| i.as_u64());
                let item = value.get("item");
                let (item_type, call_id, name) = (
                    item.and_then(|i| i.get("type")).and_then(|t| t.as_str()),
                    item.and_then(|i| i.get("call_id"))
                        .and_then(|id| id.as_str()),
                    item.and_then(|i| i.get("name")).and_then(|n| n.as_str()),
                );
                if let (Some(index), Some("function_call"), Some(call_id), Some(name)) =
                    (index, item_type, call_id, name)
                    && !self.open.iter().any(|call| call.index == index)
                {
                    self.open.push(OpenCall {
                        index,
                        id: call_id.to_string(),
                        args: String::new(),
                    });
                    out.push(StreamEvent::ToolCallStart {
                        call_id: call_id.to_string(),
                        name: name.to_string(),
                    });
                }
            }
            "response.output_text.delta" | "response.refusal.delta" => {
                if let Some(delta) = value.get("delta").and_then(|d| d.as_str()) {
                    out.push(StreamEvent::TextDelta {
                        delta: delta.to_string(),
                    });
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                if let Some(delta) = value.get("delta").and_then(|d| d.as_str()) {
                    out.push(StreamEvent::ReasoningDelta {
                        delta: delta.to_string(),
                    });
                }
            }
            "response.reasoning_summary_part.done" => {
                out.push(StreamEvent::ReasoningDelta {
                    delta: "\n\n".to_string(),
                });
            }
            "response.function_call_arguments.delta" => {
                let (index, delta) = (
                    value.get("output_index").and_then(|i| i.as_u64()),
                    value.get("delta").and_then(|d| d.as_str()),
                );
                if let (Some(index), Some(delta)) = (index, delta)
                    && let Some(call) = self.open.iter_mut().find(|call| call.index == index)
                {
                    call.args.push_str(delta);
                    out.push(StreamEvent::ToolCallArgDelta {
                        call_id: call.id.clone(),
                        delta: delta.to_string(),
                    });
                }
            }
            "response.function_call_arguments.done" => {
                let (index, arguments) = (
                    value.get("output_index").and_then(|i| i.as_u64()),
                    value.get("arguments").and_then(|a| a.as_str()),
                );
                if let (Some(index), Some(arguments)) = (index, arguments)
                    && let Some(call) = self.open.iter_mut().find(|call| call.index == index)
                {
                    // Gh #624: the terminal event is the provider's **last word
                    // on the payload**. When its arguments merely extend the
                    // fragments that arrived, the extension is a delta like any
                    // other; when they disagree (a rewritten or normalized
                    // object), the host is told to **replace** rather than
                    // append - otherwise the accumulator runs the stale prefix
                    // the deltas spelled, which is what this mapper used to do
                    // silently.
                    if !arguments.starts_with(&call.args) {
                        call.args.clear();
                        call.args.push_str(arguments);
                        out.push(StreamEvent::ToolCallArgsReplace {
                            call_id: call.id.clone(),
                            arguments: arguments.to_string(),
                        });
                    } else if arguments.len() > call.args.len() {
                        let suffix = arguments[call.args.len()..].to_string();
                        call.args.push_str(&suffix);
                        out.push(StreamEvent::ToolCallArgDelta {
                            call_id: call.id.clone(),
                            delta: suffix,
                        });
                    }
                    let id = call.id.clone();
                    out.push(StreamEvent::ToolCallEnd { call_id: id });
                    self.open.retain(|call| call.index != index);
                }
            }
            "response.output_item.done" => {
                let index = value.get("output_index").and_then(|i| i.as_u64());
                let item = value.get("item");
                let item_type = item.and_then(|i| i.get("type")).and_then(|t| t.as_str());
                if let (Some(index), Some("function_call")) = (index, item_type)
                    && let Some(position) = self.open.iter().position(|call| call.index == index)
                {
                    // Whole arguments land when no deltas ever came.
                    if self.open[position].args.is_empty()
                        && let Some(arguments) = item
                            .and_then(|i| i.get("arguments"))
                            .and_then(|a| a.as_str())
                    {
                        self.open[position].args.push_str(arguments);
                        out.push(StreamEvent::ToolCallArgDelta {
                            call_id: self.open[position].id.clone(),
                            delta: arguments.to_string(),
                        });
                    }
                    let id = self.open[position].id.clone();
                    out.push(StreamEvent::ToolCallEnd { call_id: id });
                    self.open.remove(position);
                }
            }
            "response.completed" | "response.done" | "response.incomplete" => {
                // Gh #624 §3: the terminal event is honoured - its usage is the
                // provider's own accounting and wins over anything the deltas
                // estimated (`Usage::absorb` keeps the later non-zero fields).
                if let Some(response) = value.get("response") {
                    if let Some(usage) = responses_usage(response) {
                        out.push(StreamEvent::Usage { usage });
                    }
                    if let Some(dropped) = removed_reasoning_count(response) {
                        out.push(StreamEvent::VendorEvent {
                            kind: lca_protocol::REASONING_DROPPED_KIND.to_string(),
                            payload: serde_json::json!({"count": dropped}),
                        });
                    }
                }
                // An **incomplete** response is a cut, not a clean stop: the
                // issue's row asked for the host to hear it, and the host's
                // typed `Truncated` fact is what makes the turn end as `Length`
                // instead of reporting a complete answer.
                if event_type == "response.incomplete" {
                    out.push(StreamEvent::Truncated);
                }
            }
            "response.failed" | "error" => {
                // Gh #641: `response.failed` nests its envelope one level down,
                // under `response.error`; reading only `value.error`/`value.message`
                // turned every rate limit or overflow into "vendor error", which
                // read as permanent and told the user nothing. A top-level `error`
                // frame keeps its shape (and may carry `code` beside the message).
                let envelope = value
                    .get("error")
                    .or_else(|| value.pointer("/response/error"));
                let message = envelope
                    .and_then(|error| error.get("message"))
                    .and_then(|message| message.as_str())
                    .or_else(|| value.get("message").and_then(|message| message.as_str()))
                    .unwrap_or("vendor error");
                let code = envelope
                    .and_then(|error| error.get("code"))
                    .and_then(|code| code.as_str())
                    .or_else(|| value.get("code").and_then(|code| code.as_str()));
                out.push(StreamEvent::Error {
                    message: message.to_string(),
                    retryable: crate::error::stream_error_is_retryable(code, message),
                });
            }
            _ => {}
        }
        out
    }
}

impl Default for ResponsesStream {
    fn default() -> Self {
        ResponsesStream::new()
    }
}

/// How many earlier reasoning items the provider reported removing from the
/// request that produced this response (gh #402), skipping the per-turn
/// `turn_boundary` reports that every later turn would repeat.
fn removed_reasoning_count(response: &serde_json::Value) -> Option<u64> {
    let items = response.get("input_transformations")?.as_array()?;
    let count = items
        .iter()
        .filter(|item| {
            item.get("type").and_then(|kind| kind.as_str()) == Some("reasoning")
                && item.get("action").and_then(|action| action.as_str()) == Some("removed")
                && item.get("reason").and_then(|reason| reason.as_str()) != Some("turn_boundary")
        })
        .count() as u64;
    (count > 0).then_some(count)
}

/// A top-level `{"error": ...}` frame (outside any response object).
pub(super) fn single_error(value: &serde_json::Value) -> Option<lca_protocol::StreamEvent> {
    let error = value.get("error")?;
    let message = error
        .get("message")
        .and_then(|message| message.as_str())
        .unwrap_or("vendor error");
    let code = error
        .get("code")
        .and_then(|code| code.as_str())
        .or_else(|| value.get("code").and_then(|code| code.as_str()));
    Some(lca_protocol::StreamEvent::Error {
        message: message.to_string(),
        retryable: crate::error::stream_error_is_retryable(code, message),
    })
}
