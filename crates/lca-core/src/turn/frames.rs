//! The turn's framing contract as a state machine (gh #621).
//!
//! `docs/headless.md`'s event table is a **pairing** contract, not a list of
//! kinds: every `turn-start` closes with exactly one `turn-end`, every
//! `message-start` closes with a `message-end` before the next start or the
//! turn's end, every `tool-call` closes with a `tool-result`, and every
//! `retry-scheduled` closes with a `retry-end`. A consumer that pairs them (the
//! `--mode json` client, `--mode rpc`, `lca-sdk`, the UI's transcript) hangs or
//! mis-attributes on a start with no end.
//!
//! The pairs used to be emitted from the line that happened to run next, so
//! fourteen `fail()` exits emitted a `turn-start` with no `turn-end`, a denied
//! tool call could leave a `tool-call` open when a later store write failed, a
//! retry cancelled during its backoff emitted no `retry-end`, and a retry after
//! the stream had committed emitted a second `message-start`. **The fix is a
//! shape, not fourteen edits**: every event that the turn emits passes through
//! [`TurnFrame`], which remembers what it has opened and closes whatever is
//! still open when the turn ends — however it ends (a `return`, a `?`, an
//! early bail, a panic-free unwind).
//!
//! [`TurnFrame`] is a [`TurnSink`] decorator: the turn's own code sees only
//! `&mut dyn TurnSink` and cannot bypass it, so "emit the matching end" stops
//! being something a future edit can forget. The one pair it cannot own is
//! `TurnStarted`/`TurnEnded` **at the same instant** — the end carries the
//! turn's status, stop reason and error, which only exist when the loop
//! returns — so [`TurnFrame::start`] opens the turn and [`TurnFrame::finish`]
//! closes it, and [`Drop`] is the safety net that closes a turn whose owner
//! returned without finishing (a bug; the end it writes is the honest
//! `error`/`error` pair rather than silence).
//!
//! Closing synthesis is deliberate and truthful: a tool call that was started
//! and never finished becomes an `error` result saying the turn ended before it
//! finished, and a retry that was scheduled and never finished reports
//! `success: false`. Both are what the consumer needed to know, in the pair's
//! own vocabulary — never a silent gap.

use lca_protocol::{StopReason, ToolCall, ToolResult, TurnEvent, TurnStatus};

use crate::TurnSink;

/// How a turn ended: everything the outcome carries except the usage, which
/// [`super::Agent::turn_body`] attaches from the one place that accumulates it.
///
/// Splitting the usage out is the structural half of gh #621's "usage survives
/// the failure": a `TurnEnd` has no `usage` field to zero, so no failure path can
/// drop what the provider already billed. Every in-loop exit builds one of
/// these; the wrapper builds the single [`lca_protocol::TurnOutcome`] at the end.
#[derive(Debug)]
pub(crate) struct TurnEnd {
    pub(crate) status: TurnStatus,
    pub(crate) stop_reason: StopReason,
    pub(crate) error: Option<String>,
    /// The class that belongs to **this** end (gh #626).
    pub(crate) error_class: Option<String>,
}

impl TurnEnd {
    /// The turn did what it was asked.
    pub(crate) fn ok(stop_reason: StopReason) -> TurnEnd {
        TurnEnd {
            status: TurnStatus::Ok,
            stop_reason,
            error: None,
            error_class: None,
        }
    }

    /// The turn ended in an error that carries its class (gh #626).
    pub(crate) fn failed_with_class(
        stop_reason: StopReason,
        message: String,
        class: impl Into<String>,
    ) -> TurnEnd {
        TurnEnd {
            status: TurnStatus::Error,
            stop_reason,
            error: Some(message),
            error_class: Some(class.into()),
        }
    }
}

/// What the frame has opened and not yet closed.
#[derive(Debug, Default)]
struct Open {
    assistant_message: bool,
    /// Started calls, in start order, by their own id: a nested call's id is
    /// its parent's plus `/n`, so the id is what `ToolFinished` carries.
    tools: Vec<ToolCall>,
    retry: bool,
}

/// The turn's framing guard (gh #621): a [`TurnSink`] that opens
/// `TurnStarted` and closes every pair still open when the turn ends.
pub(super) struct TurnFrame<'a> {
    inner: &'a mut dyn TurnSink,
    open: Open,
    finished: bool,
}

impl<'a> TurnFrame<'a> {
    /// Open the turn: the one emitter of `TurnStarted`.
    ///
    /// Called after the user record is written, which is the same point the
    /// event was emitted from before: a turn that cannot record the user's
    /// message never starts, and a consumer sees no turn at all rather than a
    /// turn with no user message in it.
    pub(super) fn start(inner: &'a mut dyn TurnSink) -> TurnFrame<'a> {
        inner.on_event(TurnEvent::TurnStarted);
        TurnFrame {
            inner,
            open: Open::default(),
            finished: false,
        }
    }

    /// Close the turn: every open pair first, then the one `TurnEnded`.
    ///
    /// Order is outermost-first — the retry this attempt belongs to, then the
    /// tool calls, then the assistant message — so a consumer that renders as
    /// it reads closes its scopes in the order it opened them.
    pub(super) fn finish(&mut self, end: &TurnEnd) {
        if self.finished {
            return;
        }
        self.close_open_pairs();
        self.inner.on_event(TurnEvent::TurnEnded {
            status: end.status,
            stop_reason: end.stop_reason,
        });
        self.finished = true;
    }

    /// Emit the closers for whatever is still open. Idempotent.
    fn close_open_pairs(&mut self) {
        if self.open.retry {
            self.open.retry = false;
            self.inner
                .on_event(TurnEvent::RetryFinished { success: false });
        }
        for call in std::mem::take(&mut self.open.tools) {
            self.inner
                .on_event(TurnEvent::ToolFinished(ToolResult::error(
                    call.call_id,
                    "the turn ended before this tool call finished",
                )));
        }
        if self.open.assistant_message {
            self.open.assistant_message = false;
            self.inner
                .on_event(TurnEvent::MessageEnded { role: "assistant" });
        }
    }
}

impl TurnSink for TurnFrame<'_> {
    /// Forward one event, remembering what it opened.
    ///
    /// `MessageStarted`/`MessageEnded` for `user` are the prologue's own pair
    /// and are not tracked: they are emitted two lines apart, before any work
    /// that can fail.
    fn on_event(&mut self, event: TurnEvent) {
        match &event {
            TurnEvent::MessageStarted { role } if *role == "assistant" => {
                self.open.assistant_message = true;
            }
            TurnEvent::MessageEnded { role } if *role == "assistant" => {
                self.open.assistant_message = false;
            }
            TurnEvent::ToolStarted(call) => self.open.tools.push(call.clone()),
            TurnEvent::ToolFinished(result) => self
                .open
                .tools
                .retain(|call| call.call_id != result.call_id),
            TurnEvent::RetryScheduled { .. } => self.open.retry = true,
            TurnEvent::RetryFinished { .. } => self.open.retry = false,
            _ => {}
        }
        self.inner.on_event(event);
    }
}

impl Drop for TurnFrame<'_> {
    /// The safety net: a turn whose owner returned without [`Self::finish`].
    ///
    /// Unreachable in the shipped loop (`turn_body` calls `finish` on its one
    /// exit), and it is why the guard is a guard: a future edit that adds an
    /// early `return` above `finish` still leaves the consumer with a paired
    /// turn — one that says `error`/`error`, which is exactly what "the turn
    /// ended without telling anyone how" is worth.
    fn drop(&mut self) {
        if !self.finished {
            self.close_open_pairs();
            self.inner.on_event(TurnEvent::TurnEnded {
                status: TurnStatus::Error,
                stop_reason: StopReason::Error,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    //! The guard's own transitions (gh #621): each closer is reachable from a
    //! loop exit that no fixture can force (a store write that fails *after*
    //! `ToolStarted`), so the state machine is pinned where it lives.

    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

    use super::{TurnEnd, TurnFrame};
    use crate::TurnSink;
    use lca_protocol::{StopReason, ToolCall, ToolResult, TurnEvent, TurnStatus};

    #[derive(Default)]
    struct Collect {
        events: Vec<TurnEvent>,
    }

    impl TurnSink for Collect {
        fn on_event(&mut self, event: TurnEvent) {
            self.events.push(event);
        }
    }

    fn call(id: &str) -> ToolCall {
        ToolCall {
            call_id: id.to_string(),
            name: "read".to_string(),
            arguments: "{}".to_string(),
            parent_call_id: None,
        }
    }

    // Verifies: gh #621 §1 - a message left open is closed before the turn's
    // end, so a consumer that closes scopes in the order it opened them sees
    // message-end then turn-end.
    #[test]
    fn a_finished_turn_closes_an_open_message_before_its_end() {
        let mut sink = Collect::default();
        {
            let mut frame = TurnFrame::start(&mut sink);
            frame.on_event(TurnEvent::MessageStarted { role: "assistant" });
            frame.on_event(TurnEvent::TextDelta("partial".to_string()));
            frame.finish(&TurnEnd::failed_with_class(
                StopReason::Error,
                "boom".to_string(),
                "protocol",
            ));
        }
        assert_eq!(sink.events.len(), 5, "{:?}", sink.events);
        assert!(matches!(sink.events[0], TurnEvent::TurnStarted));
        assert!(matches!(
            sink.events[3],
            TurnEvent::MessageEnded { role: "assistant" }
        ));
        assert!(matches!(sink.events[4], TurnEvent::TurnEnded { .. }));
    }

    // Verifies: gh #621 §1 - a tool call left open (a store write failed after
    // its card was emitted) closes with an error result, not with silence: the
    // consumer needs a settled card, and "the turn ended first" is the truth.
    #[test]
    fn a_tool_left_open_gets_an_error_result() {
        let mut sink = Collect::default();
        {
            let mut frame = TurnFrame::start(&mut sink);
            frame.on_event(TurnEvent::ToolStarted(call("call-1")));
            frame.finish(&TurnEnd::failed_with_class(
                StopReason::Error,
                "boom".to_string(),
                "protocol",
            ));
        }
        let finished: Vec<&ToolResult> = sink
            .events
            .iter()
            .filter_map(|event| match event {
                TurnEvent::ToolFinished(result) => Some(result),
                _ => None,
            })
            .collect();
        assert_eq!(finished.len(), 1, "{:?}", sink.events);
        assert_eq!(finished[0].call_id, "call-1");
        assert_eq!(finished[0].status, lca_protocol::ToolResultStatus::Error);
        assert!(
            finished[0].content.contains("ended before"),
            "the reason names the turn: {}",
            finished[0].content
        );
    }

    // Verifies: gh #621 §1 - a retry left open closes with `success: false`.
    #[test]
    fn a_retry_left_open_reports_unsuccessful() {
        let mut sink = Collect::default();
        {
            let mut frame = TurnFrame::start(&mut sink);
            frame.on_event(TurnEvent::RetryScheduled {
                attempt: 1,
                max: 3,
                delay_ms: 10,
                error: "reset".to_string(),
            });
            frame.finish(&TurnEnd::ok(StopReason::Cancelled));
        }
        assert!(
            sink.events
                .iter()
                .any(|e| matches!(e, TurnEvent::RetryFinished { success: false })),
            "{:?}",
            sink.events
        );
        assert!(matches!(
            sink.events.last(),
            Some(TurnEvent::TurnEnded { .. })
        ));
    }

    // Verifies: gh #621 §1 - the guard is a guard: a turn whose owner returned
    // without `finish` still emits its pair, as `error`/`error`.
    #[test]
    fn an_unfinished_turn_still_pairs_at_drop() {
        let mut sink = Collect::default();
        {
            let mut frame = TurnFrame::start(&mut sink);
            frame.on_event(TurnEvent::MessageStarted { role: "assistant" });
            // no finish: the future case this guard exists for.
        }
        assert!(
            matches!(
                sink.events.last(),
                Some(TurnEvent::TurnEnded {
                    status: TurnStatus::Error,
                    stop_reason: StopReason::Error,
                })
            ),
            "{:?}",
            sink.events
        );
        assert!(matches!(
            sink.events[sink.events.len() - 2],
            TurnEvent::MessageEnded { role: "assistant" }
        ));
    }

    // Verifies: gh #621 §1 - finishing twice emits one turn-end (a caller that
    // finishes and then drops must not produce a second pair).
    #[test]
    fn a_finished_turn_does_not_close_twice_at_drop() {
        let mut sink = Collect::default();
        {
            let mut frame = TurnFrame::start(&mut sink);
            frame.finish(&TurnEnd::ok(StopReason::Stop));
            frame.finish(&TurnEnd::failed_with_class(
                StopReason::Error,
                "again".to_string(),
                "protocol",
            ));
        }
        let ends = sink
            .events
            .iter()
            .filter(|event| matches!(event, TurnEvent::TurnEnded { .. }))
            .count();
        assert_eq!(ends, 1, "{:?}", sink.events);
    }
}
