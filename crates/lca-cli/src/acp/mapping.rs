//! The `TurnEvent` → ACP `session/update` vocabulary mapping (gh #1).
//!
//! The mapping is deliberately explicit about what has no ACP counterpart:
//! lifecycle and usage/retry/compaction/extension rows stay internal, while
//! text, reasoning, user injection, tool calls and tool results cross the
//! wire as the documented v1 update shapes.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use lca_core::{StopReason, TurnEvent, TurnOutcome};
use lca_protocol::ToolCall;
use serde_json::Value;

use super::json_str;

/// The least time between two live updates of one tool call.
const LIVE_INTERVAL: Duration = Duration::from_millis(250);
/// The most live text one update carries. The final update has the full result.
const LIVE_TAIL_BYTES: usize = 16 * 1024;

/// The live tail of one running tool call (gh #738).
#[derive(Default)]
struct LiveOutput {
    tail: String,
    dropped: u64,
    last_sent: Option<Instant>,
    waiting: bool,
}

impl LiveOutput {
    fn push_chunk(&mut self, chunk: &str) {
        self.tail.push_str(chunk);
        if self.tail.len() <= LIVE_TAIL_BYTES {
            return;
        }
        let start = self.tail.len() - LIVE_TAIL_BYTES;
        let mut search_from = start;
        while search_from < self.tail.len() && !self.tail.is_char_boundary(search_from) {
            search_from += 1;
        }
        let cut = match self.tail.as_bytes()[search_from..]
            .iter()
            .position(|byte| *byte == b'\n')
        {
            Some(offset) => search_from + offset + 1,
            None => search_from,
        };
        if cut > 0 {
            self.dropped += cut as u64;
            self.tail.drain(..cut);
        }
    }

    fn text(&self) -> String {
        if self.dropped > 0 {
            format!(
                "[… {} bytes of earlier output left out …]\n{}",
                self.dropped, self.tail
            )
        } else {
            self.tail.clone()
        }
    }

    fn due(&self, now: Instant) -> bool {
        self.waiting
            && self
                .last_sent
                .is_some_and(|sent| now.saturating_duration_since(sent) >= LIVE_INTERVAL)
    }
}

/// Per-turn mapping state (delta dedup and accumulated tool output).
#[derive(Default)]
pub(crate) struct TurnMapping {
    saw_text_delta: bool,
    tool_outputs: HashMap<String, LiveOutput>,
    open_calls: Vec<String>,
    error: Option<String>,
}

impl TurnMapping {
    /// One event's ACP update JSON object, when it has a counterpart.
    pub(crate) fn on_event(&mut self, event: &TurnEvent, now: Instant) -> Option<String> {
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
            TurnEvent::ToolStarted(call) => {
                self.open_calls.push(call.call_id.clone());
                Some(format!(
                    r#"{{"sessionUpdate":"tool_call","toolCallId":{},"title":{},"name":{},"kind":{},"status":"pending","rawInput":{}}}"#,
                    json_str(&call.call_id),
                    json_str(&tool_title(call)),
                    json_str(&call.name),
                    json_str(tool_kind(&call.name)),
                    raw_input(&call.arguments)
                ))
            }
            TurnEvent::ToolOutputChunk { call_id, chunk } => {
                let live = self.tool_outputs.entry(call_id.clone()).or_default();
                live.push_chunk(chunk);
                if live
                    .last_sent
                    .is_none_or(|sent| now.saturating_duration_since(sent) >= LIVE_INTERVAL)
                {
                    live.waiting = false;
                    live.last_sent = Some(now);
                    Some(live_update(call_id, live))
                } else {
                    live.waiting = true;
                    None
                }
            }
            TurnEvent::ToolFinished(result) => {
                self.open_calls.retain(|id| id != &result.call_id);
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

    /// Write the live output that is due now.
    pub(crate) fn flush_due(&mut self, now: Instant) -> Vec<String> {
        let mut due: Vec<String> = self
            .tool_outputs
            .iter()
            .filter(|(_, live)| live.due(now))
            .map(|(call_id, _)| call_id.clone())
            .collect();
        due.sort();
        let mut updates = Vec::with_capacity(due.len());
        for call_id in due {
            if let Some(live) = self.tool_outputs.get_mut(&call_id) {
                live.waiting = false;
                live.last_sent = Some(now);
                updates.push(live_update(&call_id, live));
            }
        }
        updates
    }

    /// When the earliest waiting live output is due.
    pub(crate) fn next_flush(&self) -> Option<Instant> {
        self.tool_outputs
            .values()
            .filter(|live| live.waiting)
            .filter_map(|live| live.last_sent.map(|sent| sent + LIVE_INTERVAL))
            .min()
    }

    /// The open call a permission question belongs to: the last one, when every
    /// other open call is its ancestor (a nested call has `<parent>/<n>` ids).
    pub(crate) fn asking_call(&self) -> Option<&str> {
        let (last, rest) = self.open_calls.split_last()?;
        rest.iter()
            .all(|parent| {
                last.strip_prefix(parent.as_str())
                    .is_some_and(|suffix| suffix.starts_with('/'))
            })
            .then_some(last.as_str())
    }
}

fn live_update(call_id: &str, live: &LiveOutput) -> String {
    format!(
        r#"{{"sessionUpdate":"tool_call_update","toolCallId":{},"status":"in_progress","content":[{}]}}"#,
        json_str(call_id),
        text_content(&live.text())
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn update(value: Option<String>) -> Option<Value> {
        value.map(|text| serde_json::from_str(&text).expect("update JSON"))
    }

    fn chunk(call_id: &str, text: &str) -> TurnEvent {
        TurnEvent::ToolOutputChunk {
            call_id: call_id.to_string(),
            chunk: text.to_string(),
        }
    }

    // Verifies: gh #738 - a live update is sent at once and then at most once
    // every quarter second; a chunk inside the interval waits for its turn.
    #[test]
    fn live_output_is_sent_at_most_every_quarter_second() {
        let mut mapping = TurnMapping::default();
        let start = Instant::now();
        let first = update(mapping.on_event(&chunk("call-1", "one\n"), start));
        assert_eq!(
            first.as_ref().and_then(|u| u["status"].as_str()),
            Some("in_progress")
        );
        assert!(
            mapping
                .on_event(
                    &chunk("call-1", "two\n"),
                    start + Duration::from_millis(100)
                )
                .is_none()
        );
        assert_eq!(
            mapping.next_flush(),
            Some(start + LIVE_INTERVAL),
            "the waiting chunk is due a quarter second after the first send"
        );
        assert!(
            mapping
                .flush_due(start + Duration::from_millis(249))
                .is_empty()
        );
        let flushed = mapping.flush_due(start + LIVE_INTERVAL);
        assert_eq!(flushed.len(), 1, "the waiting piece goes out when due");
        assert_eq!(
            update(Some(flushed[0].clone())).expect("update")["content"][0]["content"]["text"],
            "one\ntwo\n"
        );
    }

    // Verifies: gh #738 - the last lines appear when the command goes quiet,
    // without a new chunk or a finish event.
    #[test]
    fn a_waiting_piece_is_sent_when_the_command_goes_quiet() {
        let mut mapping = TurnMapping::default();
        let start = Instant::now();
        assert!(
            mapping
                .on_event(&chunk("call-1", "first\n"), start)
                .is_some()
        );
        assert!(
            mapping
                .on_event(
                    &chunk("call-1", "last\n"),
                    start + Duration::from_millis(10)
                )
                .is_none()
        );
        let due = mapping.next_flush().expect("waiting");
        let sent = mapping.flush_due(due);
        assert_eq!(sent.len(), 1, "the quiet tail is flushed");
        assert!(
            sent[0].contains("last"),
            "the latest line is in the quiet flush: {}",
            sent[0]
        );
        assert_eq!(mapping.next_flush(), None, "nothing waits after the flush");
    }

    // Verifies: gh #738 - output over the live tail keeps the last 16 KiB,
    // starts at a line break inside it, and names the bytes left out.
    #[test]
    fn cut_output_starts_at_a_line_and_says_what_is_missing() {
        let mut mapping = TurnMapping::default();
        let start = Instant::now();
        let mut text = String::new();
        for line in 0..1000 {
            text.push_str(&format!("line-{line:04}-abcdefghijklmnopqrstuvwxyz\n"));
        }
        let update = update(mapping.on_event(&chunk("call-1", &text), start)).expect("update");
        let shown = update["content"][0]["content"]["text"]
            .as_str()
            .expect("text");
        let (head, tail) = shown.split_once('\n').expect("marker line");
        assert!(
            head.starts_with("[… ") && head.ends_with(" bytes of earlier output left out …]"),
            "the first line names the dropped bytes: {head}"
        );
        assert!(
            tail.starts_with("line-"),
            "the tail starts at a whole line: {tail:?}"
        );
        assert!(tail.len() <= LIVE_TAIL_BYTES, "the live tail is bounded");
    }

    // Verifies: gh #738 - cutting a tail without a newline lands on a character
    // boundary and never emits broken UTF-8.
    #[test]
    fn cutting_never_splits_a_character() {
        let mut mapping = TurnMapping::default();
        let start = Instant::now();
        let text = "é".repeat(LIVE_TAIL_BYTES);
        let update = update(mapping.on_event(&chunk("call-1", &text), start)).expect("update");
        let shown = update["content"][0]["content"]["text"]
            .as_str()
            .expect("text");
        assert!(
            shown.contains("earlier output left out"),
            "the cut is reported: {shown:?}"
        );
        assert!(
            shown
                .split_once('\n')
                .is_some_and(|(_, tail)| !tail.is_empty() && tail.chars().all(|c| c == 'é')),
            "the tail is valid UTF-8 characters"
        );
    }

    // Verifies: gh #738 - a permission asked inside a nested call names that
    // nested call, not its parent or an unrelated parallel call.
    #[test]
    fn a_nested_call_is_the_one_that_asks() {
        let mut mapping = TurnMapping {
            open_calls: vec!["parent".to_string(), "parent/1".to_string()],
            ..TurnMapping::default()
        };
        assert_eq!(mapping.asking_call(), Some("parent/1"));
        mapping.open_calls = vec!["left".to_string(), "right".to_string()];
        assert_eq!(
            mapping.asking_call(),
            None,
            "parallel calls have no single owner"
        );
        mapping.open_calls = vec!["solo".to_string()];
        assert_eq!(mapping.asking_call(), Some("solo"));
    }
    // Verifies: gh #392 - **ACP does not get the interface-only preview and
    // argument-stream events**: they map to no ACP update.
    #[test]
    fn preview_and_args_delta_are_not_acp_updates() {
        let mut mapping = TurnMapping::default();
        let now = Instant::now();
        for event in [
            TurnEvent::ToolPreview {
                call_id: "call-1".to_string(),
                diff: Some("--- a\n+++ b\n@@ -1 +1 @@\n-old\n+new\n".to_string()),
                error: None,
            },
            TurnEvent::ToolArgsDelta {
                call_id: "call-1".to_string(),
                name: "write".to_string(),
                delta: "{\"path\":\"a\"".to_string(),
            },
        ] {
            assert_eq!(mapping.on_event(&event, now), None, "{event:?}");
        }
    }
}
