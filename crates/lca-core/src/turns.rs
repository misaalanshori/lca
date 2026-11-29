//! The session-turn feed (gh #354, ADR-0052): the display view's records as the
//! flat messages a command guest reads.
//!
//! `/handoff`'s first pipeline step is a snapshot of the conversation, and
//! `command.run(argument)` carries only the inline argument. The channel is the
//! `lca:host/session-turns` import; this module is the host's answer, and it is
//! built **over the display view** rather than over a second log reader:
//!
//! * `SessionStore::read_with(.., ViewMode::Display)` follows the tip's
//!   ancestry (an abandoned branch is not part of the conversation, FR-SESS-11)
//!   and substitutes compaction summaries for the ranges they replaced;
//! * [`assemble_with`] applies context edits (its pre-scan), groups tool calls
//!   onto the assistant message that asked for them, and heals a dangling call
//!   (a turn that died mid-batch) exactly as it does for the model.
//!
//! Reusing that pair is the whole point: a second reader would be a second set
//! of rules, and the day the two disagreed the handoff document would describe a
//! conversation the agent never had.
//!
//! ## What the feed deliberately does not carry
//!
//! **Reasoning.** [`TurnMessage::text`] is built from `text` blocks only, so a
//! model's private reasoning (and its replay signature) cannot reach a document
//! a guest writes to disk. That is a product decision, not an accident of the
//! flattening: see ADR-0052's "reasoning is filtered" section, and
//! `the_feed_carries_the_turn_and_not_its_reasoning` row pins it positively (the
//! turn is present, its reasoning is not).
//!
//! **The system prompt.** It is not conversation: it is the host's own
//! instruction, rewritten per turn, and a handoff document quoting it would
//! publish the agent's runtime configuration into the workspace.
//!
//! ## The bound
//!
//! This module does not clamp: [`lca_tools::Capabilities::recent_turns`] owns
//! [`lca_tools::MAX_TURNS`], [`lca_tools::MAX_TURN_TEXT`] and
//! [`lca_tools::MAX_FEED_TEXT`], because a bound belongs at the trust boundary
//! and a source cannot be trusted to enforce its own. That is also why this
//! returns **turns** rather than one flat list: the engine's byte budget must
//! keep whole turns, so the grouping has to survive the crossing. The numbers,
//! and the measurement behind them, are documented there.

use std::sync::Arc;

use lca_protocol::{ChatMessage, ContentBlock, MessageRole, Record};
use lca_session::{Session, SessionStore, ViewMode};
use lca_tools::{TurnMessage, TurnSource};

/// The turn source over the session the interface already holds (gh #354).
///
/// Reads through the **current** session handle at call time, so `/resume`,
/// `/tabs` and a fork all feed from where the reader actually is - the source is
/// installed once and never needs reinstalling after a switch.
pub struct StoreTurns {
    store: Arc<SessionStore>,
    session: Arc<std::sync::Mutex<Session>>,
}

impl StoreTurns {
    /// Build a source over the store and the live session cell.
    pub fn new(store: Arc<SessionStore>, session: Arc<std::sync::Mutex<Session>>) -> StoreTurns {
        StoreTurns { store, session }
    }
}

impl TurnSource for StoreTurns {
    fn recent_turns(&self, max_turns: usize) -> Vec<Vec<TurnMessage>> {
        let session = crate::lock(&self.session).clone();
        match self.store.read_with(&session, ViewMode::Display) {
            Ok(read) => recent_turns(&read.records, max_turns),
            Err(err) => {
                // The ABI's function has no error channel (an empty session and
                // an unreadable one answer the same thing to a guest), so the
                // failure goes where internal detail belongs: the diagnostic
                // log, under this crate's domain.
                lca_debug::core::event(
                    "session-turns",
                    &format!("cannot read the session for the turn feed: {err}"),
                );
                Vec::new()
            }
        }
    }
}

/// The most recent `max_turns` display turns of `records`, oldest first, each
/// turn a list of its messages (gh #354).
///
/// A **turn** starts at a user message and runs until the next one, so an
/// assistant reply and the tool traffic it caused belong to the request that
/// caused them - which is the unit a reader means by "turn", and the unit a fork
/// point lands on. Records before the first user message (an orphan assistant
/// reply, which only a hand-built log produces) are their own turn so nothing is
/// invented away.
pub fn recent_turns(records: &[Record], max_turns: usize) -> Vec<Vec<TurnMessage>> {
    if max_turns == 0 {
        return Vec::new();
    }
    // The system prompt is the host's own instruction, not conversation (see the
    // module doc), so it is passed empty and dropped below.
    let messages = crate::assemble::assemble_with(records, "", &|_| None).messages;
    let mut turns: Vec<Vec<TurnMessage>> = Vec::new();
    for message in messages {
        if message.role == MessageRole::System {
            continue;
        }
        if message.role == MessageRole::User || turns.is_empty() {
            turns.push(Vec::new());
        }
        let flat = flatten(&message);
        if let Some(turn) = turns.last_mut() {
            turn.push(flat);
        }
    }
    // One rule for "which turns", in one place: build them all, keep the tail.
    // (Measured: on a 2,000-turn session the build is 13 ms against the display
    // read's 1.6 s, so slicing the *records* first would buy nothing and would
    // need its own orphan rule. The numbers live on `MAX_TURNS`.)
    let start = turns.len().saturating_sub(max_turns);
    turns.into_iter().skip(start).collect()
}

/// One assembled message -> the feed's flat shape: text blocks only, so
/// reasoning never reaches a guest (ADR-0052).
fn flatten(message: &ChatMessage) -> TurnMessage {
    TurnMessage {
        role: match message.role {
            MessageRole::System => "system",
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::Tool => "tool",
        }
        .to_string(),
        text: message
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                ContentBlock::Reasoning { .. }
                | ContentBlock::Image { .. }
                | ContentBlock::ToolCall { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        tool_calls: message.tool_calls.clone(),
        tool_call_id: message.tool_call_id.clone(),
    }
}
