//! The turn's exits, record-tail anchoring and steer drain, plus the user
//! message's `hooks-message` finalization (gh #4).
//!
//! Split from `turn/mod.rs` (gh #548's module partition, gate 11's 700-line
//! headroom row): these methods are the turn's edge helpers, not the loop
//! skeleton, and an inherent `impl` may be spread across files, so every
//! method keeps the path it had. `turn_body` and `turn_rounds` stay in
//! `mod.rs`.

use lca_protocol::{FORMAT_VERSION, Record, StopReason, TurnEvent};

use super::TurnStep;
use super::frames::TurnEnd;
use crate::{Agent, TurnSink};

impl Agent<'_> {
    /// Gh #4: `hooks-message` fires for the user message as it is finalized,
    /// before the first request is assembled from the log, so a hook can stamp
    /// the current turn's time onto the input the model reads. A replacement
    /// lands as an append-only edit keeping the record's role and identity,
    /// exactly like the assistant path in `persist`.
    ///
    /// # Errors
    ///
    /// The store's refusal sentence when the appended edit cannot land; the
    /// turn ends as an internal failure rather than continuing on a log that
    /// disagrees with the hook's answer.
    pub(super) async fn finalize_user_message(
        &self,
        record_id: &str,
        input: &str,
    ) -> Result<(), String> {
        if let Some(replacement) = self
            .config
            .extensions
            .message_end_replacement("user", input)
            .await
        {
            self.store
                .append(
                    self.session,
                    Record::ContextEdit {
                        v: FORMAT_VERSION,
                        ts: lca_session::now_ms(),
                        id: lca_session::new_record_id(),
                        parent: None,
                        target_id: record_id.to_string(),
                        replacement: Some(replacement),
                    },
                )
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    /// The cancellation exit: the turn ends `Ok` with `Cancelled`, keeping
    /// every record already written (and, from the wrapper, the usage the
    /// interrupted round had already been billed for).
    pub(super) fn cancelled(&self) -> TurnEnd {
        TurnEnd::ok(StopReason::Cancelled)
    }

    /// The parent the turn's next record should name (gh #625 §2): the last
    /// record **this turn** wrote, or `None` for the very first one (the store
    /// stamps from the log's tip, which is the same record when nothing has
    /// landed in between).
    pub(super) fn own_parent(&self) -> lca_session::Result<Option<String>> {
        let Some(anchor) = crate::lock(&self.own_tail).clone() else {
            return Ok(None);
        };
        // A compaction that landed during this turn continues the chain and must
        // stay on it (its summary replaces records the model needs); a branch
        // summary navigated away and must not.
        let continuing = self.store.continuing_tip(self.session, &anchor, 16)?;
        Ok(Some(continuing.unwrap_or(anchor)))
    }

    /// Remember a record the turn just wrote, so the next one links to it.
    pub(super) fn note_own(&self, id: &str) {
        *crate::lock(&self.own_tail) = Some(id.to_string());
    }

    /// Write a `message_end` replacement as the turn's next record (gh #45, gh #719):
    /// linked and remembered like every other record, so what follows stays behind it.
    pub(super) fn append_edit(&self, target_id: &str, replacement: String) -> TurnStep<()> {
        let parent = match self.own_parent() {
            Ok(parent) => parent,
            Err(err) => {
                return TurnStep::End(self.fail(
                    StopReason::Error,
                    format!("cannot read the session log: {err}"),
                ));
            }
        };
        let id = lca_session::new_record_id();
        let edit = Record::ContextEdit {
            v: FORMAT_VERSION,
            ts: lca_session::now_ms(),
            id: id.clone(),
            parent,
            target_id: target_id.to_string(),
            replacement: Some(replacement),
        };
        if let Err(err) = self.store.append(self.session, edit) {
            return TurnStep::End(self.fail(
                StopReason::Error,
                format!("cannot write to the session log: {err}"),
            ));
        }
        self.note_own(&id);
        TurnStep::Continue(())
    }

    /// Whether a queued steer is waiting (gh #621 §4): the settle point asks
    /// this before ending the turn, and the answer is the loop's own boundary
    /// condition, not a copy of the queue's lock discipline.
    pub(super) fn steer_waiting(&self) -> bool {
        !crate::lock(&self.config.steer).is_empty()
    }

    /// Drain the steering queue into user records at this boundary
    /// (ADR-0038): each steered message extends the message list the way any
    /// user message does, so the stable cache prefix keeps its value.
    /// Gh #76: `OneAtATime` drains the first waiting message and leaves
    /// the rest queued, in order; `All` flushes everything (historical).
    pub(super) fn drain_steer(&self, sink: &mut dyn TurnSink) -> TurnStep<()> {
        let steered: Vec<lca_protocol::QueuedMessage> = {
            let mut queue = crate::lock(&self.config.steer);
            match self.config.steering_mode {
                lca_protocol::QueueMode::All => std::mem::take(&mut *queue),
                lca_protocol::QueueMode::OneAtATime => {
                    if queue.is_empty() {
                        Vec::new()
                    } else {
                        vec![queue.remove(0)]
                    }
                }
            }
        };
        for message in steered {
            let marker = message.mode.marker().to_string();
            // Gh #258: the drain (counts and markers, never text).
            lca_debug::core::event("steer.drain", &format!("marker={marker}"));
            if let Err(err) = self.store.append(
                self.session,
                Record::User {
                    v: FORMAT_VERSION,
                    ts: lca_session::now_ms(),
                    id: lca_session::new_record_id(),
                    parent: None,
                    content: message.text.clone(),
                    attachments: Vec::new(),
                    queue: Some(marker.clone()),
                },
            ) {
                return TurnStep::End(self.fail(
                    StopReason::Error,
                    format!("cannot write to the session log: {err}"),
                ));
            }
            sink.on_event(TurnEvent::UserInjected {
                text: message.text,
                mode: marker,
            });
        }
        TurnStep::Continue(())
    }
}
