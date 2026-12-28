//! The Chat Completions wire engine (`POST /v1/chat/completions`):
//! the SSE decoder, the request mappers (messages with vision parts and
//! tool calls, tool declarations), and the usage mapper. Extracted
//! verbatim from `extensions/openai-compatible` (gh #189); the extension
//! keeps only transport, settings, presets, and credentials.

use std::collections::BTreeMap;

use lca_protocol::{ChatMessage, ContentBlock, MessageRole, StreamEvent, ToolSpec, Usage};

/// One tool call the stream has opened: its vendor `index` when it sent one,
/// else the call id (gh #641), plus the argument text so far (gh #735).
struct OpenCall {
    index: Option<u64>,
    call_id: String,
    /// The argument text so far: it decides whether a `stop` closes the call, and
    /// it shows when a server sends everything again (gh #735).
    arguments: String,
    /// This server repeats the name but sends pieces, so nothing is a resend.
    pieces: bool,
}

impl OpenCall {
    /// Add one fragment and return the part of it that is new. `renamed`: the
    /// fragment named the tool again, which is the only kind that can be a resend.
    /// The API itself sends the name once, so a normal stream is never touched.
    fn add<'f>(&mut self, fragment: &'f str, renamed: bool) -> &'f str {
        let mut new = fragment;
        if renamed && !self.pieces && !self.arguments.is_empty() && !fragment.is_empty() {
            match fragment.strip_prefix(self.arguments.as_str()) {
                Some(rest) => new = rest,
                None => self.pieces = true,
            }
        }
        self.arguments.push_str(new);
        new
    }

    /// Whether the server can have finished these arguments. A cut object is never
    /// valid JSON, because its last brace is missing.
    fn is_complete(&self) -> bool {
        let text = self.arguments.trim();
        text.is_empty() || serde_json::from_str::<serde_json::Value>(text).is_ok()
    }
}

/// Streaming response decoder: feed it bytes, it emits typed events.
#[derive(Default)]
pub struct SseDecoder {
    /// The one shared SSE parser (gh #624 §2): bytes until a complete frame
    /// exists, so a codepoint straddling a chunk boundary cannot be corrupted
    /// (gh #337) and a CRLF or multi-line frame parses like any other.
    buffer: crate::sse::SseParser,
    open_calls: Vec<OpenCall>,
    /// The last word on the calls was `stop`, and no fragment came after it (gh #735).
    stopped: bool,
    finished: bool,
    /// Whether any well-formed frame (or `[DONE]`) was seen: a body with
    /// none is not an empty answer, it is not an SSE stream.
    saw_data: bool,
    /// The generation budget the request set, when it set one: a
    /// `finish_reason: length` then becomes a failure that names the
    /// number (gh #169). `None` for ordinary chat turns, which carry no
    /// budget of ours and keep their old quiet end.
    max_tokens: Option<u64>,
}

impl SseDecoder {
    /// A decoder that knows the request's generation budget, so a
    /// `length` finish can name it (gh #169).
    pub fn with_max_tokens(mut self, max_tokens: Option<u64>) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    /// Feed a chunk of response bytes.
    ///
    /// Frames are split at the byte level and each *complete* frame is
    /// decoded (gh #337): a multi-byte codepoint split across two network
    /// chunks stays intact because nothing decodes the partial buffer.
    pub fn feed(&mut self, chunk: &[u8], emit: &mut dyn FnMut(StreamEvent)) {
        let mut frames: Vec<crate::sse::Frame> = Vec::new();
        self.buffer.feed(chunk, &mut |frame| frames.push(frame));
        for frame in frames {
            self.handle_event(&frame, emit);
        }
    }

    /// Flush any trailing event that was not newline-terminated.
    ///
    /// Gh #359's rule applied to this twin: received bytes are never silently
    /// discarded. The tail is parsed; if it yields no `data:` payload it is a
    /// truncated frame and surfaces as a transport error.
    pub fn finish(&mut self, emit: &mut dyn FnMut(StreamEvent)) {
        // Gh #624 §2: the shared parser decides whether the tail is a frame
        // that lost its terminator (parseable) or bytes that never finished
        // arriving (reported, gh #359).
        match self.buffer.finish() {
            crate::sse::Tail::Empty => {}
            crate::sse::Tail::Frame(frame) => self.handle_event(&frame, emit),
            crate::sse::Tail::Truncated(rest) => {
                if !rest.trim().is_empty() {
                    emit(crate::sse::truncated_tail_event(&rest));
                }
            }
        }
        self.end_stopped_calls(emit);
        if !self.finished {
            // Gh #624: **a stream that ends with a call still open invented
            // nothing.** This used to close every open call so the host's
            // accumulator saw "a normal end" - which defeated that accumulator's
            // own open-call guard and ran a JSON prefix as a tool call. The
            // stream is still left with its calls open on purpose: the
            // accumulator reports them as incomplete, and the turn ends as a
            // truncation. What the provider's protocol *does* state ends a call
            // (`finish_reason: "tool_calls"`, or `stop` at the stream's end with
            // complete arguments, gh #735) is handled where it arrives.
            self.finished = true;
        }
        if !self.saw_data {
            // A 200 with a body that never spoke SSE is not an empty
            // answer; surface it instead of reading as a silent success.
            emit(StreamEvent::Error {
                message: "the provider's response was not a server-sent event stream".to_string(),
                retryable: false,
            });
        }
    }

    /// The open call a fragment continues: by id, else by index. A new id **with** a
    /// tool name is a new call, also at an index that is in use.
    fn open_call(&self, index: Option<u64>, id: Option<&str>, named: bool) -> Option<usize> {
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            if let Some(at) = self.open_calls.iter().position(|open| open.call_id == id) {
                return Some(at);
            }
            if named {
                return None;
            }
        }
        let index = index?;
        self.open_calls
            .iter()
            .rposition(|open| open.index == Some(index))
    }

    /// The stream is over and its last word was `stop`: end each call whose arguments
    /// are complete. A cut call stays open, so the host still refuses it (gh #624).
    fn end_stopped_calls(&mut self, emit: &mut dyn FnMut(StreamEvent)) {
        if !self.stopped {
            return;
        }
        let (complete, cut): (Vec<OpenCall>, Vec<OpenCall>) = std::mem::take(&mut self.open_calls)
            .into_iter()
            .partition(OpenCall::is_complete);
        self.open_calls = cut;
        for open in complete {
            emit(StreamEvent::ToolCallEnd {
                call_id: open.call_id,
            });
        }
    }

    fn handle_event(&mut self, frame: &crate::sse::Frame, emit: &mut dyn FnMut(StreamEvent)) {
        // One frame carries one payload already joined from its `data:` lines
        // (gh #624 §2), so a multi-line JSON body parses instead of being
        // dropped line by line.
        let payload = frame.data.trim();
        if payload.is_empty() {
            return;
        }
        if payload == "[DONE]" {
            self.saw_data = true;
            // Gh #624: `[DONE]` ends the **stream**, not the calls. A call that
            // has not ended here was cut: fabricating an end is what made a
            // half-arrived argument string run. The ends the protocol does state
            // are `finish_reason: "tool_calls"`, and a `stop` at stream end
            // whose arguments are complete (gh #735).
            self.end_stopped_calls(emit);
            self.finished = true;
            return;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) else {
            return; // a malformed frame drops; the stream continues
        };
        self.saw_data = true;
        self.handle_value(&value, emit);
    }

    fn handle_value(&mut self, value: &serde_json::Value, emit: &mut dyn FnMut(StreamEvent)) {
        if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
            emit(StreamEvent::Usage {
                usage: map_usage(usage),
            });
        }
        // Gh #202: a mid-stream error object has no `choices`; without
        // this it drops silently. Capacity names retry at the source; gh #641
        // routes the verdict through the one streamed-error rule so a rate limit
        // or a terminal quota answer classifies like its HTTP status would.
        if let Some(error) = value.get("error") {
            let message = error
                .get("message")
                .and_then(|message| message.as_str())
                .unwrap_or("vendor error");
            let code = error
                .get("code")
                .and_then(|code| code.as_str())
                .or_else(|| value.get("code").and_then(|code| code.as_str()));
            emit(StreamEvent::Error {
                message: message.to_string(),
                retryable: crate::error::stream_error_is_retryable(code, message),
            });
            return;
        }
        let Some(choice) = value.get("choices").and_then(|c| c.get(0)) else {
            return;
        };
        let delta = choice.get("delta").or_else(|| choice.get("message"));
        if let Some(delta) = delta {
            if let Some(text) = delta.get("content").and_then(|t| t.as_str())
                && !text.is_empty()
            {
                emit(StreamEvent::TextDelta {
                    delta: text.to_string(),
                });
            }
            let reasoning = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(|t| t.as_str());
            if let Some(reasoning) = reasoning
                && !reasoning.is_empty()
            {
                emit(StreamEvent::ReasoningDelta {
                    delta: reasoning.to_string(),
                });
            }
            if let Some(calls) = delta.get("tool_calls").and_then(|c| c.as_array()) {
                for call in calls {
                    // Gh #641: never default a missing `index` to 0. A vendor
                    // that omits it still sends the call id on later fragments,
                    // so the id is the key; a fragment carrying neither cannot
                    // be attributed to any call and is dropped (which the
                    // accumulator would report if it had an id to report).
                    let index = call.get("index").and_then(|i| i.as_u64());
                    let id = call.get("id").and_then(|i| i.as_str());
                    let function = call.get("function");
                    let name = function
                        .and_then(|f| f.get("name"))
                        .and_then(|n| n.as_str());
                    // Text by the API; some servers send the object itself.
                    let args: std::borrow::Cow<'_, str> =
                        match function.and_then(|f| f.get("arguments")) {
                            Some(serde_json::Value::String(text)) => text.as_str().into(),
                            None | Some(serde_json::Value::Null) => "".into(),
                            Some(other) => other.to_string().into(),
                        };
                    let named = name.is_some_and(|name| !name.is_empty());
                    self.stopped = false;
                    let at = match self.open_call(index, id, named) {
                        Some(at) => at,
                        None => {
                            // FR-PROV-8: a fragment that names no open call and starts none is dropped.
                            let (Some(id), Some(name)) = (id, name) else {
                                continue;
                            };
                            // FR-PROV-7: the start event comes before any delta.
                            emit(StreamEvent::ToolCallStart {
                                call_id: id.to_string(),
                                name: name.to_string(),
                            });
                            self.open_calls.push(OpenCall {
                                index,
                                call_id: id.to_string(),
                                arguments: String::new(),
                                pieces: false,
                            });
                            self.open_calls.len() - 1
                        }
                    };
                    let open = &mut self.open_calls[at];
                    let new = open.add(&args, named);
                    if !new.is_empty() {
                        emit(StreamEvent::ToolCallArgDelta {
                            call_id: open.call_id.clone(),
                            delta: new.to_string(),
                        });
                    }
                }
            }
        }
        match choice.get("finish_reason").and_then(|f| f.as_str()) {
            Some("tool_calls") => {
                for open in std::mem::take(&mut self.open_calls) {
                    emit(StreamEvent::ToolCallEnd {
                        call_id: open.call_id,
                    });
                }
            }
            // Gh #735: some servers say `stop` after a tool call, and one proxy says it after
            // every chunk. So it is only remembered here and acted on when the stream ends.
            Some("stop" | "function_call") => self.stopped = true,
            // gh #169: a budgeted request (the completion capability's
            // summarization) that ends on `length` was cut mid-generation.
            // Say so, with the number, instead of passing the truncation
            // off as an answer; unbudgeted chat turns carry no number of
            // ours to name and end as they always did.
            Some("length") => {
                // Gh #390 gap 1: **always** report the cut, budgeted or not.
                // Gh #169 had this fire only when the request carried our own
                // `max_tokens`, which meant an ordinary chat turn that the
                // *endpoint's* default limit cut left no trace at all - and a
                // response cut mid-tool-call then looked like a normal end.
                emit(StreamEvent::Truncated);
                if let Some(budget) = self.max_tokens {
                    // A budget **we** set is a different story: the caller asked
                    // for a bounded generation (a summarization), so the cap is a
                    // failure of that request rather than a surprise, and it names
                    // the number that cut it.
                    emit(StreamEvent::Error {
                        message: format!(
                            "generation hit the token cap (max_tokens {budget}) before \
                             finishing; the response is incomplete"
                        ),
                        retryable: false,
                    });
                }
            }
            _ => {}
        }
    }
}

/// The token counts off a Chat Completions `usage` object, including the
/// prompt-cache buckets OpenAI-shaped endpoints report.
pub fn map_usage(value: &serde_json::Value) -> Usage {
    let prompt = value
        .get("prompt_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output = value
        .get("completion_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_read = value
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_write = value
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cache_creation_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    // Gateways like OpenRouter report cost directly on the usage envelope;
    // direct endpoints report none and cost defaults to 0.0.
    let cost = value
        .get("cost")
        .or_else(|| value.get("total_cost"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    Usage {
        input: prompt.saturating_sub(cache_read),
        output,
        cache_read,
        cache_write,
        cache_write_1h: 0,
        cost,
        cost_input: 0.0,
        cost_cache_read: 0.0,
        cost_cache_write: 0.0,
        extras: BTreeMap::new(),
    }
}

/// One-shot decode of a complete SSE body (tests and error paths).
pub fn parse_sse(body: &[u8], emit: &mut dyn FnMut(StreamEvent)) {
    let mut decoder = SseDecoder::default();
    decoder.feed(body, emit);
    decoder.finish(emit);
}

/// One tool-call batch in the Chat Completions shape, shared by the
/// whole-message and split-tool paths below.
fn tool_calls_wire(message: &ChatMessage) -> serde_json::Value {
    serde_json::Value::Array(
        message
            .tool_calls
            .iter()
            .map(|call| {
                serde_json::json!({
                    "id": call.call_id,
                    "type": "function",
                    "function": { "name": call.name, "arguments": call.arguments },
                })
            })
            .collect(),
    )
}

/// Map the resolved message list onto the OpenAI chat shape. Reasoning
/// blocks are model-internal and are not resent. Text and image blocks both
/// map: text becomes the string content, and a message with an image becomes
/// the content-part array OpenAI uses for vision (the "cannot carry images"
/// case is the text stub the attach path already put in the message).
///
/// Gh #113: a `tool`-role message carrying images splits in two - the
/// tool message stays text-only (OpenAI rejects image parts in `tool`
/// content) and a synthetic `user` message follows with the image
/// parts, pi's approach for providers without native tool images.
pub fn to_wire(messages: &[ChatMessage]) -> Vec<serde_json::Value> {
    messages
        .iter()
        .flat_map(|message| {
            let role = match message.role {
                MessageRole::System => "system",
                MessageRole::User => "user",
                MessageRole::Assistant => "assistant",
                MessageRole::Tool => "tool",
            };
            let text: String = message
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    ContentBlock::Reasoning { .. } => None,
                    ContentBlock::ToolCall { .. } => None,
                    ContentBlock::Image { .. } => None,
                })
                .collect();
            let mut image_parts = Vec::new();
            for block in &message.content {
                if let ContentBlock::Image { media_type, bytes } = block {
                    image_parts.push(serde_json::json!({
                        "type": "image_url",
                        "image_url": {
                            "url": format!(
                                "data:{media_type};base64,{}",
                                lca_protocol::base64_encode(bytes)
                            ),
                        },
                    }));
                }
            }
            // The split: tool text stays on the tool message (with its
            // call id), images ride the synthetic follower.
            if message.role == MessageRole::Tool && !image_parts.is_empty() {
                let mut tool = serde_json::json!({ "role": role, "content": text });
                if !message.tool_calls.is_empty() {
                    tool["tool_calls"] = tool_calls_wire(message);
                }
                if let Some(call_id) = &message.tool_call_id {
                    tool["tool_call_id"] = serde_json::Value::String(call_id.clone());
                }
                return vec![
                    tool,
                    serde_json::json!({ "role": "user", "content": image_parts }),
                ];
            }
            let mut wire = serde_json::json!({ "role": role, "content": text });
            if !image_parts.is_empty() {
                let mut parts = Vec::new();
                if !text.is_empty() {
                    parts.push(serde_json::json!({ "type": "text", "text": text }));
                }
                parts.extend(image_parts);
                wire["content"] = serde_json::Value::Array(parts);
            }
            if !message.tool_calls.is_empty() {
                wire["tool_calls"] = tool_calls_wire(message);
            }
            if let Some(call_id) = &message.tool_call_id {
                wire["tool_call_id"] = serde_json::Value::String(call_id.clone());
            }
            vec![wire]
        })
        .collect()
}

/// One tool declaration in the Chat Completions shape.
pub fn tools_wire(tools: &[ToolSpec]) -> Vec<serde_json::Value> {
    tools
        .iter()
        .map(|tool| {
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })
        })
        .collect()
}
