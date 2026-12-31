//! Live mid-stream guard consultation (gh #194).
//!
//! The host asks enabled `hooks-stream-guard` extensions whether the current
//! bounded text tail trips a rule, once per text delta. The first trip wins:
//! the caller stops the stream like a user cancel, and this module records
//! the notice and queues the reminder as a follow-up in the existing
//! steer/follow-up queue. A failing, trapped, slow or malformed guard is
//! skipped for the rest of that stream with one notice and the stream
//! continues (fail-open). With no guard registered, the caller pays one
//! registry scan per provider attempt and no per-delta await.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use lca_ext_abi::ExtensionDispatch;
use lca_protocol::{
    FORMAT_VERSION, QueuedMessage, Record, StreamGuardTrip, StreamGuardVerdict, SubmitMode,
    TurnEvent,
};

use crate::TurnSink;
use crate::turn::Agent;

/// Bytes of text tail handed to a live guard. Matches the extension's own
/// bounded matcher window, so a pattern split across deltas stays visible.
pub const STREAM_GUARD_TAIL_BYTES: usize = 4096;

/// New bytes appended between consults. Bounds one candidate tail to at most
/// `TAIL_BYTES + CHUNK_BYTES = 6 KiB`, so a huge delta is still scanned in the
/// head before anything is trimmed (gh #634's rule).
const STREAM_GUARD_CHUNK_BYTES: usize = 2048;

/// Per-consult wall-clock bound. A guard that exceeds it is failed open: the
/// stream keeps going and that guard is not consulted again for this stream.
pub const STREAM_GUARD_TIMEOUT: Duration = Duration::from_millis(200);

/// Total time spent consulting guards in one provider attempt. A stream that
/// burns this budget fails its remaining guards open with one notice, so slow
/// consults never add unbounded latency to a long stream.
pub const STREAM_GUARD_BUDGET: Duration = Duration::from_secs(1);

/// One provider attempt's live guard state.
pub(super) struct StreamGuardRun {
    guards: Vec<Arc<dyn ExtensionDispatch>>,
    failed: HashSet<String>,
    tail: String,
    window_dropped: bool,
    active: bool,
    spent: Duration,
}

impl StreamGuardRun {
    /// Bind to the enabled guard handles captured at attempt start.
    pub(super) fn new(guards: Vec<Arc<dyn ExtensionDispatch>>) -> StreamGuardRun {
        let active = !guards.is_empty();
        StreamGuardRun {
            guards,
            failed: HashSet::new(),
            tail: String::new(),
            window_dropped: false,
            active,
            spent: Duration::ZERO,
        }
    }

    /// Whether any guard is still worth consulting (false = zero-guard fast path).
    pub(super) fn active(&self) -> bool {
        self.active
    }

    /// Fold one text delta into the bounded tail and consult the guards.
    /// Returns true when a rule tripped (the caller cancels the stream).
    pub(super) async fn feed(
        &mut self,
        agent: &Agent<'_>,
        sink: &mut dyn TurnSink,
        delta: &str,
    ) -> bool {
        if !self.active || delta.is_empty() {
            return false;
        }
        let mut start = 0;
        while start < delta.len() {
            let mut end = (start + STREAM_GUARD_CHUNK_BYTES).min(delta.len());
            while end > start && !delta.is_char_boundary(end) {
                end -= 1;
            }
            if end == start {
                end = delta[start..]
                    .char_indices()
                    .nth(1)
                    .map_or(delta.len(), |(offset, _)| start + offset);
            }
            self.tail.push_str(&delta[start..end]);
            if self.consult(agent, sink).await {
                self.active = false;
                return true;
            }
            self.trim_tail();
            if !self.active {
                return false;
            }
            start = end;
        }
        false
    }

    /// Consult each non-failed guard in registration order; the first trip
    /// wins and the remaining guards are not called.
    async fn consult(&mut self, agent: &Agent<'_>, sink: &mut dyn TurnSink) -> bool {
        let guards = self.guards.clone();
        for handle in &guards {
            let name = handle.name().to_string();
            if self.failed.contains(&name) {
                continue;
            }
            let started = std::time::Instant::now();
            let outcome = lca_tools::rt::timeout(
                STREAM_GUARD_TIMEOUT,
                handle.stream_guard_check(&self.tail, self.window_dropped),
            )
            .await;
            self.spent += started.elapsed();
            match outcome {
                Ok(Ok(StreamGuardVerdict::Continue)) => {}
                Ok(Ok(StreamGuardVerdict::Trip(trip))) => {
                    self.record_trip(agent, sink, &name, &trip);
                    return true;
                }
                Ok(Err(err)) => self.fail_guard(agent, sink, &name, &err.to_string()),
                Err(_) => self.fail_guard(agent, sink, &name, "timed out"),
            }
            if self.spent >= STREAM_GUARD_BUDGET {
                let remaining: Vec<String> = self
                    .guards
                    .iter()
                    .map(|guard| guard.name().to_string())
                    .filter(|name| !self.failed.contains(name))
                    .collect();
                for name in remaining {
                    self.fail_guard(
                        agent,
                        sink,
                        &name,
                        "exceeded the per-turn stream-guard budget",
                    );
                }
                break;
            }
        }
        false
    }

    /// One notice for the first failure of a guard, then skip it for the rest
    /// of this stream. The stream continues either way (fail-open).
    fn fail_guard(
        &mut self,
        _agent: &Agent<'_>,
        sink: &mut dyn TurnSink,
        name: &str,
        reason: &str,
    ) {
        if !self.failed.insert(name.to_string()) {
            return;
        }
        self.active = self
            .guards
            .iter()
            .any(|handle| !self.failed.contains(handle.name()));
        tracing::warn!(
            extension = name,
            reason,
            "live stream guard failed; continuing without it"
        );
        sink.on_event(TurnEvent::ExtensionEvent {
            extension: name.to_string(),
            event: "error".to_string(),
            detail: format!("live stream guard failed; continuing without it: {reason}"),
        });
    }

    /// The trip's visible notice, session record, debug event and queued
    /// follow-up. The notice carries the rule id and reminder, never the
    /// matched stream text.
    fn record_trip(
        &self,
        agent: &Agent<'_>,
        sink: &mut dyn TurnSink,
        extension: &str,
        trip: &StreamGuardTrip,
    ) {
        crate::lock(&agent.config.steer).push(QueuedMessage {
            text: trip.reminder.clone(),
            mode: SubmitMode::FollowUp,
        });
        let detail = format!(
            "stream guard rule `{}` tripped; the stream was stopped and the reminder was queued for the next turn: {}",
            trip.rule_id, trip.reminder
        );
        let _ = agent.store.append(
            agent.session,
            Record::ExtensionEvent {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: lca_session::new_record_id(),
                parent: None,
                extension: extension.to_string(),
                event: "stream-guard-trip".to_string(),
                detail: detail.clone(),
            },
        );
        lca_debug::core::event(
            "stream_guard.trip",
            &format!("extension={extension} rule={}", trip.rule_id),
        );
        sink.on_event(TurnEvent::ExtensionEvent {
            extension: extension.to_string(),
            event: "notice".to_string(),
            detail,
        });
    }

    /// Keep the tail bounded at a char boundary; mark that its front is gone.
    fn trim_tail(&mut self) {
        if self.tail.len() <= STREAM_GUARD_TAIL_BYTES {
            return;
        }
        let mut cut = self.tail.len() - STREAM_GUARD_TAIL_BYTES;
        while cut < self.tail.len() && !self.tail.is_char_boundary(cut) {
            cut += 1;
        }
        self.tail.drain(..cut);
        self.window_dropped = true;
    }
}
