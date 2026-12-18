//! `TurnState`'s lifecycle → ambient-channel sync (gh #213, gh #369),
//! split from `run.rs` under the workspace's 1,200-line ceiling (gate 11).
//!
//! One `WorkKind` feeds both channels so the tab badge and the taskbar
//! spinner cannot disagree about what "busy" means: a turn, a background
//! `/compact`, and an inline `!`/`!!` run are all work the user is waiting
//! on. The same working condition drives the opt-in title spinner and the
//! opt-in completion notification (both default off).

use std::time::Instant;

use lca_tui::engine::effect::EffectGate;
use lca_tui::engine::terminal::Terminal;

use crate::chat::Chat;
use crate::run::TurnState;
use crate::separator::parse_spinner_frames;

impl TurnState {
    /// Mirror the lifecycle to the tab badge, taskbar indicator, opt-in title
    /// spinner, and opt-in completion notification (gh #213, gh #369).
    ///
    /// Both ambient channels read one [`crate::status::WorkKind`], so a
    /// background `/compact` and a `!`/`!!` run are `working` and drive
    /// `OSC 9;4` exactly as a turn does. The progress gate is the existing
    /// `show_progress` tuning key.
    pub(crate) fn sync_program_status(&mut self, chat: &Chat, terminal: &mut dyn Terminal) {
        self.sync_program_status_at(chat, terminal, Instant::now());
    }

    /// [`Self::sync_program_status`] with the loop's clock injected, so the
    /// title spinner's gated 125 ms pulse is assertable without sleeping.
    pub(crate) fn sync_program_status_at(
        &mut self,
        chat: &Chat,
        terminal: &mut dyn Terminal,
        now: Instant,
    ) {
        let work =
            crate::status::work_state(chat.turn_running, chat.compacting, chat.shell_running());
        crate::status::sync_badge(
            chat,
            work.is_working(),
            self.last_ok,
            &mut self.program_status,
            terminal,
        );
        self.sync_progress(work, chat, terminal);
        self.sync_title(work, chat, terminal, now);
        self.emit_completion(chat, terminal);
    }

    /// Poll a background `/compact` and settle the resting badge from its
    /// outcome (gh #369): a finished compaction becomes `Done`, a failed one
    /// `Error`, never stuck `Working`.
    pub(crate) fn poll_compact(&mut self, chat: &mut Chat) -> bool {
        let changed = chat.poll_compact();
        if let Some(ok) = chat.take_compaction_settled() {
            self.last_ok = Some(ok);
        }
        changed
    }

    /// A terminal handoff (`$EDITOR`, `!` shell handoff, suspend) stopped and
    /// restarted the terminal, which wrote `state=clear`; forget the cached
    /// badge state so the next tick re-emits the live state (gh #369).
    pub(crate) fn apply_terminal_handoff(&mut self, chat: &mut Chat) {
        if chat.take_terminal_handoff() {
            self.program_status = None;
        }
    }

    /// Drive the taskbar spinner from the same [`crate::status::WorkKind`]
    /// (gh #369).
    ///
    /// `set_progress` is only written on a change of the boolean, so the
    /// keepalive (the terminal's own tick) is what keeps it alive; this
    /// method must not re-emit per frame.
    fn sync_progress(
        &mut self,
        work: crate::status::WorkKind,
        chat: &Chat,
        terminal: &mut dyn Terminal,
    ) {
        let active = work.is_working() && chat.display_tuning().show_progress;
        if self.progress_active != active {
            terminal.set_progress(active);
            self.progress_active = active;
        }
    }

    /// Drive the opt-in tab-title spinner (gh #369).
    ///
    /// Default off. While the unified working condition holds and the setting
    /// is on, the title is `⠋ lca — <workspace> — working…` and its frame
    /// advances on the existing gated animation timer (125 ms pulse, never a
    /// new thread or clock); a hidden/overlaid surface freezes the pulse, the
    /// same fail-closed rule the separator's spinner follows. On settle (or
    /// when the setting is turned off live) the idle title with the short
    /// session id is restored.
    fn sync_title(
        &mut self,
        work: crate::status::WorkKind,
        chat: &Chat,
        terminal: &mut dyn Terminal,
        now: Instant,
    ) {
        let workspace = chat.world.options.workspace.to_string_lossy();
        let tuning = chat.display_tuning();
        let frames = parse_spinner_frames(&tuning.spinner_frames);
        let spinner_on = tuning.title_spinner && work.is_working();
        if spinner_on {
            let animated = frames.len() > 1;
            if animated && !self.title_spinning {
                self.title_spinning = true;
                self.title_effect.start(now);
            }
            if !animated && self.title_spinning {
                self.title_spinning = false;
                self.title_effect.finish();
                self.title_effect.reset();
            }
            let frame = if frames.is_empty() {
                ""
            } else if animated {
                // Gh #407 §4.2: a hidden/overlaid interface freezes the pulse
                // instead of animating off screen.
                let gate = EffectGate::new(true, chat.top_layer().is_none());
                self.title_effect.tick(now, gate);
                &frames[self.title_effect.frame() as usize % frames.len()]
            } else {
                &frames[0]
            };
            let title = crate::ambient::working_title(frame, &workspace);
            if self.title_last.as_deref() != Some(title.as_str()) {
                terminal.set_title(&title);
                self.title_last = Some(title);
            }
        } else {
            if self.title_spinning {
                self.title_spinning = false;
                self.title_effect.finish();
                self.title_effect.reset();
            }
            let title =
                crate::ambient::idle_title(&workspace, chat.visible_session_id().as_deref());
            if self.title_last.as_deref() != Some(title.as_str()) {
                terminal.set_title(&title);
                self.title_last = Some(title);
            }
        }
    }

    /// Emit the opt-in completion notification for a turn that settled since
    /// the last tick (gh #369). Default off; when off the pending outcome is
    /// dropped, so turning the setting on later cannot replay an old turn.
    fn emit_completion(&mut self, chat: &Chat, terminal: &mut dyn Terminal) {
        let Some(outcome) = self.completion.take() else {
            return;
        };
        if !chat.display_tuning().notify_on_complete {
            return;
        }
        let session = chat.visible_session_id();
        let body = crate::ambient::completion_body(outcome, session.as_deref());
        terminal.notify(crate::ambient::NOTIFICATION_TITLE, &body);
    }

    /// Restore the idle title on shutdown if the working title is showing, so
    /// an exit mid-turn cannot leave a spinner in the terminal tab.
    pub(crate) fn restore_idle_title(&mut self, chat: &Chat, terminal: &mut dyn Terminal) {
        if self.title_spinning {
            self.title_spinning = false;
            self.title_effect.finish();
            self.title_effect.reset();
        }
        let workspace = chat.world.options.workspace.to_string_lossy();
        let title = crate::ambient::idle_title(&workspace, chat.visible_session_id().as_deref());
        if self.title_last.as_deref() != Some(title.as_str()) {
            terminal.set_title(&title);
            self.title_last = Some(title);
        }
    }
}
