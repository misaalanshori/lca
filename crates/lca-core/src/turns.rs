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
use lca_tools::{TurnIdentity, TurnMessage, TurnSource};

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

impl StoreTurns {
    /// The active branch's records, or a logged failure mapped to `None`
    /// (the ABI has no error channel for these queries).
    fn active_records(&self) -> Option<Vec<Record>> {
        let session = crate::lock(&self.session).clone();
        match self.store.branch_records(&session) {
            Ok(records) => Some(records),
            Err(err) => {
                lca_debug::core::event(
                    "session-turns",
                    &format!("cannot read the active branch for turn identity: {err}"),
                );
                None
            }
        }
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

    fn current_turn(&self) -> Option<TurnIdentity> {
        let records = self.active_records()?;
        turn_identities(&records).pop()
    }

    fn turn_at(&self, number: u32) -> Option<TurnIdentity> {
        if number == 0 {
            return None;
        }
        let records = self.active_records()?;
        turn_identities(&records)
            .into_iter()
            .find(|identity| identity.number == number)
    }

    fn turn_of_record(&self, record_id: &str) -> Option<TurnIdentity> {
        let records = self.active_records()?;
        turn_identity_of_record(&records, record_id)
    }
}

/// Every turn on an active-branch record list, oldest first (gh #667): one
/// non-steer `User` record per turn, with its branch-local 1-based number and
/// stable record id. Steering messages injected mid-turn stay in their turn.
#[must_use]
pub fn turn_identities(records: &[Record]) -> Vec<TurnIdentity> {
    let mut out = Vec::new();
    for record in records {
        if let Record::User { id, queue, .. } = record
            && queue.as_deref() != Some("steer")
        {
            let number = u32::try_from(out.len() + 1).unwrap_or(u32::MAX);
            out.push(TurnIdentity {
                number,
                record_id: id.clone(),
            });
        }
    }
    out
}

/// The active-branch turn at 1-based `number` (gh #667).
#[must_use]
pub fn turn_identity_at(records: &[Record], number: u32) -> Option<TurnIdentity> {
    if number == 0 {
        return None;
    }
    turn_identities(records)
        .into_iter()
        .find(|identity| identity.number == number)
}

/// The active-branch turn containing `record_id` (gh #667): a user record
/// names the turn it starts; an assistant/tool/custom record names the latest
/// preceding non-steer user turn. `None` before the first user record or when
/// the record is not on this branch.
#[must_use]
pub fn turn_identity_of_record(records: &[Record], record_id: &str) -> Option<TurnIdentity> {
    let mut current: Option<TurnIdentity> = None;
    let mut number = 0u32;
    for record in records {
        if let Record::User { id, queue, .. } = record
            && queue.as_deref() != Some("steer")
        {
            number = number.saturating_add(1);
            current = Some(TurnIdentity {
                number,
                record_id: id.clone(),
            });
        }
        if record.id() == Some(record_id) {
            return current;
        }
    }
    None
}

/// `records` grouped into display turns, oldest first: a turn starts at a user
/// message and runs until the next one. System messages are dropped (the host's
/// own instruction is not conversation, see the module doc).
pub(crate) fn display_turns(records: &[Record]) -> Vec<Vec<TurnMessage>> {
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
    turns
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
    let turns = display_turns(records);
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
        role: message.role,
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
