//! Extension-owned command dispatch: the executor for a command's **ordered plan**
//! (gh #123), the shared tail of host and async paths, and prompt-template
//! expansion. Split from `chat_commands.rs` for the workspace file ceiling (gate 11).
//!
//! # The plan, and its stop rule
//!
//! A command returns `list<effect>` and the host runs the members **in order**,
//! stopping at the first one that cannot proceed:
//!
//! | effect | continues? | why |
//! |---|---|---|
//! | `insert-text` | yes | the editor gains text; nothing is committed |
//! | `submit-prompt` | **no** | it starts a turn - the rest of the plan was for a state that no longer exists |
//! | `send-message` | **no** | same, without touching the editor |
//! | `switch-session` | **no** | the transcript is replaced; the plan was written for the session it started in |
//! | `set-model` | yes | delegates to `/model`'s own effects, which stop themselves |
//! | `show-widget` | yes | it is a line of output |
//! | `confirm` | **no (yet)** | the rest of the plan is parked until the user answers |
//! | `none` | yes | a legal no-op member |
//!
//! A declined `confirm` ends the command there and is **not an error**: the plan
//! stopped for the reason a plan is allowed to stop.

use super::chat::Chat;
use crate::Action;
use lca_protocol::CommandEffect;

/// The most effects one command's plan may apply.
///
/// The plan is guest-authored data, and the executor is a loop over it: without a
/// ceiling a guest could make one keypress paint ten thousand lines. Sized well
/// above any real command (the fixture uses three) and reported when hit, so a
/// plan that hits it is a fact the reader sees rather than a silent truncation.
pub(crate) const MAX_EFFECTS: usize = 32;

impl Chat {
    /// Dispatch an extension's command: ask the host for its plan, then execute it.
    ///
    /// Gh #224: a command whose spec declares `extras["dialogs"] = "true"` runs
    /// on a worker thread instead. `ui-dialogs` refuses on the loop thread (the
    /// modal it would wait for needs this thread to answer), so the loop stays
    /// free while the guest asks and applies the plan when it returns
    /// ([`Self::poll_dialog_command`]). Every other command stays synchronous
    /// under the loop-thread gate, exactly as before.
    pub(crate) fn dispatch_extension_command(&mut self, name: &str, argument: &str) -> Action {
        self.with_live_session(|chat| chat.dispatch_extension_command_scoped(name, argument))
    }

    fn dispatch_extension_command_scoped(&mut self, name: &str, argument: &str) -> Action {
        if self
            .world
            .options
            .dialog_commands
            .iter()
            .any(|declared| declared == name)
        {
            if self.dialog_command.is_some() {
                self.say("a command is already waiting on your answer".to_string());
                return Action::Continue;
            }
            let invoke = self.world.options.invoke_command.clone();
            let waker = self.world.waker.clone();
            let routed = name.to_string();
            let argument = argument.to_string();
            let (tx, rx) = std::sync::mpsc::channel();
            let session = lca_tools::current_session_scope();
            let spawned = std::thread::Builder::new()
                .name("lca-dialog-command".to_string())
                .spawn(move || {
                    let _scope = lca_tools::SessionScopeGuard::enter(session.as_deref());
                    let effects = invoke(&routed, &argument);
                    let _ = tx.send(effects);
                    if let Some(waker) = waker {
                        waker.wake();
                    }
                });
            match spawned {
                Ok(_) => {
                    // Gh #726: the tab that invoked the command, by id.
                    self.dialog_command = Some((self.live_tab_id(), rx));
                    return Action::Continue;
                }
                Err(_) => {
                    // Falling back to the loop thread would deadlock a dialog,
                    // so say why no command ran rather than risk it.
                    self.say(format!("cannot start /{name}: no thread available"));
                    return Action::Continue;
                }
            }
        }
        let effects =
            lca_tools::without_dialogs(|| (self.world.options.invoke_command)(name, argument));
        // Gh #726: the host has set its compaction state to `Running` before
        // returning, so the owner is this tab at this moment - including a
        // `/compact` dispatched from a hidden tab's queue.
        if name == "compact" {
            let _ = self.poll_compact();
        }
        self.run_command_effects(effects)
    }

    /// Collect a finished dialog-capable command's plan and apply it (gh #224).
    ///
    /// Called once per loop iteration; returns whether anything changed. The
    /// plan lands in the tab that invoked the command, and a queue flush that
    /// parked behind the command resumes here when nothing else is running.
    pub(crate) fn poll_dialog_command(&mut self) -> bool {
        let Some((tab, rx)) = &self.dialog_command else {
            return false;
        };
        let tab = *tab;
        match rx.try_recv() {
            Ok(effects) => {
                self.dialog_command = None;
                if self.tab_index(tab).is_none() {
                    // Gh #726: the owning tab is gone, so the result is dropped
                    // and never applied to a neighbouring tab.
                    self.toast(
                        "a command finished after its tab was closed; its result was dropped"
                            .to_string(),
                    );
                    self.resume_parked_queue(None);
                    return true;
                }
                let _ = self.with_tab_state(tab, |chat| {
                    let _ = chat.run_command_effects(effects);
                });
                self.resume_parked_queue(Some(tab));
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.dialog_command = None;
                let closed = self.tab_index(tab).is_none();
                if closed {
                    self.toast(
                        "a command finished after its tab was closed; its result was dropped"
                            .to_string(),
                    );
                }
                self.resume_parked_queue((!closed).then_some(tab));
                true
            }
        }
    }

    /// Resume a queue a dialog-capable command parked (gh #224, gh #726): the
    /// parked queue belongs to the command's tab, not to whatever tab is visible.
    /// A closed command tab passes `None`, so the oldest waiting tab goes next
    /// (gh #737).
    fn resume_parked_queue(&mut self, owner: Option<crate::chat_tab_ids::TabId>) {
        if !self.queue_parked_for_command {
            return;
        }
        self.queue_parked_for_command = false;
        if self.dialog_command.is_some() || self.turn_running || self.has_submitted() {
            return;
        }
        if let Some(tab) = owner {
            let _ = self.with_tab_state(tab, |chat| {
                if !chat.compaction_queued.is_empty() {
                    let _ = chat.flush_compaction_queue();
                }
            });
        }
        self.submit_next_waiting(owner);
    }

    /// Apply an ordered plan (gh #123). See the module doc for the stop rule.
    pub(crate) fn run_command_effects(&mut self, effects: Vec<CommandEffect>) -> Action {
        // A queue rather than a `for`: a `confirm` parks everything after it, and
        // the remainder is exactly what is still unvisited.
        let mut queue: std::collections::VecDeque<CommandEffect> = effects.into();
        let mut applied = 0usize;
        while let Some(effect) = queue.pop_front() {
            if applied >= MAX_EFFECTS {
                self.say(format!(
                    "the command returned more than {MAX_EFFECTS} actions; stopped there"
                ));
                break;
            }
            applied += 1;
            match effect {
                CommandEffect::ShowWidget(text) => {
                    let text = crate::state::sanitize_block(&text);
                    self.say_command_output(text);
                }
                CommandEffect::AttachImage {
                    media_type,
                    bytes,
                    path,
                    note,
                } => {
                    let mut info = lca_tui::widgets::image::ImageInfo::new(&media_type, &bytes);
                    // Gh #324 gap 5: the host knows the file; the fallback links to it.
                    info.path = path;
                    self.transcript.push_image(info, bytes);
                    self.say(crate::state::sanitize_block(&note));
                }
                CommandEffect::InsertText(text) => {
                    // Gh #403 gap 3: through the paste classifier, so a command that
                    // inserts a large blob (the built-in `/paste`'s text outcome is the
                    // only one today) lands as a chip instead of megabytes in the
                    // buffer. The submitted bytes are identical - the chip expands at
                    // submit - so this changes what the user sees, not what is sent.
                    self.editor.insert_paste(&text);
                }
                // `submit-prompt` submits **the editor's buffer**: the command's text
                // is put there and then taken (the same `submit()` a typed Enter runs),
                // so the composer is left empty and the prompt reads as the user's own.
                // `send-message` below delivers its text without touching the editor,
                // which is the whole difference between the two (gh #123).
                CommandEffect::SubmitPrompt(text) => {
                    self.editor.set_text(&crate::state::sanitize_block(&text));
                    let submitted = self.editor.submit();
                    self.transcript.push_user(submitted.clone());
                    self.submitted_queue = None;
                    self.submit_live(submitted);
                    return Action::Submit;
                }
                CommandEffect::SendMessage(text) => {
                    let text = crate::state::sanitize_block(&text);
                    self.transcript.push_user(text.clone());
                    self.submitted_queue = None;
                    self.submit_live(text);
                    return Action::Submit;
                }
                // Reuse the session switch every other surface uses (`/resume`,
                // `/tabs`, the branch path): it refuses while a turn runs, replays
                // the records, and says what happened.
                CommandEffect::SwitchSession(id) => {
                    self.switch_or_announce(&id);
                    return Action::Continue;
                }
                // Reuse `/model` itself rather than opening a second path to the
                // model cell: the built-in command owns resolution, the thinking
                // clamp, and the persistence.
                CommandEffect::SetModel(id) => {
                    let nested = (self.world.options.invoke_command)("model", &id);
                    let action = self.run_command_effects(nested);
                    if action != Action::Continue {
                        return action;
                    }
                }
                // The gate: park the rest of the plan and wait for the user. The
                // command is neither failed nor finished; the answer decides
                // (`chat_confirm::handle_command_confirm` runs what is parked).
                CommandEffect::Confirm(prompt) => {
                    self.world.overlays.set(crate::state::CommandConfirm {
                        prompt,
                        rest: queue.into_iter().collect(),
                    });
                    return Action::Continue;
                }
                CommandEffect::None => {}
            }
        }
        Action::Continue
    }

    /// Expand a prompt template the host registered (gh #58).
    pub(crate) fn expand_template(&mut self, name: &str, argument: &str) -> Option<String> {
        let templates = self.world.options.hooks.prompt_templates.clone()?;
        let template = templates().into_iter().find(|t| t.name == name)?;
        Some(crate::state::sanitize_block(&lca_tools::prompts::expand(
            &template, argument,
        )))
    }
}
