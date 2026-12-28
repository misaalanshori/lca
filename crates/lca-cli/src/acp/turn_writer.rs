//! Everything one turn sends to the client, in order (gh #738). The worker's
//! loop and the permission question both write through it, so neither can
//! overtake the other.

use std::sync::Arc;
use std::time::Instant;

use lca_core::TurnEvent;
use tokio::sync::broadcast::error::TryRecvError;

use super::Out;
use super::mapping::{self, TurnMapping};

/// One turn's ordered writer: event mapping, live-output schedule and the
/// permission question's place in the same stream.
pub(crate) struct TurnWriter {
    events: tokio::sync::broadcast::Receiver<TurnEvent>,
    mapping: TurnMapping,
    session_id: String,
    out: Arc<Out>,
}

impl TurnWriter {
    /// Wrap the subscription that feeds this turn and the one stdout writer.
    pub(crate) fn new(
        events: tokio::sync::broadcast::Receiver<TurnEvent>,
        session_id: String,
        out: Arc<Out>,
    ) -> TurnWriter {
        TurnWriter {
            events,
            mapping: TurnMapping::default(),
            session_id,
            out,
        }
    }

    /// Write every event that is queued now. `Lagged` is skipped, `Empty` and
    /// `Closed` end it.
    pub(crate) fn drain(&mut self) {
        let now = Instant::now();
        loop {
            match self.events.try_recv() {
                Ok(event) => self.write_event(&event, now),
                Err(TryRecvError::Lagged(_)) => continue,
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
    }

    fn write_event(&mut self, event: &TurnEvent, now: Instant) {
        if let Some(update) = self.mapping.on_event(event, now) {
            self.out
                .line(mapping::session_update(&self.session_id, update));
        }
    }

    /// Write live output that is due, and leave the schedule for the next one.
    pub(crate) fn flush_due(&mut self, now: Instant) {
        for update in self.mapping.flush_due(now) {
            self.out
                .line(mapping::session_update(&self.session_id, update));
        }
    }

    /// When the earliest waiting live output is due.
    pub(crate) fn next_flush(&self) -> Option<Instant> {
        self.mapping.next_flush()
    }

    /// The open call a permission question belongs to, when there is one.
    pub(crate) fn asking_call(&self) -> Option<&str> {
        self.mapping.asking_call()
    }

    /// Write one `session/update` object through the turn's ordered stream.
    pub(crate) fn write_update(&self, update: String) {
        self.out
            .line(mapping::session_update(&self.session_id, update));
    }

    /// The last surfaced error, if any, for the terminal update's metadata.
    pub(crate) fn error(&self) -> Option<String> {
        self.mapping.error().map(str::to_string)
    }
}
