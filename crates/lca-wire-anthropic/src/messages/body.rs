//! The Anthropic Messages **request builder** (`POST /v1/messages`, gh #189):
//! the system prompt, messages with tool_use/tool_result round-trips, tools with
//! prompt-cache breakpoints, and the breakpoint helper they share.
//!
//! The SSE decoder - text, thinking, input-JSON tool deltas, usage buckets - is
//! [`super::stream`]'s half of the same engine, and `parse_sse` is re-exported
//! here for the one-shot callers. Grammar port from pi's `anthropic-messages.ts`
//! event table; no consumer wires it to a turn yet (that arrives with the
//! `anthropic` provider, #183), so this kit maps onto [`StreamEvent`], the host
//! vocabulary every kit shares.
//!
//! Image blocks map to Anthropic's base64 source blocks like the OpenAI kit's
//! vision parts. Thinking signatures are the decoder's business (see
//! [`super::stream`]): each thinking block opens and closes through the
//! `thinking-start` / `thinking-signature` vendor events, and replay resends one
//! block per signature (gh #641).

use lca_protocol::{CompletionRequest, ContentBlock, MessageRole, ToolSpec};

/// Prompt-cache breakpoint both kits understand: Anthropic's ephemeral
/// marker, attached to the system prompt, the last message block, and
/// the last tool declaration when the caller opts in (pi's cache
/// injection points).
fn breakpoint() -> serde_json::Value {
    serde_json::json!({"type": "ephemeral"})
}

/// The wire's grammar for `/v1/messages`: **one message per role run** (gh #624).
///
/// Anthropic rejects two messages of the same role in a row, and the adjacent
/// shape is not exotic - it is the normal shape of four things:
///
/// * an assistant with **parallel** tool calls: `assemble_with` produces one
///   `Tool` message per result, so the wire would carry `user`, `user`;
/// * a **compaction**: the summary is a `user` message, and the next turn's prompt
///   is another;
/// * a **skill** injection and an instruction diff, both `user`;
/// * a **steer**, which lands between the model's tool result and the next user
///   message.
///
/// Each of those was a guaranteed HTTP 400 (`roles must alternate`). The builder
/// therefore holds one pending turn and merges a run of the same role into it,
/// with the one ordering rule the API also states: **`tool_result` blocks lead
/// the user message they join** (they must follow their `tool_use` immediately),
/// and thinking blocks lead an assistant message (gh #335).
///
/// A `System` message that is not the request's leading one is dropped: the system
/// prompt travels in the body's `system` field, Anthropic has no mid-conversation
/// system role, and every in-tree producer that needs to say something mid-turn
/// (instructions, skills, compaction, steers) appends a `User` message instead
/// (`lca_core::instructions`, the skill tool, `lca_core::assemble`).
pub fn build_messages_body(
    request: &CompletionRequest,
    system: &str,
    model: &str,
    max_tokens: u32,
    cache_breakpoints: bool,
) -> serde_json::Value {
    build_messages_body_with(
        request,
        system,
        model,
        max_tokens,
        cache_breakpoints,
        Thinking::Budget,
    )
}

/// How a model is told to think (gh #732).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thinking<'a> {
    /// `enabled` with the host's token budget: Claude 4.5.
    Budget,
    /// `adaptive`: `display: summarized` or `omitted`, with the binding rule
    /// that drops a stale thinking block after a client-side rewrite.
    Adaptive {
        /// Effort level (`low`..`max`); `None` leaves the model's default.
        effort: Option<&'a str>,
        /// Whether the API returns summarized thinking text.
        show: bool,
    },
    /// `disabled`; earlier thinking blocks are left out of the request.
    Off,
}

/// [`build_messages_body`] with an explicit [`Thinking`] mode (gh #732).
pub fn build_messages_body_with(
    request: &CompletionRequest,
    system: &str,
    model: &str,
    max_tokens: u32,
    cache_breakpoints: bool,
    thinking: Thinking<'_>,
) -> serde_json::Value {
    let replay_thinking = !matches!(thinking, Thinking::Off);
    let system_value = if system.is_empty() {
        serde_json::Value::Null
    } else if cache_breakpoints {
        serde_json::json!([{"type": "text", "text": system, "cache_control": breakpoint()}])
    } else {
        serde_json::json!(system)
    };
    let mut turns = Turns::default();
    for message in &request.messages {
        match message.role {
            MessageRole::System => {}
            MessageRole::User => {
                let blocks = content_blocks(&message.content, replay_thinking);
                if blocks.is_empty() {
                    continue;
                }
                // No breakpoint here: see the single post-loop anchor below.
                // gh #334: planting one per user message grew the count
                // linearly with history and broke Anthropic's 4-cap.
                turns.push(Role::User, blocks);
            }
            MessageRole::Assistant => {
                let mut blocks = content_blocks(&message.content, replay_thinking);
                for call in &message.tool_calls {
                    let input: serde_json::Value =
                        serde_json::from_str(&call.arguments).unwrap_or(serde_json::json!({}));
                    blocks.push(serde_json::json!({
                        "type": "tool_use",
                        "id": call.call_id,
                        "name": call.name,
                        "input": input,
                    }));
                }
                if blocks.is_empty() {
                    continue;
                }
                turns.push(Role::Assistant, blocks);
            }
            MessageRole::Tool => {
                let text: String = message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                // Gh #113: images serialize natively inside the
                // tool result (the text+image block array); text-only
                // results keep the string form.
                let has_image = message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::Image { .. }));
                let content = if has_image {
                    let mut blocks = Vec::new();
                    if !text.is_empty() {
                        blocks.push(serde_json::json!({ "type": "text", "text": text }));
                    }
                    for block in &message.content {
                        if let ContentBlock::Image { media_type, bytes } = block {
                            blocks.push(serde_json::json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": media_type,
                                    "data": lca_protocol::base64_encode(bytes),
                                },
                            }));
                        }
                    }
                    serde_json::Value::Array(blocks)
                } else {
                    serde_json::Value::String(text)
                };
                turns.push(
                    Role::User,
                    vec![serde_json::json!({
                        "type": "tool_result",
                        "tool_use_id": message.tool_call_id.as_deref().unwrap_or(""),
                        "content": content,
                    })],
                );
            }
        }
    }
    let mut messages = turns.finish();
    // gh #334: pi's THIRD cache anchor — the final block of the LAST
    // serialized message — attached once, here, rather than inside the
    // loop. This is deliberately outside the role match so a request whose
    // last message is a tool result (serialized as `role: user` +
    // `tool_result`, which the old code never reached) still gets it.
    //
    // Anthropic caps a request at FOUR `cache_control` breakpoints; this
    // plus the system prompt and the last tool declaration is three, which
    // leaves headroom. Do not attach another here.
    if cache_breakpoints
        && let Some(last_message) = messages.last_mut()
        && let Some(last_block) = last_message["content"]
            .as_array_mut()
            .and_then(|blocks| blocks.last_mut())
    {
        last_block["cache_control"] = breakpoint();
    }
    let mut tools: Vec<serde_json::Value> = request.tools.iter().map(tool_declaration).collect();
    if cache_breakpoints && let Some(last) = tools.last_mut() {
        last["cache_control"] = breakpoint();
    }
    let mut body = serde_json::json!({
        "model": model,
        "max_tokens": max_tokens,
        "stream": true,
        "messages": messages,
    });
    if !system_value.is_null() {
        body["system"] = system_value;
    }
    if !tools.is_empty() {
        body["tools"] = serde_json::Value::Array(tools);
    }
    match thinking {
        Thinking::Budget => {
            // gh #41: the host resolves the turn's level to a token budget
            // (`thinking-budget-tokens` extra); budget-taking vendors send it
            // as `thinking.enabled`, clamped so at least 1024 tokens remain
            // for the answer under the shared ceiling (pi's `MIN_ANSWER_TOKENS`
            // rule). No budget extra means no `thinking` key.
            //
            // gh #641: the vendor's own floor is 1024, so a request whose ceiling left
            // less room than that (`max_tokens < 2048`) used to send `budget_tokens` of
            // 0..1023 and be rejected. The budget now never drops below the API floor,
            // and the ceiling is raised to the smallest legal thinking request (2048)
            // when the caller's was smaller - the answer keeps its 1024-token room, and
            // a legal budget is never silently dropped.
            if let Some(budget) = request
                .extras
                .get("thinking-budget-tokens")
                .and_then(|value| value.parse::<u64>().ok())
            {
                const MIN_THINKING_BUDGET: u64 = 1024;
                const MIN_ANSWER_TOKENS: u64 = 1024;
                let ceiling = u64::from(max_tokens).max(MIN_THINKING_BUDGET + MIN_ANSWER_TOKENS);
                let budget = budget
                    .max(MIN_THINKING_BUDGET)
                    .min(ceiling - MIN_ANSWER_TOKENS);
                body["max_tokens"] = serde_json::json!(ceiling);
                body["thinking"] = serde_json::json!({
                    "type": "enabled",
                    "budget_tokens": budget,
                });
            }
        }
        Thinking::Adaptive { effort, show } => {
            body["thinking"] = serde_json::json!({
                "type": "adaptive",
                "display": if show { "summarized" } else { "omitted" },
                "block_binding": {"prefix_mismatch_behavior": "drop_block"},
            });
            if let Some(effort) = effort {
                body["output_config"] = serde_json::json!({"effort": effort});
            }
        }
        Thinking::Off => {
            body["thinking"] = serde_json::json!({"type": "disabled"});
        }
    }
    body
}

/// Which wire role a run of messages belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Runs of `user` and `tool` messages.
    User,
    /// Runs of assistant messages (text, thinking, and tool_use blocks).
    Assistant,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }
}

/// The pending-turn state machine `build_messages_body` writes through (gh #624).
///
/// Holding one turn is what makes "one message per role run" a property of the
/// builder rather than a rule every producer has to remember.
#[derive(Default)]
struct Turns {
    messages: Vec<serde_json::Value>,
    pending: Option<(Role, Vec<serde_json::Value>)>,
}

impl Turns {
    /// Add blocks to the current turn, starting a new one when the role changes.
    fn push(&mut self, role: Role, blocks: Vec<serde_json::Value>) {
        if blocks.is_empty() {
            return;
        }
        match &mut self.pending {
            Some((held, held_blocks)) if *held == role => held_blocks.extend(blocks),
            _ => {
                self.flush();
                self.pending = Some((role, blocks));
            }
        }
    }

    /// Serialize the pending turn, ordering its blocks the way the API requires.
    fn flush(&mut self) {
        let Some((role, mut blocks)) = self.pending.take() else {
            return;
        };
        // Stable, so relative order survives inside each class.
        match role {
            // `tool_result` blocks must come first in the user message they
            // follow (Anthropic's rule); everything else keeps its order.
            Role::User => blocks.sort_by_key(|block| {
                block.get("type").and_then(|t| t.as_str()) != Some("tool_result")
            }),
            // Thinking blocks must precede all other assistant content (gh #335).
            Role::Assistant => blocks.sort_by_key(|block| {
                !matches!(
                    block.get("type").and_then(|t| t.as_str()),
                    Some("thinking" | "redacted_thinking")
                )
            }),
        }
        self.messages.push(serde_json::json!({
            "role": role.as_str(),
            "content": blocks,
        }));
    }

    /// Finish the run and hand back the wire's message list.
    fn finish(mut self) -> Vec<serde_json::Value> {
        self.flush();
        self.messages
    }
}

/// One message's content blocks in the Messages shape.
///
/// gh #335: Anthropic requires `thinking`/`redacted_thinking` blocks to
/// PRECEDE every other assistant content block — a replay that puts text
/// first is rejected with "thinking blocks must precede all other content
/// blocks". So reasoning is emitted first (relative order preserved,
/// signatures verbatim), then the merged text, then images. The merged
/// text shape is kept: only the *ordering* is the API's requirement.
fn content_blocks(content: &[ContentBlock], replay_thinking: bool) -> Vec<serde_json::Value> {
    let mut blocks = Vec::new();
    if replay_thinking {
        for block in content {
            if let ContentBlock::Reasoning {
                reasoning,
                signature,
            } = block
            {
                // gh #41: replay resends the thinking verbatim with its
                // signature; a signature over redacted (empty) text
                // travels as `redacted_thinking`, pi's shape, so the
                // vendor accepts the transcript.
                //
                // Gh #732: a thinking block that closed with no text carries
                // `empty-thinking:` in front of its signature; that replays as
                // an empty signed `thinking` block, while a stored redacted
                // block (no prefix) keeps its old shape.
                match signature {
                    Some(signature) if reasoning.is_empty() => {
                        if let Some(real) = signature.strip_prefix("empty-thinking:") {
                            blocks.push(serde_json::json!({
                                "type": "thinking",
                                "thinking": "",
                                "signature": real,
                            }));
                        } else {
                            blocks.push(serde_json::json!({
                                "type": "redacted_thinking",
                                "data": signature,
                            }));
                        }
                    }
                    Some(signature) => {
                        blocks.push(serde_json::json!({
                            "type": "thinking",
                            "thinking": reasoning,
                            "signature": signature,
                        }));
                    }
                    // Unsigned reasoning never goes back on the wire:
                    // resending thinking without its signature is what
                    // signature-requiring vendors reject.
                    None => {}
                }
            }
        }
    }
    let text: String = content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    if !text.is_empty() {
        blocks.push(serde_json::json!({"type": "text", "text": text}));
    }
    for block in content {
        if let ContentBlock::Image { media_type, bytes } = block {
            blocks.push(serde_json::json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": media_type,
                    "data": lca_protocol::base64_encode(bytes),
                },
            }));
        }
    }
    blocks
}

/// One tool declaration in the Messages shape.
fn tool_declaration(tool: &ToolSpec) -> serde_json::Value {
    serde_json::json!({
        "name": tool.name,
        "description": tool.description,
        "input_schema": tool.parameters,
    })
}

/// The beta enabling cache-preserving mid-conversation tool changes
/// (gh #201, pi's port of Anthropic's `inline-tools-2026-09-15`): the
/// extension (#183) sends it as the `anthropic-beta` header when the
/// frozen list below is in play.
pub const INLINE_TOOLS_BETA: &str = "inline-tools-2026-09-15";

/// The stable placeholder freezing the top-level tool list (gh #201):
/// pi's name verbatim (wire-visible), so the cached prefix survives
/// tools that arrive later.
pub const DEFERRED_PLACEHOLDER: &str = "__pi_deferred_placeholder__";

/// The frozen top-level tool list (gh #201): the turn-one
/// declarations plus the deferred placeholder, byte-stable across
/// every later turn. Tools introduced later never touch this list —
/// they travel as system `tool_addition` blocks, and removals as
/// `tool_removal` blocks, so the prompt-cache prefix never
/// invalidates. The extension (#183) snapshots this once and sends
/// the `INLINE_TOOLS_BETA` header with it.
pub fn frozen_tools(tools: &[ToolSpec]) -> Vec<serde_json::Value> {
    let mut frozen: Vec<serde_json::Value> = tools.iter().map(tool_declaration).collect();
    frozen.push(serde_json::json!({
        "name": DEFERRED_PLACEHOLDER,
        "defer_loading": true,
    }));
    frozen
}

/// A mid-conversation tool definition for a system message (gh #201):
/// the full definition by value at the exact turn it arrives.
pub fn tool_addition_block(tool: &ToolSpec) -> serde_json::Value {
    serde_json::json!({
        "type": "tool_addition",
        "tool": {
            "type": "tool_definition",
            "definition": {
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            },
        },
    })
}

/// A mid-conversation tool removal for a system message (gh #201): a
/// reference by name, leaving the frozen list untouched.
pub fn tool_removal_block(name: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "tool_removal",
        "tool": {
            "type": "tool_reference",
            "name": name,
        },
    })
}
