//! The running turn's state: the one place that knows whether a turn is
//! running, what it last reported, and whether it was aborted (`R16`).
//!
//! Split out of `run.rs` for gate 11's 1,200-line ceiling (gh #575; `run.rs` was
//! 1,196 lines before the gh #593 notice added four). **No name moved**: `run.rs`
//! re-exports `TurnState`, Rust lets an inherent `impl` live in any module of the
//! crate, and every row that drives `reap`/`settle`/`new` keeps its path because
//! the definition never changed files at all.
//!
//! Its lifecycle mirror (`run_status.rs`) is an `impl TurnState` in a third file
//! for the same reason; the split here is by *subject* (state and transition)
//! while that one is by *effect* (the ambient channels it writes).

use std::sync::mpsc::Receiver;

use lca_protocol::{StopReason, TurnOutcome, TurnStatus, Usage};

use crate::chat::Chat;
use crate::state::DialogModal;
use crate::state::{DialogExchange, PermissionModal, PromptRequest, TurnChannels, TurnRunner};

/// The running turn's mutable state (R16), so the loop body stays a loop.
pub(crate) struct TurnState {
    pub(crate) active: Option<std::thread::JoinHandle<TurnOutcome>>,
    turn_rx: Option<Receiver<lca_protocol::TurnEvent>>,
    /// The session's prompt receiver: kept for the whole session, so a
    /// consent asked outside a turn still reaches the modal.
    prompt_rx: Receiver<PromptRequest>,
    /// The session's dialog receiver (gh #124): same lifetime, so a
    /// question asked outside a turn still reaches its modal.
    dialog_rx: Receiver<DialogExchange>,
    /// The session's prompt sender; each turn gets a clone.
    prompt_tx: std::sync::mpsc::SyncSender<PromptRequest>,
    pub(crate) cancel: Option<lca_tools::CancelFlag>,
    pub(crate) aborted: bool,
    /// The last reported tab-badge state (gh #213, change-only emits).
    pub(crate) program_status: Option<lca_tui::engine::program_status::ProgramState>,
    /// The finished turn's outcome (`None` pre-first-turn and post-abort).
    pub(crate) last_ok: Option<bool>,
    /// Whether `OSC 9;4` progress is currently on (gh #369): tracked so the
    /// spinner is armed once per working period, not once per frame.
    pub(crate) progress_active: bool,
    /// Gh #369: the settled turn's completion outcome awaiting its opt-in
    /// notification on the next sync tick.
    pub(crate) completion: Option<crate::ambient::Completion>,
    /// Gh #369: the opt-in title spinner's gated animation timer.
    pub(crate) title_effect: crate::chat_effect::WorkingEffect,
    /// Gh #369: whether the working title is currently showing.
    pub(crate) title_spinning: bool,
    /// The last title written to the terminal, so an unchanged title is not
    /// re-emitted every tick.
    pub(crate) title_last: Option<String>,
    /// Wakes the loop when a turn producer enqueues (gh #370 flaw 1).
    waker: crate::run_wake::Waker,
}

impl TurnState {
    /// The session's prompt channel (created once in `run`).
    pub(crate) fn new(
        prompt_tx: std::sync::mpsc::SyncSender<PromptRequest>,
        prompt_rx: Receiver<PromptRequest>,
        dialog_rx: Receiver<DialogExchange>,
        waker: crate::run_wake::Waker,
    ) -> TurnState {
        TurnState {
            active: None,
            turn_rx: None,
            prompt_rx,
            prompt_tx,
            dialog_rx,
            cancel: None,
            aborted: false,
            program_status: None,
            last_ok: None,
            progress_active: false,
            completion: None,
            title_effect: crate::chat_effect::WorkingEffect::new(),
            title_spinning: false,
            title_last: None,
            waker,
        }
    }

    /// Reap a finished turn (returns whether one finished).
    pub(crate) fn reap(&mut self, chat: &mut Chat) -> bool {
        let Some(handle) = self.active.take_if(|h| h.is_finished()) else {
            return false;
        };
        let outcome = handle.join().unwrap_or_else(|_| TurnOutcome {
            status: TurnStatus::Error,
            stop_reason: StopReason::Error,
            usage: Usage::default(),
            error: Some("the turn worker panicked".to_string()),
            error_class: Some("internal".to_string()),
        });
        if let Some(rx) = &self.turn_rx {
            while let Ok(event) = rx.try_recv() {
                chat.on_turn_event(event);
            }
        }
        self.turn_rx = None;
        // The prompt receiver stays: a host-side consent asked between
        // turns (the picker's endpoint consent) must still find it.
        self.cancel = None;
        // Gh #590: **the outcome's notice is the fallback, not the paint.**
        //
        // A terminal failure reaches the interface as a `TurnEvent::Error`, which
        // paints the transcript's error line (the turn's own channel - the one
        // every listener sees, and the one `headless` turns into its JSON
        // envelope). Printing `outcome.error` here as well painted the same text
        // twice: once as the ✗ line, once as a notice. So the notice is kept for
        // the case it exists for - a turn that failed *before* any sink event
        // could be delivered (a worker that never started, a panicking join, a
        // `fail()` before the sink is handed one) - and it is skipped when this
        // turn's own event already painted. Both strings are the same
        // `TurnOutcome::error`, so the flag is the only difference between them.
        //
        // Gh #462: the flag is read on the tab that owns the turn, beside the
        // transcript that painted the line - a background turn's settle must not
        // consult, or silence, the visible tab's.
        let owner = chat.turn_tab.unwrap_or(chat.visible_tab());
        if let Some(error) = &outcome.error {
            let painted = chat
                .with_tab_state(owner, |chat| chat.turn_error_painted)
                .unwrap_or(true);
            if !painted {
                let _ = chat.with_tab_state(owner, |chat| {
                    chat.say(crate::state::sanitize_text(error));
                });
            }
        }
        // Gh #42: a counted miss the flag asked to surface shows
        // once, as a toast — a diagnostic, not history — beside any
        // error, which keeps the transcript to itself.
        if let Some(report) = chat
            .world
            .options
            .hooks
            .cache_miss_notice
            .as_ref()
            .and_then(|hook| hook())
        {
            chat.toast(crate::state::sanitize_text(&report));
        }
        // A turn that ends without its `TurnEnded` event still rests the
        // separator - on the owning tab (gh #726: resting the visible tab's
        // separator cleared a compaction row in another tab).
        // Gh #327: once, from core's turn sum - into the tab that ran the
        // turn (gh #462). The session total is per session, so a background
        // turn's spend must land on its own tab, not on whatever the reader is
        // looking at when the worker happens to finish.
        let _ = chat.with_tab_state(owner, |chat| chat.separator.idle());
        let _ = chat.with_tab_state(owner, |chat| chat.fold_turn_usage(&outcome.usage));
        // Gh #590: the turn's paint flag is spent; the next `begin_turn` clears
        // it again. Clearing here as well keeps a settled interface from reading
        // a finished turn's flag as if it belonged to whatever runs next.
        let _ = chat.with_tab_state(owner, |chat| chat.turn_error_painted = false);
        // Gh #213: the resting badge follows the outcome (read before
        // the aborted branch below overwrites it for cancels).
        self.last_ok = Some(outcome.error.is_none());
        // Gh #462: the turn is over, so the tab that owned it stops reporting
        // a running marker. A turn that ended without its `TurnEnded` event (a
        // panicking worker, an early error) never ran the event-side clear, so
        // the settle happens here too - one place that knows the worker
        // really stopped.
        chat.settle_turn_tab();
        chat.turn_running = false;
        // Gh #462: a tab switch that arrived mid-turn reaches the host here,
        // once the worker has stopped writing.
        chat.apply_deferred_host_switch();
        // Gh #194: a live stream guard queues its reminder as a follow-up in
        // the turn's shared queue; salvage it onto the owner's pending list
        // before the queue is dropped, so the next turn carries it.
        let _ = chat.with_tab_state(owner, |chat| {
            chat.salvage_follow_ups();
        });
        chat.clear_steer();
        // Gh #369: the taskbar spinner is now driven by the unified
        // `sync_program_status` (turn, compaction, and shell all count), so
        // the hand-maintained arm/disarm here is gone - one owner, one edge.
        // Steering lifecycle (ADR-0038): an aborted turn returns its queue
        // to the editor; a completed turn runs the queued messages in order.
        //
        // Gh #635: **on the tab that owned the turn**, not on whatever tab is
        // visible. `owner` is read before `settle_turn_tab` clears it. Draining
        // the visible tab's queue here is how Tab 0's `Alt+Enter` follow-ups
        // were stranded while Tab 1 was on screen, and how Tab 1's injected text
        // ran a second time in Session B.
        // Gh #213: the resting badge follows the outcome (an abort
        // rests idle, like startup).
        if self.aborted {
            self.last_ok = None;
            self.completion = None;
            chat.restore_pending_for(owner);
            self.aborted = false;
        } else {
            // Gh #369: an aborted turn is the user looking at the screen; a
            // completed/failed one may be in a background tab, so queue the
            // opt-in completion notification for this settle.
            self.completion = Some(crate::ambient::classify_completion(&outcome));
            if let Some(next) = chat
                .with_tab_state(owner, |chat| chat.take_next_pending())
                .flatten()
            {
                // The owner's own queue starts its own next turn, even when
                // another tab is visible: `start` binds the host to that tab's
                // session.
                chat.submit_for(owner, next);
            } else if owner != chat.visible_tab() {
                // Nothing left for the owner. The visible tab may have queued
                // text of its own while the worker was busy (a submit in Tab 1
                // while Tab 0 ran); with the worker now free it starts *its*
                // turn, which is what "queued until the turn ends" promised it.
                let visible = chat.visible_tab();
                if let Some(next) = chat
                    .with_tab_state(visible, |chat| chat.take_next_pending())
                    .flatten()
                {
                    chat.submit_for(visible, next);
                }
            }
        }
        true
    }

    /// Start a submitted turn (returns whether one started).
    pub(crate) fn start(&mut self, chat: &mut Chat, runner: &TurnRunner) -> bool {
        if chat.turn_running {
            return false;
        }
        let Some(submitted) = chat.take_submitted() else {
            return false;
        };
        let text = submitted.text;
        // Gh #635: the turn is bound to **its tab's** session before the worker
        // exists. The worker reads the host's current-session cell once, at
        // start; that cell follows the visible tab for the reader's benefit, so
        // without this line a follow-up drained for a background tab would write
        // its records into the visible tab's log.
        // Gh #726: the owner is a tab id; a prompt for a closed tab is dropped.
        let owner = submitted.tab;
        let Some(owner_index) = chat.tab_index(owner) else {
            return false;
        };
        let session_id = chat
            .tabs
            .get(owner_index)
            .map(|tab| tab.session_id.clone())
            .unwrap_or_default();
        let fleet = chat
            .tabs
            .get(owner_index)
            .map(|tab| tab.fleet.clone())
            .unwrap_or_else(crate::chat_tabs::new_fleet);
        if !chat.bind_session_for(owner) {
            chat.say(format!(
                "cannot open the session for that tab; the prompt stays queued ({text})"
            ));
            return false;
        }
        let queue = chat.take_submitted_queue();
        // Gh #370 flaw 1: a streamed event wakes the loop; the forwarder keeps the
        // bounded sender (and its backpressure) and wakes after each enqueue.
        let (event_tx, event_rx) = crate::run_wake::forwarded_channel(256, self.waker.clone());
        let prompt_tx = self.prompt_tx.clone();
        let cancel = lca_tools::CancelFlag::new();
        self.cancel = Some(cancel.clone());
        let steer = lca_protocol::steer_queue();
        let channels = TurnChannels {
            events: event_tx,
            prompt: prompt_tx,
            steer: steer.clone(),
            queue,
            session_id,
            fleet,
        };
        // Gh #635: the turn's live state is the **owner's**, so a background
        // tab's turn paints its own separator and transcript.
        let _ = chat.with_tab_state(owner, |chat| chat.begin_turn(steer));
        // Gh #369: arming happens in `sync_program_status`, from the same
        // `WorkKind` the badge uses; nothing to do here.
        self.completion = None;
        self.turn_rx = Some(event_rx);
        self.active = Some(runner(text, channels, cancel));
        true
    }

    /// Drain the turn, shell, and prompt channels (returns whether anything
    /// changed).
    pub(crate) fn drain(&mut self, chat: &mut Chat) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.turn_rx {
            while let Ok(event) = rx.try_recv() {
                chat.on_turn_event(event);
                changed = true;
            }
        }
        // Drain the running `!`/`!!` command (R4).
        if chat.poll_shell() {
            changed = true;
        }
        if !chat.world.overlays.has::<PermissionModal>()
            && !chat.world.overlays.has::<DialogModal>()
            && let Ok(request) = self.prompt_rx.try_recv()
        {
            chat.world.overlays.set(PermissionModal {
                action: request.action,
                public_site: request.public_site,
                respond: Some(request.respond),
                // FR-UI-18: an auto-approve countdown, visible and
                // keyboard-interruptible. Gh #636 §3: it is armed with **time
                // remaining**, not a deadline, so it spends time only while the
                // question is the visible top surface.
                remaining_auto_approve: Some(std::time::Duration::from_secs(30)),
                countdown_seen: None,
                // Gh #634: the asker's own deadline, if it has one. Past it the
                // modal is withdrawn instead of answered.
                ask_deadline: request.ask_deadline,
            });
            changed = true;
        }
        // A host-rendered question (gh #124): its own module, so
        // this file stays under the ceiling.
        changed |= crate::dialogs::drain_dialog(chat, &self.dialog_rx);
        changed
    }

    /// Cancel and join the running turn on shutdown (gh #635: **ordered**).
    ///
    /// The shipped order was cancel-then-join, which deadlocks whenever the
    /// worker is blocked in a modal: `UiPrompt::ask` waits on a `recv()` only
    /// this thread can answer, and this thread is inside `join`. `SIGHUP` (or
    /// `/exit`) with a permission or dialog modal open therefore hung the
    /// process forever.
    ///
    /// The order now:
    ///
    /// 1. **Tell every blocking seam nobody is coming** - cancel the shutdown
    ///    flag, so a wait that has not started yet answers `Denied` at its next
    ///    poll instead of blocking.
    /// 2. **Answer what is already waiting** - the open modal, and any request
    ///    that reached a channel but was never shown. `Denied` is a decision the
    ///    worker records (a `permission` record in the session log), so the
    ///    refusal is evidence rather than a silent drop.
    /// 3. **Then** cancel the turn and join. The worker sees the denial, writes
    ///    the record, and stops at its next cancellation check.
    pub(crate) fn shutdown(&mut self, chat: &mut Chat) {
        // Gh #397 §4.3: a settings change still in the queue has been on screen
        // but not yet on disk. The teardown is the last chance to write it - and
        // the reader is leaving, so there is no frame to protect.
        chat.flush_pending_settings();
        chat.world.options.hooks.shutdown.cancel();
        // Gh #407 §4.6: the two live surfaces are completed by the one `finish`
        // every other trigger uses, so a teardown cannot answer differently from
        // an `Escape` - and a surface that is already gone is a no-op, not a
        // second answer. Gh #407 §4.4 put the pair in one place: a teardown and a
        // cancelled turn are the same abort, so they cannot drift apart.
        let _ = crate::overlays::abort(chat);
        // Requests that arrived but were never shown: the worker is blocked on
        // each one's response, and the loop that would have shown them is gone.
        while let Ok(request) = self.prompt_rx.try_recv() {
            let _ = request.respond.send(lca_permissions::Decision::Denied);
        }
        while let Ok(exchange) = self.dialog_rx.try_recv() {
            let _ = exchange.respond.send(exchange.dialog.denied());
        }
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        if let Some(handle) = self.active.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
#[path = "run_593_tests.rs"]
mod split_tests;
