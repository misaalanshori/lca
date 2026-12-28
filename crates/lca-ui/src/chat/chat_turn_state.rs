//! The turn lifecycle: what starts a turn, what a turn's stream and its usage
//! counters do, and what the loop takes back out of it.
//!
//! Split from `chat.rs` at the 1,200-line ceiling (gh #574). This is the
//! *lifecycle* seam, not the event seam: per-event rendering still lives in
//! `chat_turn_events.rs`, which `on_turn_event` routes to once it has decided
//! which tab owns the event. An inherent `impl Chat` may live in a sibling
//! file, so this split moves code and not ownership - every method below is
//! still `Chat::<name>` at the same path, and the tests that call it keep
//! their names.

use lca_protocol::{TurnEvent, Usage};

use super::{Chat, OwnedTurn, Submitted};
use crate::state::TurnStatusLine;

impl Chat {
    /// The running turn, **only when the live tab owns it** (gh #635).
    ///
    /// The sole constructor of [`OwnedTurn`], and therefore the only way any
    /// caller can reach a steer queue. `None` covers both "no turn is running"
    /// and "a different tab's turn is running": in either case the visible tab's
    /// message may only wait in its own queue.
    pub(crate) fn owned_turn(&self) -> Option<OwnedTurn> {
        if !self.turn_running || self.turn_tab != Some(self.live_tab_id()) {
            return None;
        }
        self.current_steer.clone().map(|steer| OwnedTurn { steer })
    }

    /// Drop the running turn's steer queue (the turn has settled).
    pub(crate) fn clear_steer(&mut self) {
        self.current_steer = None;
    }

    /// Move follow-up entries the host queued into the running turn's shared
    /// steer queue (gh #194: a live stream-guard reminder) into this tab's
    /// pending queue, so the ordinary turn-end flush starts the next turn
    /// carrying them. User submissions are `Steer` entries and stay put.
    pub(crate) fn salvage_follow_ups(&mut self) -> usize {
        let Some(queue) = &self.current_steer else {
            return 0;
        };
        let mut moved = Vec::new();
        {
            let mut queue = queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.retain(|message| {
                if message.mode == lca_protocol::SubmitMode::FollowUp {
                    moved.push(message.clone());
                    false
                } else {
                    true
                }
            });
        }
        let count = moved.len();
        for message in moved {
            let order = self.next_queue_order();
            self.pending.push(super::PendingMessage {
                text: message.text,
                mode: message.mode,
                is_command: false,
                order,
            });
        }
        count
    }

    /// Hand a prompt to the loop for the **live** tab (gh #635).
    ///
    /// The ordinary submit path: `live_tab` is `active_tab` outside
    /// [`Chat::with_tab_state`], so a typed prompt belongs to the tab the user is
    /// looking at, and a queue drain running inside that window belongs to the
    /// tab whose queue it drained.
    pub(crate) fn submit_live(&mut self, text: String) {
        self.submitted = Some(Submitted {
            text,
            tab: self.live_tab_id(),
        });
    }

    /// Hand a prompt to the loop for an explicit tab (gh #635): what `reap`
    /// uses after draining a *background* tab's queue.
    pub(crate) fn submit_for(&mut self, tab: crate::chat_tab_ids::TabId, text: String) {
        self.submitted = Some(Submitted { text, tab });
    }

    /// Point the host's current-session cell at a tab's session (gh #635).
    ///
    /// The turn's **write target**, set where the turn's owner is known - at
    /// turn start and before a session-scoped command - rather than wherever
    /// the reader happens to be. Absent hook (a test, an embedder that drives
    /// one session) is not an error: there is nothing to point.
    pub(crate) fn bind_session_for(&mut self, tab: crate::chat_tab_ids::TabId) -> bool {
        let Some(index) = self.tab_index(tab) else {
            return false;
        };
        let Some(id) = self.tabs.get(index).map(|tab| tab.session_id.clone()) else {
            return false;
        };
        match self.world.options.hooks.bind_session.clone() {
            Some(bind) => bind(&id),
            None => true,
        }
    }

    /// Start a turn's usage view (gh #327): called at the turn boundary so
    /// a later turn's stream never inherits a previous one's numbers.
    pub fn begin_turn_usage(&mut self) {
        self.turn_usage = Usage::default();
    }

    /// Note one *tool step's* complete usage report inside a turn (gh
    /// #327): distinct calls sum, which is what core's per-turn
    /// `accumulate_usage` does, so the live turn view matches the total
    /// `reap` later folds.
    ///
    /// This is deliberately distinct from [`Usage::absorb`], which the
    /// stream handler uses: an `absorb` is a *refinement* within one call
    /// (gh #276 — a later non-zero value wins), while a step is a new call
    /// whose numbers add. Conflating them would either double-count a
    /// refinement or lose a step's spend.
    pub fn note_turn_step(&mut self, usage: &Usage) {
        self.turn_usage.input = self.turn_usage.input.saturating_add(usage.input);
        self.turn_usage.output = self.turn_usage.output.saturating_add(usage.output);
        self.turn_usage.cache_read = self.turn_usage.cache_read.saturating_add(usage.cache_read);
        self.turn_usage.cache_write = self
            .turn_usage
            .cache_write
            .saturating_add(usage.cache_write);
        self.turn_usage.cache_write_1h = self
            .turn_usage
            .cache_write_1h
            .saturating_add(usage.cache_write_1h);
        self.turn_usage.cost += usage.cost;
    }

    /// Fold one completed turn's total into the session totals (gh #327).
    ///
    /// This is the ONE implementation of "turn total into session total":
    /// `TurnState::reap` calls it with core's authoritative
    /// [`lca_protocol::TurnOutcome::usage`], and the record-replay path
    /// calls it per historical record. Both add exactly once, so the
    /// footer, `/session` and `/usage` report the true sum.
    pub fn fold_turn_usage(&mut self, usage: &Usage) {
        self.usage.input = self.usage.input.saturating_add(usage.input);
        self.usage.output = self.usage.output.saturating_add(usage.output);
        self.usage.cache_read = self.usage.cache_read.saturating_add(usage.cache_read);
        self.usage.cache_write = self.usage.cache_write.saturating_add(usage.cache_write);
        self.usage.cache_write_1h = self
            .usage
            .cache_write_1h
            .saturating_add(usage.cache_write_1h);
        self.usage.cost += usage.cost;
        for (key, value) in &usage.extras {
            self.usage.extras.insert(key.clone(), value.clone());
        }
    }

    /// Consume a turn event into the transcript and the counters.
    ///
    /// Gh #462: the event belongs to a *tab*, not to the interface. When the
    /// reader has switched away from the tab that owns the running turn, the
    /// event is applied to that tab's own state (`with_tab_state`) - so the
    /// stream keeps landing where it started, and the visible tab stays
    /// untouched. On the owning tab this is a plain call with no swap.
    pub fn on_turn_event(&mut self, event: TurnEvent) {
        let ends_turn = matches!(event, TurnEvent::TurnEnded { .. });
        // Gh #409 slice 3: the execute-choice is offered only where a plan can
        // actually be executed, i.e. after a **clean** stop. A cancelled or
        // truncated turn leaves a half-written plan, and asking "what next?"
        // about it would offer to execute something the model never finished.
        let clean_stop = matches!(
            &event,
            TurnEvent::TurnEnded {
                status: lca_protocol::TurnStatus::Ok,
                stop_reason: lca_protocol::StopReason::Stop,
            }
        );
        let owner = self.turn_tab.unwrap_or(self.visible_tab());
        // The tab flags are interface-wide facts about a tab, so they are set
        // outside the swap (they live on the tab itself, not on `Chat`).
        if ends_turn && let Some(index) = self.tab_index(owner) {
            let visible = self.visible_tab();
            if let Some(tab) = self.tabs.get_mut(index) {
                tab.running = false;
                // Unread only when the settle happened off-screen: a turn the
                // reader is watching needs no reminder.
                tab.unread = owner != visible;
            }
        }
        let _ = self.with_tab_state(owner, |chat| chat.apply_turn_event(event, owner));
        if clean_stop {
            // Outside the swap on purpose: the reader's tab decides whether a
            // dialog may take the keyboard, and that is interface-wide state.
            self.maybe_offer_plan_choice(owner);
        }
    }

    /// Mark a turn as started, with the queue it drains at each boundary.
    ///
    /// The owner is the live tab, not the active one (gh #635): inside the
    /// tab-state swap they differ, and that window is exactly how a
    /// background tab's follow-up starts its own turn while another tab is on
    /// screen. Outside the window the two are equal, so the ordinary case reads
    /// the same as it always did.
    pub fn begin_turn(&mut self, steer: lca_protocol::SteerQueue) {
        self.turn_running = true;
        // Gh #462: the turn belongs to the tab that submitted it, for the rest
        // of its life. This single line is what every later event is routed
        // by, and what `Ctrl+C` consults.
        self.turn_tab = Some(self.live_tab_id());
        if let Some(tab) = self.tabs.get_mut(self.live_tab) {
            tab.running = true;
            tab.unread = false;
        }
        self.separator.working();
        self.current_steer = Some(steer);
        // Gh #590: the per-turn paint flag starts clear, so `TurnState::reap`
        // knows whether this turn's own `TurnEvent::Error` already painted its
        // line (and the outcome's notice is therefore not needed).
        self.turn_error_painted = false;
        self.turn_status = Some(TurnStatusLine {
            text: "running...".into(),
        });
        self.transcript.begin_assistant();
    }

    /// Point the host at the **live** tab's session before a session-scoped
    /// command runs (gh #635).
    ///
    /// Idempotent by design: the alternative is a cached "which session is
    /// bound" field that a `/resume`, a fork, or a turn start can silently
    /// invalidate. Asking the host to re-bind is one map lookup and cannot
    /// drift. Without it, a command typed in Tab 1 after Tab 0's follow-up
    /// started would compact, `!cmd`, or `/attach` against Session A.
    pub(crate) fn bind_live_session(&mut self) {
        let live = self.live_tab_id();
        self.bind_session_for(live);
    }

    /// Run a visible-tab, session-scoped host action with the live tab pinned,
    /// then restore the background turn owner's binding (gh #661).
    ///
    /// Every slash command, model cycle, picker commit and host hook that can
    /// touch a session log goes through here: the ambient cell names the
    /// action's target for the call, the thread-local scope names it for
    /// extension imports, and a running background turn gets its write target
    /// back before the next poll.
    pub(crate) fn with_live_session<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let live_id = self
            .tabs
            .get(self.live_tab)
            .map(|tab| tab.session_id.clone())
            .filter(|id| !id.is_empty())
            .or_else(|| self.visible_session_id());
        let owner = if self.turn_running {
            self.turn_tab
        } else {
            None
        };
        self.bind_live_session();
        let result = lca_tools::with_session_scope(live_id.as_deref(), || f(self));
        if let Some(owner) = owner
            && self.turn_running
            && self.turn_tab == Some(owner)
        {
            self.bind_session_for(owner);
        }
        result
    }

    /// Take the submitted prompt the loop should run, if any, with its owner.
    pub(crate) fn take_submitted(&mut self) -> Option<Submitted> {
        self.submitted.take()
    }

    /// Whether a prompt is waiting for the loop (a queued command stops
    /// flushing when one of them submitted its own).
    pub(crate) fn has_submitted(&self) -> bool {
        self.submitted.is_some()
    }

    /// How many messages the running turn's boundary queue holds (gh #635).
    ///
    /// The injection row's whole assertion: with Tab 0's turn running and Tab 1
    /// visible, a submit in Tab 1 must leave this at zero. A read-only accessor,
    /// so it cannot become a second way to push.
    #[doc(hidden)]
    pub fn steer_queue_len(&self) -> usize {
        self.current_steer
            .as_ref()
            .map(|queue| {
                queue
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .len()
            })
            .unwrap_or(0)
    }

    /// The prompt the loop has been handed, and the tab that owns it (gh #635).
    #[doc(hidden)]
    pub fn submitted_for_test(&self) -> Option<(String, usize)> {
        let submitted = self.submitted.as_ref()?;
        let index = self.tab_index(submitted.tab)?;
        Some((submitted.text.clone(), index))
    }

    /// Take the queue marker the submitted prompt was handed in, after
    /// [`Self::take_submitted`] (ADR-0038's record marker).
    pub(crate) fn take_submitted_queue(&mut self) -> Option<lca_protocol::SubmitMode> {
        self.submitted_queue.take()
    }
}
