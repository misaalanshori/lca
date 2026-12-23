//! Session management commands and the in-place switch path: `/tree`,
//! `/fork`, `/resume`, `/rename`/`/name`, and `/clone`/`/jump`'s shared
//! machinery.
//!
//! Split from `chat_commands.rs` at the 1,200-line ceiling (gh #574). The
//! dispatcher stays there; what moves is the *family* it routes to - every
//! method whose subject is a **session** (fork it, branch it, switch it,
//! name it, replay its records) rather than this process's configuration.
//! `switch_or_announce`/`replay_records` sit here because they are how a
//! session lands, not how a command is parsed.
//!
//! The orphaned doc comment that used to sit above `commit_tree_label` (a
//! leftover from an earlier split, describing an `expand_template` that had
//! already moved to `chat_ext_commands.rs`) was dropped rather than carried.

use super::chat::Chat;
use crate::chat_pickers::TreePicker;
use crate::resume::{ResumePicker, ResumeScope};

impl Chat {
    /// Commit a tree label edit (gh #231): the hook bookmarks (or
    /// clears) by record id, then the navigator rebuilds so the mark
    /// shows on the same frame.
    pub(crate) fn commit_tree_label(&mut self, id: &str, name: &str) {
        let Some(label) = self.world.options.hooks.label_record.clone() else {
            self.say("labeling is not available in this host".to_string());
            return;
        };
        match label(id, name) {
            Ok(notice) => {
                self.say(notice);
                let rows = self
                    .world
                    .options
                    .hooks
                    .session_tree
                    .as_ref()
                    .map(|tree| tree())
                    .unwrap_or_default();
                if rows.is_empty() {
                    self.world.overlays.clear::<TreePicker>();
                } else if let Some(picker) = self.world.overlays.get_mut::<TreePicker>() {
                    let selected = picker.selected_id();
                    picker.rows = rows;
                    picker.rebuild();
                    picker.restore(selected);
                }
            }
            Err(err) => self.say(err),
        }
    }

    /// Open the `/tree` DAG navigator (FR-UI-16, gh #132, gh #231):
    /// an empty list names it instead of opening. The filter opens on
    /// `ui.tree_filter_mode` (active now, not inert).
    pub fn open_tree_picker(&mut self) {
        let rows = self
            .world
            .options
            .hooks
            .session_tree
            .as_ref()
            .map(|tree| tree())
            .unwrap_or_default();
        if rows.is_empty() {
            self.say("no branches yet".to_string());
        } else {
            let mode = self
                .world
                .options
                .hooks
                .tree_filter_mode
                .as_ref()
                .map(|read| read())
                .unwrap_or_default();
            self.world.overlays.set(TreePicker::new(
                rows,
                crate::chat_pickers::TreeFilter::parse(&mode),
            ));
        }
    }

    /// Ask to delete the highlighted session (gh #75, gh #395): the one place
    /// that decides whether the question may be asked at all.
    ///
    /// Three answers, and each says why:
    ///
    /// - a host with no writer cannot delete here, and says so instead of asking
    ///   a question whose `enter` would do nothing;
    /// - **a session open in a tab is refused.** It is not just the active tab:
    ///   every tab holds a live log (a background tab's transcript is in memory
    ///   and its turn may be writing to it), so the guard asks the tab list, not
    ///   the host's current-session cell - which follows the *visible* tab. The
    ///   notice names the fact and how long it holds: until the session is closed
    ///   in that tab. A **fork** of an open session is not open, so it is
    ///   deletable like any other;
    /// - otherwise the confirm is armed, **by id**, so the list cannot move the
    ///   question to another row before it is answered.
    pub(crate) fn request_resume_delete(&mut self, picker: &mut ResumePicker) {
        if self.world.options.hooks.delete_session.is_none() {
            // The transcript is **under** the overlay, so a notice alone would be
            // invisible at the moment it matters: the refusal is also the picker's
            // one-line status, where the reader is looking (2026-12-14's manual
            // pass: `Ctrl+D` on the live session looked like a dead key).
            let line = "deleting sessions is not available in this host";
            self.say(line.to_string());
            picker.status = Some(line.to_string());
            return;
        }
        let target = picker
            .matches
            .get(picker.selected)
            .and_then(|index| picker.entries.get(*index))
            .map(|entry| (entry.id.clone(), entry.title.clone()));
        let Some((id, title)) = target else {
            return;
        };
        if self.session_is_open(&id) {
            let line = format!(
                "'{title}' is open in a tab here, so it cannot be deleted until you switch that \
                 tab to another session or close it - deleting it would take the log out from \
                 under it"
            );
            self.say(line.clone());
            picker.status = Some(line);
            return;
        }
        picker.confirming = Some(id);
    }

    /// Commit a resume delete confirm (gh #75, gh #395): the hook trashes **by
    /// id** - the id the confirm was armed with, not whatever row is highlighted
    /// now - then the list rebuilds from the host so the row is really gone (not
    /// just hidden).
    pub(crate) fn commit_resume_delete(&mut self, id: Option<String>) {
        let Some(delete) = self.world.options.hooks.delete_session.clone() else {
            self.say("deleting sessions is not available in this host".to_string());
            return;
        };
        let Some(id) = id else {
            return;
        };
        match delete(&id) {
            Ok(notice) => {
                self.say(notice);
                // Gh #395 slice 3: the row goes **now**, through the picker's own
                // removal rule, so a host with only the stream (no synchronous
                // list) still sees it leave and the cursor land on its neighbour.
                if let Some(picker) = self.world.overlays.get_mut::<ResumePicker>() {
                    picker.remove(&id);
                }
                // Gh #395 slice 4: the reload is the same re-enumeration a scope
                // switch makes, so a streaming host re-reads the store's truth and
                // a synchronous one hands back a finished snapshot - one path, and
                // the cursor rule is the picker's either way.
                self.refresh_resume_list();
            }
            Err(err) => self.say(err),
        }
    }

    /// Rename the highlighted session in place (`Ctrl+R`, gh #395 slice 4): the
    /// one place that decides whether a draft becomes a name.
    ///
    /// Two answers, and they differ by **who can fix it**:
    ///
    /// - a draft that breaks the name rule (empty after trimming, over the cap)
    ///   stays in the input with the rule on screen, because the reader's own text
    ///   is the thing to change;
    /// - a host refusal (the session is not in this folder, the log cannot be
    ///   written) closes the input and puts the row back, because nothing the
    ///   reader can type would change it.
    ///
    /// On success the row shows the new title **at once** (the batch rule: a local
    /// edit is authoritative until the store is read back), the store's own
    /// append endures it (`session-info` plus `meta.json`), and the list is
    /// re-enumerated because a rename is activity - the session's `modified_ms`
    /// moved, so its place in the tree may have too.
    pub(crate) fn commit_resume_rename(&mut self) {
        let Some(mut picker) = self.world.overlays.take::<ResumePicker>() else {
            return;
        };
        let Some(edit) = picker.rename.clone() else {
            self.world.overlays.set(picker);
            self.sync_composed_focus();
            return;
        };
        let name = match crate::resume::session_name(&edit.draft) {
            Ok(name) => name,
            Err(line) => {
                picker.status = Some(line);
                self.world.overlays.set(picker);
                self.sync_composed_focus();
                return;
            }
        };
        let Some(rename) = self.world.options.hooks.rename_session.clone() else {
            picker.cancel_rename();
            picker.status = Some("renaming is not available in this host - nothing changed".into());
            self.world.overlays.set(picker);
            self.sync_composed_focus();
            return;
        };
        match rename(&edit.id, &name) {
            Ok(notice) => {
                picker.rename_committed(&name);
                self.world.overlays.set(picker);
                self.sync_composed_focus();
                // The tab bar carries the same title (gh #209); one shared
                // refresh updates every open tab for the session (gh #671),
                // active or background.
                self.refresh_tab_title(&edit.id);
                self.say(notice);
                self.refresh_resume_list();
            }
            Err(err) => {
                picker.cancel_rename();
                picker.status = Some(err);
                self.world.overlays.set(picker);
                self.sync_composed_focus();
            }
        }
    }

    /// Open the session picker over the current session (gh #110:
    /// bare `-r` opens here at startup; `/resume` opens here on demand).
    pub fn open_resume_picker(&mut self) {
        // Gh #395 slice 3: a host that can stream opens the picker **empty** and
        // fills it in, so the first frame is the search box and `Loading …`
        // instead of a frozen interface. The synchronous list stays as the
        // fallback for a host (and every existing test) that has only that.
        if self.world.options.hooks.start_session_stream.is_some()
            && self.world.options.hooks.poll_session_stream.is_some()
        {
            self.world
                .overlays
                .set(crate::resume::ResumePicker::streaming());
            self.refresh_resume_list();
            return;
        }
        let entries = self
            .world
            .options
            .hooks
            .session_list
            .as_ref()
            .map(|list| list(ResumeScope::Current))
            .unwrap_or_default();
        if entries.is_empty() {
            self.say(crate::empty_states::empty_state(
                crate::empty_states::EmptySurface::ResumeOpenEmpty,
            ));
        } else {
            self.world
                .overlays
                .set(crate::resume::ResumePicker::new(entries));
        }
    }

    /// Toggle the picker's scope (`Tab`, gh #395 slice 4): the list is rebuilt
    /// from the other scope, and the reader's session is remembered so the
    /// rebuild can land back on it.
    pub(crate) fn toggle_resume_scope(&mut self) {
        let Some(mut picker) = self.world.overlays.take::<ResumePicker>() else {
            return;
        };
        let scope = picker.scope.toggled();
        picker.switch_scope(scope);
        self.world.overlays.set(picker);
        self.refresh_resume_list();
    }

    /// Refill the open picker's list from the store (gh #395 slice 3's stream,
    /// slice 4's scope switch and post-rename refresh).
    ///
    /// Three callers, one body, and the picker keeps its own state (query,
    /// selection, pending anchors): a refresh is a **re-enumeration of the same
    /// view**, not a new picker. A streaming host starts again - which replaces
    /// the receiver, so the previous thread ends on its next send - and a
    /// synchronous host answers with one finished snapshot through the same
    /// `apply_batch` every batch goes through.
    pub(crate) fn refresh_resume_list(&mut self) {
        let scope = self
            .world
            .overlays
            .get::<ResumePicker>()
            .map(|picker| picker.scope)
            .unwrap_or(ResumeScope::Current);
        if let (Some(start), Some(_)) = (
            self.world.options.hooks.start_session_stream.clone(),
            self.world.options.hooks.poll_session_stream.clone(),
        ) {
            start(scope);
            return;
        }
        if let Some(list) = self.world.options.hooks.session_list.clone() {
            let rows = list(scope);
            let total = rows.len();
            if let Some(picker) = self.world.overlays.get_mut::<ResumePicker>() {
                picker.apply_batch(crate::resume::SessionBatch {
                    total,
                    processed: total,
                    entries: rows,
                    done: true,
                    texts: Vec::new(),
                    index: false,
                });
            }
        }
    }

    /// Drain the `/resume` stream and apply every batch that arrived since the
    /// last frame (gh #395 slices 3 and 5). Returns whether anything changed, which
    /// is the caller's one repaint request - a burst of batches therefore costs one
    /// repaint **and one rebuild**, not one each.
    pub fn poll_resume_stream(&mut self) -> bool {
        let Some(poll) = self.world.options.hooks.poll_session_stream.clone() else {
            return false;
        };
        // Polled even with no picker open: the host's receiver must be drained
        // (or replaced on the next start) so a stale stream cannot be replayed
        // into the next picker.
        let batches = poll();
        if batches.is_empty() {
            return false;
        }
        if let Some(picker) = self.world.overlays.get_mut::<ResumePicker>() {
            picker.apply_batches(batches);
        }
        // The burst may have finished an index pass or delivered rows the index
        // still owes: ask again, which starts a pass only when none is running.
        self.resume_index_missing();
        true
    }

    /// Ask the host for the conversation of the sessions the current query needs
    /// (gh #395 slice 5).
    ///
    /// Called after a query edit and after a poll, and it starts at most one pass
    /// at a time: a second start would replace the host's receiver and strand the
    /// first pass's ids. What is left over is asked for when the running pass ends,
    /// because `poll_resume_stream` calls this again on every burst - so "still
    /// missing" is all the state there is, and nothing can stay pending forever.
    pub(crate) fn resume_index_missing(&mut self) {
        let Some(index) = self.world.options.hooks.session_index.clone() else {
            return;
        };
        let Some(picker) = self.world.overlays.get_mut::<ResumePicker>() else {
            return;
        };
        if picker.index_running() {
            return;
        }
        // Wait for the listing before indexing (gh #395 slice 5): a pass started
        // from a half-arrived list would cover only the rows that are in, and the
        // next listing chunk would start another pass - replacing the receiver and
        // stranding the first one's ids. One pass over the finished list is both
        // cheaper and what `Indexing n/m` should count against.
        if !picker.done {
            return;
        }
        let wanted = picker.missing_index();
        if wanted.is_empty() {
            return;
        }
        picker.mark_index_requested(&wanted);
        index(wanted.into_iter().map(|(id, _)| id).collect());
    }

    /// Open the `/fork` user-message picker (gh #203): the transcript's
    /// user messages, latest selected. An empty transcript names it.
    pub fn open_fork_picker(&mut self) {
        let messages: Vec<String> = self
            .transcript
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                crate::transcript::Entry::User(text) => Some(text.clone()),
                _ => None,
            })
            .collect();
        if messages.is_empty() {
            self.say("No messages to fork from".to_string());
        } else {
            self.world
                .overlays
                .set(crate::chat_pickers::ForkPicker::new(messages));
        }
    }

    /// Fork at the nth user message and switch in-process (gh #203): the
    /// fork always lands; a running turn refuses the switch inside
    /// `switch_or_announce` (its notice stands); on a live switch the
    /// message text restores into the editor for immediate re-prompting.
    /// The transcript's user order is the fork's index space (the host
    /// counts the same nth user record); the text is read before the
    /// switch replays the fork over the transcript.
    pub(crate) fn fork_and_switch(&mut self, index: usize) {
        if !self.can_switch_tab(self.active_tab) {
            self.say(
                "this tab's turn is still running; Ctrl+C cancels it before forking".to_string(),
            );
            return;
        }
        self.with_live_session(|chat| chat.fork_and_switch_scoped(index));
    }

    fn fork_and_switch_scoped(&mut self, index: usize) {
        let Some(fork_at) = self.world.options.hooks.fork_at.clone() else {
            self.say("forking is not available in this host".to_string());
            return;
        };
        let text = self
            .transcript
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                crate::transcript::Entry::User(text) => Some(text.clone()),
                _ => None,
            })
            .nth(index);
        let report = fork_at(index);
        match (&report.id, text) {
            (Some(id), Some(text)) => {
                let switched = self.switch_or_announce(id);
                if switched {
                    // The host's notice names the fork; the editor
                    // carries the message for immediate re-prompting.
                    self.editor.set_text(&text);
                }
                // Gh #678: a created fork is always announced with its id even
                // when the switch could not land; no silent orphan.
                // Gh #680: in a volatile run say the fork is run-only.
                let note = self.volatile_session_note();
                self.say(format!("{}{note}", report.notice));
            }
            (Some(_), None) => {
                // The fork exists even when no matching text was replayed into
                // the editor; keep the volatile qualifier on its notice.
                let note = self.volatile_session_note();
                self.say(format!("{}{note}", report.notice));
            }
            _ => self.say(report.notice),
        }
    }

    /// The session the visible tab is on (gh #395 slice 4): the id `/rename`
    /// names to the host, and the row a rename from `/resume` may have to
    /// refresh.
    ///
    /// The tab's own id first: a background tab's session is not the one the
    /// reader is talking about. A host that seeds no tab id (an embedder without
    /// tabs, and every fixture that predates them) still answers
    /// `current_session_id`, so that cell is the fallback rather than a second
    /// rule - `seed_tabs` reads the same cell, so the two cannot disagree about
    /// a tab that has an id.
    pub(crate) fn visible_session_id(&self) -> Option<String> {
        self.tabs
            .get(self.active_tab)
            .map(|tab| tab.session_id.clone())
            .filter(|id| !id.is_empty())
            .or_else(|| {
                self.world
                    .options
                    .hooks
                    .current_session_id
                    .as_ref()
                    .map(|current| current())
                    .filter(|id| !id.is_empty())
            })
    }

    /// Suffix for a session-creating notice in a volatile (`--no-session`
    /// run, gh #680): the new session lives in the temp store and disappears
    /// when the run exits. Empty in a persistent run.
    pub(crate) fn volatile_session_note(&self) -> &'static str {
        if self.world.options.hooks.volatile {
            " (run-only: --no-session deletes it at exit)"
        } else {
            ""
        }
    }

    /// Restore the plan mode, plan and execute-choice for a session from the
    /// host's **audit** view (gh #409 §4.1, gh #666).
    ///
    /// The display records a compacted session replays can omit the
    /// `plan-mode` entry and the assistant `Plan:` block, so every path that
    /// enters a session (startup `--resume`, `/resume`, a tab switch, a
    /// close-tab landing) corrects the display-derived snapshot here. A host
    /// without the hook keeps the display-derived snapshot from `load_records`.
    /// Nothing is written, and restoring the same snapshot twice is idempotent.
    pub(crate) fn restore_session_plan(&self, id: &str) {
        if let Some(resume) = &self.world.options.hooks.resume_plan_mode {
            let snapshot = resume(id);
            self.world.options.hooks.plan_mode.restore(snapshot);
        }
    }

    /// Switch to a session in place when the host supports it (R3), else
    /// print the resume command. Refused while a turn runs: the agent and
    /// its stream must not be swapped mid-flight.
    pub(crate) fn switch_or_announce(&mut self, id: &str) -> bool {
        // Gh #678 + #670: an idle visible tab may navigate while another tab's
        // turn runs; only the tab that owns the turn is refused.
        if !self.can_switch_tab(self.active_tab) {
            self.say("a turn is running; finish or cancel it before switching".to_string());
            return false;
        }
        let background_owner = if self.turn_running {
            self.turn_tab
        } else {
            None
        };
        // gh #233: a switch can change provider readiness.
        self.invalidate_models();
        match self.world.options.hooks.switch_session.as_ref() {
            Some(switch) => match switch(id) {
                Some(records) => {
                    self.replay_records(&records);
                    // Gh #409 §4.1 + gh #666: the display view can have lost the
                    // plan records to a compaction; the shared audit restore is
                    // the same seam startup and tab entry use.
                    self.restore_session_plan(id);
                    // The visible tab now **shows** this session, so it must own it
                    // too. Until this, an in-place switch moved only the host's
                    // current-session cell, and gh #635's per-turn binding then put
                    // that cell back on the tab's *old* id - so the next prompt was
                    // written into the session the reader had just left (found by
                    // the 2026-12-14 manual pass: `/resume`, switch, type, and the
                    // user record lands in the launch session). The tab id is the
                    // write target, so adopting the session here is what makes
                    // "resume and continue" true; it also puts the session under the
                    // live-tab guard, so a resumed session can no longer be deleted
                    // with `Ctrl+D` while it is the one being continued.
                    if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                        tab.session_id = id.to_string();
                    }
                    self.refresh_tab_title(id);
                    self.sync_open_sessions();
                    // Gh #674: an in-place switch changes the visible tab's
                    // session, so its idle fleet rows belong to the session
                    // it just left.
                    self.clear_active_fleet();
                    if let Some(owner) = background_owner {
                        // The switch ran against the host cell; put the running
                        // turn's owner back and let the settle land on this tab
                        // (the same deferred binding `select_tab` uses).
                        self.deferred_host_session = Some(id.to_string());
                        self.bind_session_for(owner);
                    }
                    self.say(format!("switched to session {id}"));
                    true
                }
                None => {
                    // Gh #395 slice 4: a row from another project cannot be
                    // switched to in place (the workspace root, trust decision and
                    // shell are this folder's), so the host names the command that
                    // opens it where it lives. A host that names nothing keeps the
                    // plain refusal rather than inventing a command.
                    let hint = self
                        .world
                        .options
                        .hooks
                        .resume_elsewhere
                        .as_ref()
                        .and_then(|hint| hint(id));
                    match hint {
                        Some(line) => self.say(line),
                        None => self.say(format!("cannot open session {id}")),
                    }
                    false
                }
            },
            None => {
                self.say(format!("resume this branch with: lca --resume {id}"));
                false
            }
        }
    }

    /// Replay records with the live rendering (FR-UI-7), not as plain
    /// lines: the same transcript machinery as a live turn, shared by
    /// session switches and in-place branches.
    pub(crate) fn replay_records(&mut self, records: &[lca_protocol::Record]) {
        // Gh #400 gap 2: the startup header outlives `/new` and a session switch.
        // `clear()` drops every entry, so the header entry is re-pushed here with
        // its expand state carried across - a header that resets on `/new` is worse
        // than one that never expanded (the issue's own words).
        let expanded = self.transcript.startup_resources_expanded();
        self.transcript.clear();
        if !self.startup_header.0.is_empty() || !self.startup_header.1.is_empty() {
            // Cloned out first: the transcript is the live tab's now (gh #635
            // slice 2), so it cannot be mutably borrowed while the header is read.
            let (compact, expanded_rows) =
                (self.startup_header.0.clone(), self.startup_header.1.clone());
            self.transcript
                .push_startup_resources(compact, expanded_rows);
            if expanded {
                self.transcript.toggle_startup_resources();
            }
        }
        self.pending.clear();
        let loader = self.world.options.hooks.load_attachment.clone();
        self.load_records(records, loader.as_ref());
    }

    /// Branch at a tree row and replay the new chain in place (gh #37,
    /// FR-UI-16): the log keeps one file, the transcript shows the
    /// branch. Refused while a turn runs, like a session switch.
    /// Returns whether the branch landed.
    pub(crate) fn branch_and_replay(&mut self, record_id: &str) -> bool {
        if !self.can_switch_tab(self.active_tab) {
            self.say("a turn is running; finish or cancel it before switching".to_string());
            return false;
        }
        self.with_live_session(|chat| chat.branch_and_replay_scoped(record_id))
    }

    fn branch_and_replay_scoped(&mut self, record_id: &str) -> bool {
        match self.world.options.hooks.branch_here.as_ref() {
            Some(branch) => match branch(record_id) {
                Some(records) => {
                    // Gh #674: a branch jump clears only the visible idle
                    // tab's fleet, never a background turn's.
                    self.clear_active_fleet();
                    self.replay_records(&records);
                    self.say(format!("branched at {record_id}; type to continue"));
                    true
                }
                None => {
                    self.say(format!("cannot branch at {record_id}"));
                    false
                }
            },
            None => {
                self.say("branching is not available in this host".to_string());
                false
            }
        }
    }
}
