//! Session tabs (gh #209): one tab per conversation session on the
//! #208 Tabs widget chrome, with per-tab composer and scroll state.
//! Split from `chat.rs` (the 1,200-line ceiling).
//!
//! ## What a tab owns (gh #635 slice 2)
//!
//! A tab owns **everything that belongs to its conversation**, and `Chat`
//! holds exactly one tab's worth of it as `Chat::live`:
//!
//! * [`TabState`] is the live turn state - transcript, steering queue,
//!   separator, status line, context use, meter, both usage figures, and the
//!   error-painted flag. `SessionTab::state` holds a **parked** copy while a
//!   turn writes into it off screen; a switch is one `mem::swap` of that one
//!   value, never a fan-out over fields. Adding a per-tab field is therefore
//!   an edit to `TabState` and its `Default`, and nothing else - the
//!   `Deref`/`DerefMut` on `Chat` is what keeps every existing
//!   `self.transcript` reading the *visible* tab's state.
//! * [`SessionTab`] owns the tab's identity and what must survive a park: the
//!   session id and title, the composer **draft**, the scroll restore point,
//!   and the running/unread markers. The draft outlives `state`: a parked
//!   state is dropped when its turn settles (the transcript is the log's, and
//!   a switch replays it), while the draft may not be.
//! * `Chat` owns the tab list, the active index, and the chrome that is
//!   genuinely global: theme, keybindings, the one editor widget, the footer's
//!   static fields, the overlay stack, and the startup gate. The transcript
//!   itself is never *saved* per tab: switching replays the host's records
//!   (the R3 switch machinery), so the log stays the single source of truth
//!   and a switch is always fresh.
//!
//! **Why a swap at all.** One editor, one key vocabulary, and three hundred
//! call sites reach for `self.transcript`, `self.pending` and friends. Swapping
//! one value in and out on a switch keeps that true - no "which transcript?"
//! branch anywhere - and confines the multiplexing to `live_into`/`live_from`.
//!
//! ## Background turns (gh #462)
//!
//! A turn belongs to the tab it started on, not to the interface. Three
//! facts make a mid-turn tab switch safe, and all three are needed:
//!
//! 1. **The turn's session binding is pinned when the turn starts.** The
//!    host's `switch_session` rewrites a shared "current session" cell; the
//!    turn worker reads it once, at start, in
//!    `turn_worker`/`establish_turn_binding`. Before #462 a switch mid-turn
//!    would have redirected the running turn's *writes* to the new session,
//!    which is silent cross-session corruption - the reason the refusal
//!    existed.
//! 2. **A tab owns its live state.** [`TabState`] carries the transcript,
//!    pending steering queue, separator, turn-status line, and the metering
//!    that a turn writes into; the visible tab's is `Chat::live`, and any
//!    other tab's is parked in `SessionTab::state`. One value is swapped in
//!    and out on a switch, so a background turn's deltas land in its own
//!    transcript and never in the tab the reader is looking at.
//! 3. **Cancellation is scoped to the visible tab.** `Ctrl+C` cancels a turn
//!    the user can see; a background tab's turn is cancelled by switching to
//!    it first. Silently killing work nobody is looking at is how a user
//!    loses twenty minutes of a `cargo test`.
//!
//! `open_tab` is refused while any turn runs: minting a session necessarily
//! rewrites the host's current-session cell and there is no existing id to
//! defer to. `close_tab` refuses only for the *active* tab with a live turn:
//! removing the row the user's own stream is landing in would hide work in
//! progress. An idle active tab closes even while another tab's turn runs, and
//! a background tab closes freely unless that tab owns a running turn (gh #670).

use lca_tui::engine::core::{MouseButton, MouseEvent};
use lca_tui::widgets::tabs::{TabHit, TabItem};

use super::chat::Chat;

/// One conversation tab (gh #209): its identity, its draft, and - while a
/// turn owns it - its parked live state.
///
/// The split is the gh #635 slice 2 rule: [`TabState`] is what a turn writes
/// into and travels as one value; everything here is what must survive a park.
/// A parked `state` is dropped when its turn settles (the transcript is
/// rebuilt by replaying the log), but the draft and the scroll point may not
/// be.
#[derive(Debug)]
pub struct SessionTab {
    /// The tab's identity for as long as it is open (gh #726): what every
    /// stored owner names instead of a bar position.
    pub(crate) id: crate::chat_tab_ids::TabId,
    /// The session this tab shows.
    pub session_id: String,
    /// The tab bar title (resolved at open/switch time).
    pub title: String,
    /// The unsent composer draft.
    pub editor: String,
    /// The scroll restore point, bottom-relative like the screen
    /// coordinates (`0` follows the live bottom).
    pub scroll: u16,
    /// A turn is streaming into this tab (gh #462): the tab bar's pulsing
    /// marker, and the reason `Ctrl+C` here cancels *this* tab's turn.
    pub running: bool,
    /// A turn settled while this tab was unfocused (gh #462): the tab bar's
    /// unread marker, cleared by focusing the tab.
    pub unread: bool,
    /// This tab's own live transcript (gh #462). Present only while a turn
    /// is writing into it - an inactive tab with no turn in flight holds
    /// its records on disk, not a second copy in memory.
    pub(crate) state: Option<TabState>,
    /// This tab's own delegate fleet (gh #674): switching tabs parks and
    /// restores it with the transcript instead of one shared cell being
    /// cleared by the incoming tab's replay.
    pub(crate) fleet: lca_protocol::fleet::SharedFleet,
}

/// The live state **one tab** owns (gh #462, gh #635 slice 2): what a turn
/// writes into, swapped as one value.
///
/// The visible tab's copy is `Chat::live`, reached as `chat.transcript` /
/// `self.pending` through `Chat`'s `Deref`, because every renderer, key
/// handler and command already names it that way. Every other tab's copy is
/// parked in `SessionTab::state` while its turn runs. Adding a per-tab field
/// means adding it here (and to the `Default` below) - not to `Chat`, and not
/// to a swap list.
pub struct TabState {
    /// The turn's transcript.
    pub transcript: crate::transcript::Transcript,
    /// Steering messages queued into this tab's turn (ADR-0038).
    pub pending: Vec<crate::chat::PendingMessage>,
    /// The separator row (spinner, retry countdown, compaction reason).
    pub separator: crate::separator::Separator,
    /// The status line's turn cue.
    pub turn_status: Option<crate::state::TurnStatusLine>,
    /// The turn's prompt size, for the footer's context cell.
    pub context_used: u64,
    /// The turn's token metering (gh #464).
    pub meter: crate::footer::meter::StreamMeter,
    /// This turn's usage so far (gh #327's live view).
    pub turn_usage: lca_protocol::Usage,
    /// The tab's session totals (gh #327's authoritative sum). Per tab because
    /// it is per *session*: two tabs are two conversations, and a background
    /// turn's spend must land on its own session rather than on whatever the
    /// reader happens to be looking at (gh #462).
    pub usage: lca_protocol::Usage,
    /// Whether this turn already painted its error line (gh #590). It belongs
    /// to the *turn*, so it travels with the tab exactly as the transcript does:
    /// a background turn's `reap` reads the flag beside the transcript that
    /// painted it, never the visible tab's.
    pub turn_error_painted: bool,
    /// The current assistant message's answer text, accumulated for plan
    /// mode's parser (gh #409 §4.1b). A tool-only message leaves it empty, so
    /// a round with no prose cannot re-parse the previous plan; `MessageStarted`
    /// clears it and `MessageEnded` consumes it.
    pub plan_text: String,
    /// The current assistant message's reasoning, for the same fold: models
    /// that reason at length draft the plan and the marker there.
    pub plan_reasoning: String,
    /// The highest dropped-thinking count the provider reported for this
    /// session (gh #402): repeats do not repeat the line.
    pub dropped_thinking_seen: u64,
    /// Messages parked while **this tab's** compaction runs (gh #401, pi's
    /// `compactionQueuedMessages`): a compaction is a model round-trip that owns
    /// the session, so a submit during it cannot start a turn - but refusing
    /// the text loses what the user typed. They flush through
    /// [`Chat::flush_compaction_queue`] when it ends.
    ///
    /// Kept apart from the tab's `pending` so the dock can say *why* a message
    /// is waiting, but every clear/restore path treats the two as one queue
    /// (pi's `getAllQueuedMessages`). Per tab since gh #726: a compaction in one
    /// tab is not a reason for every other tab's submit to wait.
    pub compaction_queued: Vec<crate::chat::PendingMessage>,
}

impl std::fmt::Debug for TabState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TabState")
            .field("entries", &self.transcript.entries().len())
            .field("pending", &self.pending.len())
            .finish_non_exhaustive()
    }
}

impl Default for TabState {
    fn default() -> Self {
        TabState {
            transcript: crate::transcript::Transcript::new(),
            pending: Vec::new(),
            separator: crate::separator::Separator::new(),
            turn_status: None,
            context_used: 0,
            meter: crate::footer::meter::StreamMeter::default(),
            turn_usage: lca_protocol::Usage::default(),
            usage: lca_protocol::Usage::default(),
            turn_error_painted: false,
            plan_text: String::new(),
            plan_reasoning: String::new(),
            dropped_thinking_seen: 0,
            compaction_queued: Vec::new(),
        }
    }
}

impl Chat {
    /// Mirror the tab list into the shared open-session set (gh #665): the
    /// host's HTTP mount table reads this set on every request, so an id in a
    /// tab is routable and a closed or replaced id is not.
    pub(crate) fn sync_open_sessions(&self) {
        let mut open = self
            .world
            .options
            .hooks
            .open_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        open.clear();
        open.extend(
            self.tabs
                .iter()
                .map(|tab| tab.session_id.clone())
                .filter(|id| !id.is_empty()),
        );
    }

    /// Snapshot the active tab's composer and scroll point (gh #209).
    pub(crate) fn save_tab(&mut self) {
        let editor = self.editor.text();
        let scroll = self.last_scroll;
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        tab.editor = editor;
        tab.scroll = scroll;
    }

    /// Resolve a tab title (gh #209): the host's listing wins when
    /// it names the session; empty sessions never list (the resume
    /// picker hides them), so a fresh tab keeps its `untitled`
    /// until messages land. `None` keeps the current title.
    pub(crate) fn resolve_tab_title(&self, id: &str) -> Option<String> {
        let list = self.world.options.hooks.session_list.as_ref()?;
        // A tab's session is this run's, so the narrow scope is the one that
        // can name it (gh #395 slice 4).
        let entry = list(crate::resume::ResumeScope::Current)
            .into_iter()
            .find(|entry| entry.id == id)?;
        (!entry.title.trim().is_empty()).then(|| entry.title.clone())
    }

    /// Refresh every tab showing session `id` from the host listing (gh #671).
    /// One rule for `/rename`, `/name`, `/resume`'s inline rename, tab entry
    /// and turn end. `None` keeps each tab's current title, matching
    /// [`Self::resolve_tab_title`]'s contract.
    pub(crate) fn refresh_tab_title(&mut self, id: &str) {
        if let Some(title) = self.resolve_tab_title(id) {
            for tab in self.tabs.iter_mut().filter(|tab| tab.session_id == id) {
                title.clone_into(&mut tab.title);
            }
        }
    }

    /// Open a fresh-session tab (gh #209: Ctrl+T / `[+]`).
    ///
    /// Allowed mid-turn (gh #462): opening replays the new session's own
    /// (empty) records into a fresh tab, and the running turn keeps its own
    /// `TabStream`, so nothing is shared and nothing is lost. Refusing here
    /// is what made a 30-second `cargo test` block the whole interface.
    pub(crate) fn open_tab(&mut self) {
        // Gh #462: minting a session necessarily makes it the host's current
        // one (that is what `new_session` does), so it cannot be deferred the
        // way a switch can - there is no id to defer to until it exists. A
        // narrow refusal, and the same one the tab bar names.
        if self.turn_running {
            self.say(
                "a turn is running; switch tabs to work elsewhere, or wait for it to finish"
                    .to_string(),
            );
            return;
        }
        let Some(create) = self.world.options.hooks.new_session.clone() else {
            self.say("opening a tab is not available in this host".to_string());
            return;
        };
        let Some(id) = create() else {
            self.say("the host could not open a session".to_string());
            return;
        };
        self.save_tab();
        let tab_id = self.new_tab_id();
        self.tabs.push(SessionTab {
            id: tab_id,
            session_id: id.clone(),
            // Fresh by construction: the listing hides empty
            // sessions, so no lookup could name it yet.
            title: "untitled".to_string(),
            editor: String::new(),
            scroll: 0,
            running: false,
            unread: false,
            state: None,
            fleet: new_fleet(),
        });
        let left = self.visible_tab();
        self.tab_history.retain(|id| *id != tab_id);
        self.tab_history.push(left);
        self.active_tab = self.tabs.len() - 1;
        self.live_tab = self.active_tab;
        self.sync_open_sessions();
        self.enter_tab_session(&id);
        self.sync_live_fleet();
    }

    /// Switch to tab `index` (gh #209): save, replay the host's records,
    /// restore the draft and scroll.
    ///
    /// Allowed mid-turn (gh #462). The tab being left keeps the turn it owns:
    /// its live transcript, queue, separator, and meter travel with it, and
    /// the incoming tab's own state is swapped back in. Switching back later
    /// finds the turn exactly where it was.
    pub(crate) fn select_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || index == self.active_tab {
            return;
        }
        self.save_tab();
        // gh #462: park the visible tab's live state on the tab, take the
        // incoming tab's.
        self.live_into(self.active_tab);
        let entered = self.tabs[index].id;
        self.tab_history.retain(|id| *id != entered);
        self.tab_history.push(self.visible_tab());
        self.active_tab = index;
        self.live_tab = index;
        self.sync_open_sessions();
        // Focusing a tab clears its unread marker (gh #462).
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.unread = false;
        }
        let id = self.tabs[index].session_id.clone();
        // Gh #635: the incoming tab is entered **now**, always. The shipped
        // mid-turn branch returned early here, which is why a switch away from a
        // running turn showed a blank transcript and kept the left tab's draft.
        self.enter_tab_session(&id);
        if self.turn_running {
            // Gh #462 still holds: the running turn's worker reads the host's
            // current-session cell, so the binding must end this switch where it
            // started. `enter_tab_session` had to move it to replay the incoming
            // session, so it is put back at once; the deferred switch re-applies
            // it at settle, and `TurnState::start` binds the *owner* again before
            // any follow-up turn spawns.
            if let Some(owner) = self.turn_tab {
                self.deferred_host_session = Some(id);
                self.bind_session_for(owner);
            }
        }
        self.live_from(index);
        self.sync_live_fleet();
    }

    /// Park the visible tab's live state on its `SessionTab` (gh #462, gh #635
    /// slice 2): one `mem::swap` of one value, never a copy.
    ///
    /// Exactly one place in the interface may hold a tab's live state at a
    /// time: the visible tab's is [`Chat::live`] (so every renderer and key
    /// handler reaches `self.transcript` / `self.pending` without a "which
    /// tab?" branch), and every other tab's is in its own
    /// [`SessionTab::state`]. This pair is the whole of the multiplexing, and
    /// after the decomposition it is the whole of the swap too.
    fn live_into(&mut self, index: usize) {
        let renderer = self.world.options.tool_cards.clone();
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        // A tab that never parked anything takes a fresh state; the swap then
        // leaves `live` empty for the caller's next step (`enter_tab_session`
        // replays into it, or `live_from` fills it).
        if tab.state.is_none() {
            let mut fresh = TabState::default();
            fresh.transcript.set_tool_card_renderer(renderer);
            tab.state = Some(fresh);
        }
        if let Some(state) = tab.state.as_mut() {
            std::mem::swap(&mut self.live, state);
        }
    }

    /// Take `tab`'s live state back into `Chat` (gh #462), leaving what `self`
    /// held in the tab. The exact inverse of [`Chat::live_into`].
    fn live_from(&mut self, index: usize) {
        let tab_id = self.tabs.get(index).map(|tab| tab.id);
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        match tab.state.as_mut() {
            Some(state) => std::mem::swap(&mut self.live, state),
            None => {
                // No live state: a tab that never ran a turn. The replay
                // `enter_tab_session` just performed stands, and the
                // turn-scoped fields come to rest (they belong to the tab left
                // behind). The transcript is the one kept value: it is what
                // the replay just filled.
                let transcript = std::mem::take(&mut self.live.transcript);
                self.live = TabState {
                    transcript,
                    ..Default::default()
                };
                return;
            }
        }
        // What came back is the tab's previous live state; an exhausted one is
        // dropped rather than kept as a stale snapshot (its content is the
        // log's, and the next switch replays from there).
        if !(self.turn_running && self.turn_tab == tab_id) {
            tab.state = None;
        }
    }

    /// Run `f` against the state of tab `index`, whichever tab is visible
    /// (gh #462).
    ///
    /// This is what makes a background turn's deltas land in its own
    /// transcript. The visible tab's state is parked on itself, `index`'s is
    /// swapped in, `f` runs, and both are put back - so the reader's screen is
    /// byte-identical afterwards while the turn's owner moved forward.
    ///
    /// When `index` *is* the visible tab there is nothing to do and `f` runs
    /// in place, which is the ordinary case and costs nothing.
    pub(crate) fn with_tab_state<R>(
        &mut self,
        tab: crate::chat_tab_ids::TabId,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        let index = self.tab_index(tab)?;
        let here = self.live_tab;
        if index == here {
            return Some(f(self));
        }
        // Park the live tab, load the owner, run, then reverse exactly.
        self.live_into(here);
        self.live_from(index);
        // Gh #635: the window in which the live state is not the visible tab's.
        // Every per-turn object that needs an owner reads `live_tab`, so a drain
        // or a submit running in here attributes itself to `index` without a
        // parameter to forget to pass.
        self.live_tab = index;
        self.sync_live_fleet();
        let out = f(self);
        self.live_tab = here;
        self.sync_live_fleet();
        self.live_into(index);
        self.live_from(here);
        self.sync_live_fleet();
        Some(out)
    }

    /// Cycle one tab forward (`dir` +1) or back (-1), wrapping.
    pub(crate) fn cycle_tab(&mut self, dir: i8) {
        if self.tabs.len() < 2 {
            return;
        }
        let next =
            (self.active_tab as i64 + dir as i64).rem_euclid(self.tabs.len() as i64) as usize;
        self.select_tab(next);
    }

    /// Take tab `index` out of the bar: the only place that shortens `tabs`
    /// (gh #737). The caller has asked `tab_work`, and at least two tabs are
    /// open. Returns whether the visible tab changed.
    fn remove_tab(&mut self, index: usize) -> bool {
        let closed = self.tabs.remove(index).id;
        self.tab_history.retain(|id| *id != closed);
        let landed = index == self.active_tab;
        if landed {
            self.active_tab = self
                .tab_history
                .pop()
                .and_then(|id| self.tab_index(id))
                .unwrap_or_else(|| index.min(self.tabs.len() - 1));
        } else if index < self.active_tab {
            self.active_tab -= 1;
        }
        self.live_tab = self.active_tab;
        self.sync_open_sessions();
        landed
    }

    /// Close the active tab (gh #209: Ctrl+W on empty / `×`). The
    /// session persists on disk - only the unsent draft goes with
    /// the tab. One tab left refuses.
    ///
    /// Refused while the *active* tab has a turn in flight (gh #462): its
    /// stream is landing in the row about to be removed, so closing would
    /// hide work the user asked for. That is the one narrow refusal left, and
    /// it names the way out. A background tab closes freely - see
    /// [`Chat::tab_gesture`].
    pub(crate) fn close_tab(&mut self) {
        if self.tabs.len() < 2 {
            self.say("only one tab open".to_string());
            return;
        }
        // Gh #670/#726: refuse only when *this* tab still has work writing into
        // it (a turn, a compaction, a branch summary or a `!` command). A
        // background piece of work in another tab does not block closing an idle
        // tab.
        if let Some(work) = self.tab_work(self.visible_tab()) {
            let text = match work {
                crate::chat_tab_ids::TabWork::Turn => {
                    "this tab's turn is still running; Ctrl+C cancels it, or switch tabs first"
                }
                crate::chat_tab_ids::TabWork::Compaction => {
                    "this tab is compacting; wait until it finishes"
                }
                crate::chat_tab_ids::TabWork::BranchSummary => {
                    "this tab is summarizing a branch; wait until it finishes"
                }
                crate::chat_tab_ids::TabWork::Command => {
                    "this tab's command is still running; Esc cancels it"
                }
            };
            self.say(text.to_string());
            return;
        }
        self.remove_tab(self.active_tab);
        let landed = self.active_tab;
        let id = self.tabs[landed].session_id.clone();
        self.enter_tab_session(&id);
        self.live_from(landed);
        self.sync_live_fleet();
        if self.turn_running
            && let Some(owner) = self.turn_tab
        {
            // The landed tab is the next write target once the background
            // turn settles; the turn keeps its own owner until then.
            self.deferred_host_session = Some(id);
            self.bind_session_for(owner);
        }
    }

    /// Enter a tab's session: replay the host's records, restore the
    /// draft and scroll, refresh the title (gh #209). A new session
    /// replays its (empty) records like any switch, so the
    /// transcript never shows the wrong session.
    fn enter_tab_session(&mut self, id: &str) {
        // gh #233: a tab can run another provider's session.
        self.invalidate_models();
        // A switch lands with a clean dock: pickers, search, and
        // toasts belong to the tab left behind.
        self.close_pickers();
        self.toasts.clear();
        match self.world.options.hooks.switch_session.as_ref() {
            Some(switch) => match switch(id) {
                Some(records) => {
                    self.replay_records(&records);
                    // Gh #666: entering a tab takes the same audit-view plan
                    // restore as startup and `/resume`; a compacted plan stays on.
                    self.restore_session_plan(id);
                }
                None => {
                    self.say(format!("cannot open session {id}"));
                    return;
                }
            },
            None => {
                self.say(format!("resume this branch with: lca --resume {id}"));
                return;
            }
        }
        self.refresh_tab_title(id);
        let title = self
            .tabs
            .get(self.active_tab)
            .map(|tab| tab.title.clone())
            .unwrap_or_default();
        let saved = self
            .tabs
            .get(self.active_tab)
            .map(|tab| (tab.editor.clone(), tab.scroll));
        if let Some((editor, scroll)) = saved {
            self.editor.set_text(&editor);
            // Restore the reader's place against the fresh
            // transcript (saturating lands short views at bottom).
            let width = self.world.size.0;
            let height = self.world.size.1;
            let total = self.transcript_len(width);
            let window = self.window_height(width, height);
            let target = total.saturating_sub(window.saturating_add(scroll as usize));
            // A tab restore records a scroll *position*, not an entry (gh #375 gap 3).
            self.jump_target = Some(crate::chat_jump::JumpTarget::Row(target));
        }
        // Scrollback mode cannot erase: the switch appends its
        // transition divider to the scrollback (the issue's rule).
        // Fullscreen swaps in place, so it stays quiet.
        if !self.screen_mode {
            self.transcript
                .push_raw(format!("── Switched to Session: {title} ({id}) ──"));
        }
    }

    /// Close every transient overlay (gh #209, gh #333): transient UI belongs to the
    /// tab left behind.
    ///
    /// The list lives in [`crate::overlay_registry`] and this function is generated
    /// from it, so it cannot hold a stale copy. See that module for why a
    /// hand-maintained list was the defect and what the guard checks.
    fn close_pickers(&mut self) {
        crate::overlay_registry::close_tab_overlays(self);
    }

    /// Build the widget from the tabs (gh #209): titles, the dirty
    /// dot for an unsent draft, closable past one tab. Pure - the bar
    /// renders from this every frame, no stored widget to drift.
    pub(crate) fn tabs_widget(&self) -> lca_tui::widgets::tabs::TabsWidget {
        let mut widget = lca_tui::widgets::tabs::TabsWidget {
            orientation: lca_tui::widgets::tabs::TabOrientation::Horizontal,
            items: Vec::with_capacity(self.tabs.len()),
            active_index: self.active_tab,
            show_add_button: self.world.options.hooks.new_session.is_some(),
            hovered: None,
        };
        for (index, tab) in self.tabs.iter().enumerate() {
            let draft = if index == self.active_tab {
                !self.editor.text().trim().is_empty()
            } else {
                !tab.editor.trim().is_empty()
            };
            // Gh #462: the running marker is per tab, so a background turn
            // pulses in the bar while the reader works elsewhere; the unread
            // marker (`badge`) says it settled off-screen.
            widget.items.push(TabItem {
                id: tab.session_id.clone(),
                title: tab.title.clone(),
                badge: tab.unread.then(|| "•".to_string()),
                is_generating: tab.running,
                is_dirty: draft,
                closable: self.tabs.len() > 1,
            });
        }
        widget
    }

    /// Route a mouse event to the tab bar (gh #209): row 0 presses
    /// preview, releases commit, anything else falls through.
    /// Returns `true` when the gesture landed on the bar.
    pub(crate) fn handle_tab_mouse(&mut self, event: &MouseEvent) -> bool {
        let width = self.world.size.0;
        // Gh #374: production reads the recorded frame's tab cells; direct
        // callers without a painted frame fall back to the pure layout.
        let hit_at = |chat: &Chat, col: u16, row: u16| {
            let frame = chat.pointer_frame.borrow();
            if frame.size == (chat.world.size.0, chat.world.size.1) && !frame.tab_hits.is_empty() {
                return frame.tab_hit(col, row);
            }
            chat.tab_hit(col, row, width)
        };
        match event {
            MouseEvent::Down {
                col,
                row,
                button: MouseButton::Left,
                ..
            } => hit_at(self, *col, *row).is_some(),
            MouseEvent::Up {
                col,
                row,
                button: MouseButton::Left,
                ..
            } => match hit_at(self, *col, *row) {
                Some(hit) => self.tab_gesture(hit),
                None => false,
            },
            _ => false,
        }
    }

    /// Handle a tab-bar gesture (gh #209): select, close, or add.
    /// Returns `true` when the gesture landed on the bar.
    pub(crate) fn tab_gesture(&mut self, hit: TabHit) -> bool {
        match hit {
            TabHit::Tab(index) => {
                self.select_tab(index);
                true
            }
            TabHit::Close(index) => {
                if index == self.active_tab {
                    self.close_tab();
                } else {
                    // A background tab closes without switching: its draft
                    // goes with it and the view never moves.
                    //
                    // Gh #462: allowed mid-turn. The one thing that would be
                    // lost is a *running* background turn - its stream keeps
                    // landing in a transcript about to be dropped, so the work
                    // would be invisible and unrecoverable. That is the same
                    // destructive question as closing the active tab, so it
                    // takes the same narrow refusal.
                    let work = self.tabs.get(index).and_then(|tab| self.tab_work(tab.id));
                    if let Some(work) = work {
                        let text = match work {
                            crate::chat_tab_ids::TabWork::Turn => {
                                "that tab's turn is still running; switch to it and press Ctrl+C first"
                            }
                            crate::chat_tab_ids::TabWork::Compaction => {
                                "that tab is compacting; wait until it finishes"
                            }
                            crate::chat_tab_ids::TabWork::BranchSummary => {
                                "that tab is summarizing a branch; wait until it finishes"
                            }
                            crate::chat_tab_ids::TabWork::Command => {
                                "that tab's command is still running; Esc cancels it"
                            }
                        };
                        self.toast(text.to_string());
                    } else if self.tabs.len() > 1 {
                        self.remove_tab(index);
                    }
                }
                true
            }
            TabHit::Add => {
                self.open_tab();
                true
            }
        }
    }

    /// The dock's tab row in scrollback mode (gh #209): below the
    /// footer, never in the scrollback. One tab shows a right-aligned
    /// `[+]`; more show the full bar.
    pub(crate) fn tab_bar_main(&self, width: u16) -> Vec<String> {
        if self.tabs.len() < 2 {
            if self.world.options.hooks.new_session.is_none() {
                return Vec::new();
            }
            let pad = (width as usize).saturating_sub(3);
            return vec![format!("{}{}", " ".repeat(pad), "[+]")];
        }
        self.tabs_widget().render(width)
    }

    /// The fullscreen tab row (gh #209): row 0, top-anchored. One tab
    /// shows a top-left `[+]`; more show the full bar.
    pub(crate) fn tab_bar_alt(&self, width: u16) -> Vec<String> {
        if self.tabs.len() < 2 {
            if self.world.options.hooks.new_session.is_none() {
                return Vec::new();
            }
            return vec!["[+]".to_string()];
        }
        self.tabs_widget().render(width)
    }

    /// Fullscreen rows above the transcript (gh #209): the tab bar
    /// owns row 0 when it shows, else zero. Mouse math subtracts
    /// this to reach transcript rows; the bar is dock-bottom in
    /// scrollback mode, so nothing shifts there.
    pub(crate) fn tab_top(&self, width: u16) -> u16 {
        if !self.screen_mode {
            return 0;
        }
        self.tab_bar_alt(width).len() as u16
    }

    /// Map a fullscreen cell to the tab bar (gh #209): row 0 only,
    /// `None` anywhere else (single `[+]` included - it spans the
    /// row's first cells).
    pub(crate) fn tab_hit(&self, col: u16, row: u16, width: u16) -> Option<TabHit> {
        if row != 0 {
            return None;
        }
        let can_add = self.world.options.hooks.new_session.is_some();
        if self.tabs.len() < 2 {
            if !can_add {
                return None;
            }
            // The lone `[+]` occupies the row's first three cells.
            return (col < 3).then_some(TabHit::Add);
        }
        self.tabs_widget().tab_at(col, 0, width)
    }

    /// Tab-bar keys (gh #209): new, close (empty composer only, so
    /// Ctrl+W keeps deleting words with text), cycle, and Alt+digit
    /// direct jumps. Pickers own the keyboard while open (above),
    /// the editor owns the rest below. Returns `true` when handled.
    pub(crate) fn handle_tab_key(&mut self, data: &str, key: Option<&str>) -> bool {
        if self.keybindings.matches(data, "app.tabs.new") {
            self.open_tab();
            return true;
        }
        if self.keybindings.matches(data, "app.tabs.close") && self.editor.text().trim().is_empty()
        {
            self.close_tab();
            return true;
        }
        if self.keybindings.matches(data, "app.tabs.next") {
            self.cycle_tab(1);
            return true;
        }
        if self.keybindings.matches(data, "app.tabs.prev") {
            self.cycle_tab(-1);
            return true;
        }
        if let Some(index) = tab_digit(key) {
            self.select_tab(index);
            return true;
        }
        false
    }

    /// Seed the first tab (gh #209): the current session when the
    /// host names one, else an empty anchor. Called once from
    /// `Chat::new`; later tabs join through `open_tab`.
    pub(crate) fn seed_tabs(&mut self) {
        let id = self
            .world
            .options
            .hooks
            .current_session_id
            .as_ref()
            .map(|current| current())
            .unwrap_or_default();
        let title = if id.trim().is_empty() {
            "untitled".to_string()
        } else {
            self.resolve_tab_title(&id)
                .unwrap_or_else(|| "untitled".to_string())
        };
        let tab_id = self.new_tab_id();
        self.tabs = vec![SessionTab {
            id: tab_id,
            session_id: id,
            title,
            editor: String::new(),
            scroll: 0,
            running: false,
            unread: false,
            state: None,
            fleet: self.world.options.fleet.clone().unwrap_or_else(new_fleet),
        }];
        self.active_tab = 0;
        self.live_tab = 0;
        self.tab_history.clear();
        self.sync_open_sessions();
        self.sync_live_fleet();
    }

    /// This tab's delegate fleet (gh #674).
    pub(crate) fn live_fleet(&self) -> Option<lca_protocol::fleet::SharedFleet> {
        self.tabs.get(self.live_tab).map(|tab| tab.fleet.clone())
    }

    /// Keep the live transcript's `Ctrl+O` fleet report on the same cell the
    /// footer and the active turn read.
    pub(crate) fn sync_live_fleet(&mut self) {
        let fleet = self.live_fleet();
        if let Some(shared) = &fleet {
            self.world.options.fleet = Some(shared.clone());
        }
        self.transcript.set_fleet(fleet);
    }

    /// Clear only the visible idle tab's fleet (session switch / branch jump),
    /// never a background owner's rows (gh #674).
    pub(crate) fn clear_active_fleet(&mut self) {
        if let Some(tab) = self.tabs.get(self.active_tab) {
            lca_protocol::fleet::lock(&tab.fleet).clear();
        }
    }
}

/// A fresh per-tab delegate fleet cell (gh #674).
pub(crate) fn new_fleet() -> lca_protocol::fleet::SharedFleet {
    std::sync::Arc::new(std::sync::Mutex::new(lca_protocol::fleet::Fleet::new()))
}

impl Chat {
    /// Record that the running turn has stopped (gh #462): the owning tab
    /// stops reporting a running marker, gains the unread marker when it
    /// settled off-screen, and the interface forgets the owner.
    ///
    /// Called from `TurnState::reap`, which is the one place that knows the
    /// worker thread has really finished - a turn can end without emitting
    /// `TurnEnded` (a join failure, an early error), and the tab bar must not
    /// pulse forever because of it.
    pub(crate) fn settle_turn_tab(&mut self) {
        let Some(owner) = self.turn_tab.take() else {
            return;
        };
        let visible = self.visible_tab();
        let Some(index) = self.tab_index(owner) else {
            return;
        };
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.running = false;
            if owner != visible {
                tab.unread = true;
            }
        }
    }

    /// Land a session switch that arrived while a turn was running (gh #462).
    ///
    /// Called at settle, once the worker has stopped writing. `switch_session`
    /// replays the records, which the incoming tab already holds in its
    /// `TabStream` - so the replay lands in the parked copy and is discarded,
    /// exactly as a normal switch would leave it. What matters is that the
    /// host's binding now names the visible tab's session, so the *next* turn
    /// writes where the user expects.
    pub(crate) fn apply_deferred_host_switch(&mut self) {
        let Some(id) = self.deferred_host_session.take() else {
            return;
        };
        if !self.turn_running {
            self.rebind_host_session(&id);
        }
    }

    /// Point the host's current-session cell at `id` and nothing else (gh #635).
    ///
    /// The quiet half of [`Chat::enter_tab_session`]: no replay, no draft
    /// restore, no toast clearing, no divider. It is what the deferred switch
    /// uses at settle, where the display already moved at switch time and only
    /// the host's write target is left to catch up - and replaying there would
    /// wipe the visible tab's queued messages and whatever the user has typed
    /// since.
    fn rebind_host_session(&mut self, id: &str) {
        if let Some(bind) = self.world.options.hooks.bind_session.clone() {
            bind(id);
        }
    }

    /// Whether `id` is a session **open in a tab** right now (gh #395).
    ///
    /// Every tab holds a live log: the visible one is being written to, and a
    /// background tab's transcript is in memory with its turn possibly running.
    /// So "open" is the whole tab list, not the host's current-session cell - that
    /// cell follows the *visible* tab (gh #635), which would make a background
    /// tab's session look deletable. The host's cell is still asked as a
    /// fallback, because a `Chat` whose tabs are not seeded (an embedder) has no
    /// list to ask.
    pub fn session_is_open(&self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        if self.tabs.iter().any(|tab| tab.session_id == id) {
            return true;
        }
        self.world
            .options
            .hooks
            .current_session_id
            .as_ref()
            .map(|current| current())
            .is_some_and(|current| current == id)
    }

    /// Whether the visible tab owns the running turn (gh #462).
    ///
    /// `Ctrl+C` cancels a turn only when this is true. The rule exists because
    /// a background turn is invisible: cancelling it from another tab destroys
    /// work the user cannot see, and the brief would rather have a narrow
    /// refusal than a silent one. Switching to the owning tab makes it
    /// cancellable again, which is the discoverable answer.
    pub(crate) fn cancellable_turn_visible(&self) -> bool {
        self.turn_running
            && self
                .turn_tab
                .is_none_or(|owner| owner == self.visible_tab())
    }
}

impl Chat {
    // ---------------------------------------------------------------------
    // Read-only accessors for the cross-crate guard
    // (`tests/regressions/462-background-turns-across-tabs.rs`).
    //
    // `UiOptions` has no `Default`, so a second copy of that forty-field
    // fixture in the regression crate would drift; the guard therefore drives
    // a real `Chat` and reads these. They expose state, never behaviour - no
    // caller inside the crate needs them, and every one is a field read.
    // ---------------------------------------------------------------------

    /// How many tabs are open.
    #[doc(hidden)]
    pub fn tabs_len(&self) -> usize {
        self.tabs.len()
    }

    /// The visible tab's index.
    #[doc(hidden)]
    pub fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    /// Which tab owns the running turn, if one is running (gh #462).
    #[doc(hidden)]
    pub fn turn_tab_index(&self) -> Option<usize> {
        self.turn_tab.and_then(|id| self.tab_index(id))
    }

    /// One tab's identity, by bar position (gh #726): a test seam for the
    /// places that build an owned object directly (a `ShellRun`).
    #[doc(hidden)]
    pub fn tab_id_at(&self, index: usize) -> Option<crate::chat_tab_ids::TabId> {
        self.tabs.get(index).map(|tab| tab.id)
    }

    /// Close a tab through the `×` gesture (gh #726): the test seam for the
    /// refusal text a mouse close produces.
    #[doc(hidden)]
    pub fn click_tab_close(&mut self, index: usize) {
        let _ = self.tab_gesture(TabHit::Close(index));
    }

    /// End the running turn and drain its owner's pending queue the way
    /// `TurnState::reap` does (gh #726), capturing the owner before the turn
    /// flags clear. A test seam for the cross-crate regression row that has no
    /// `TurnState`.
    #[doc(hidden)]
    pub fn end_turn_for_test(&mut self) {
        let owner = self.turn_tab.unwrap_or(self.visible_tab());
        self.settle_turn_tab();
        self.turn_running = false;
        self.submit_next_waiting(Some(owner));
    }

    /// Whether a turn is running at all.
    #[doc(hidden)]
    pub fn turn_is_running_hint(&self) -> bool {
        self.turn_running
    }

    /// Whether the visible tab owns the running turn (gh #462).
    #[doc(hidden)]
    pub fn turn_is_owned_by_visible_tab_hint(&self) -> bool {
        self.cancellable_turn_visible()
    }

    /// Begin a turn without going through a submit (gh #462).
    #[doc(hidden)]
    pub fn begin_turn_pub(&mut self, steer: lca_protocol::SteerQueue) {
        self.begin_turn(steer);
    }

    /// Deliver one turn event (gh #462).
    #[doc(hidden)]
    pub fn event(&mut self, event: lca_protocol::TurnEvent) {
        self.on_turn_event(event);
    }

    /// Route one key and report the action it produced (gh #462).
    #[doc(hidden)]
    pub fn press(&mut self, data: &str) -> crate::state::Action {
        self.handle_key(data)
    }

    /// The rendered frame at 100 columns, ANSI stripped (gh #462).
    #[doc(hidden)]
    pub fn rendered_frame(&self) -> String {
        self.render(100)
            .iter()
            .map(|line| lca_tui::engine::text::strip_terminal_sequences(line))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The tab bar as text, ANSI stripped (gh #462).
    #[doc(hidden)]
    pub fn tab_bar_text(&self) -> String {
        self.tab_bar_main(100)
            .iter()
            .map(|line| lca_tui::engine::text::strip_terminal_sequences(line))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// How many messages the **visible** tab's queue holds (gh #635).
    #[doc(hidden)]
    pub fn visible_pending_len(&self) -> usize {
        self.pending.len()
    }

    /// The text of the visible tab's queued messages, in order (gh #635).
    #[doc(hidden)]
    pub fn visible_pending_texts(&self) -> Vec<String> {
        self.pending
            .iter()
            .map(|entry| entry.text.clone())
            .collect()
    }

    /// A tab's saved draft (gh #635): `tabs[index].editor` for a background
    /// tab, the live editor for the visible one.
    #[doc(hidden)]
    pub fn tab_draft(&self, index: usize) -> Option<String> {
        if index == self.active_tab {
            return Some(self.editor.text());
        }
        self.tabs.get(index).map(|tab| tab.editor.clone())
    }

    /// The visible tab's session cost (gh #462).
    #[doc(hidden)]
    pub fn session_cost_for_visible_tab(&self) -> f64 {
        self.usage.cost
    }

    /// Fold a completed turn's usage into the tab that owns it (gh #462):
    /// exactly what `TurnState::reap` does.
    #[doc(hidden)]
    pub fn fold_owned_turn_for_test(&mut self, usage: &lca_protocol::Usage) {
        let owner = self.turn_tab.unwrap_or(self.visible_tab());
        let _ = self.with_tab_state(owner, |chat| chat.fold_turn_usage(usage));
    }

    /// Land a deferred host switch, as `reap` does (gh #635).
    #[doc(hidden)]
    pub fn apply_deferred_host_switch_for_test(&mut self) {
        self.apply_deferred_host_switch();
    }

    /// Record that the running turn stopped (gh #462), as `reap` does.
    #[doc(hidden)]
    pub fn settle_owned_turn_for_test(&mut self) {
        self.settle_turn_tab();
        self.turn_running = false;
    }

    /// Every notice the interface has surfaced (gh #462): floating toasts and
    /// notice lines already in the visible transcript.
    #[doc(hidden)]
    pub fn notice_log(&self) -> Vec<String> {
        let mut out: Vec<String> = self.toasts.iter().map(|toast| toast.text.clone()).collect();
        out.extend(self.transcript.notices());
        out
    }
}

/// An Alt+digit direct jump (gh #209): `alt+1` selects tab 0.
/// Literals like the tree picker's keys - nine rebindable actions
/// would only rename them.
pub(crate) fn tab_digit(key: Option<&str>) -> Option<usize> {
    let name = key?;
    let digit = name.strip_prefix("alt+")?;
    if digit.len() == 1 && ('1'..='9').contains(&digit.chars().next()?) {
        digit.parse::<usize>().ok().map(|n| n - 1)
    } else {
        None
    }
}
