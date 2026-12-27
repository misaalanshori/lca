//! Modal and panel key handling: while a modal or the panel owns
//! the keyboard, keys route here instead of the editor. Split from
//! `chat.rs` for the workspace file ceiling (gate 11). Behaviour
//! unchanged.

use super::chat::Chat;
use crate::chat_commands::{paste_text, printable};
use crate::overlays::ExtensionModal;
use crate::state::Action;
use crate::state::PickerPrompt;
use crate::state::{DialogModal, PermissionModal, SecretPrompt};
use lca_tui::engine::keys;

impl Chat {
    /// Handle a key while a modal or the panel owns the keyboard.
    pub(crate) fn handle_modal_key(&mut self, data: &str) -> Option<Action> {
        // Gh #407 slice 9: a surface unfocused to the composer stays visible
        // but no longer takes keys.
        if self.overlay_keyboard_paused() {
            return None;
        }
        let key = keys::parse_key(data);
        let key = key.as_deref();
        // Gh #398 gap 3: the inspect keys reach the transcript while a modal
        // question holds the keyboard. A reader who wants to expand a collapsed
        // card before answering must not have to answer (or cancel) blind: the
        // modal stays, its focus does not move, and only the two transcript
        // toggles run. On a permission prompt this counts as "any key" for the
        // auto-approve countdown (FR-UI-18): the user is reading, not answering,
        // so the clock stands down while the question and its worker stay.
        if self.top_layer() == Some(crate::layer_stack::Layer::Modal)
            && self.handle_modal_inspect_key(data)
        {
            return Some(Action::Continue);
        }
        // Gh #636 §3: a permission question is answered **first**, because it is
        // the only surface that can run something (`Decision::Once`). It used to
        // be last in this chain and last in the paint chain, so a prompt that
        // arrived while a `/login` step, a `/bug` review or a confirm was open
        // was invisible *and* keyless - and its FR-UI-18 countdown still ran,
        // silently approving an action nobody was asked about. First here and
        // first in `compose_modals` means the surface that receives a key is the
        // surface on screen, which is also what the countdown's visibility rule
        // reads.
        if self.world.overlays.has::<PermissionModal>() {
            return self.handle_permission(data, key);
        }
        // R4: while a background login step runs, the waiting state owns
        // the keyboard. Escape cancels; every other key is swallowed so it
        // cannot leak into the editor behind the modal.
        if self.world.overlays.has::<String>() {
            if key == Some("escape") {
                if let Some(cancel) = self.world.options.hooks.cancel_login.clone() {
                    cancel();
                }
                self.end_login_with("login cancelled");
            }
            return Some(Action::Continue);
        }
        // A host-rendered dialog owns the keyboard outright (gh #124):
        // nothing behind it hears a key while it is open.
        if self.world.overlays.has::<DialogModal>() {
            return crate::dialogs::handle_dialog(self, data, key);
        }
        // The panel toggle is a host binding (gh #172): it works while
        // the panel is open too, or the open panel would eat the very
        // key that closes it and trap `/exit` behind it.
        if self.keybindings.matches(data, "app.panel.toggle") {
            self.world.panel_open = !self.world.panel_open;
            return Some(Action::Continue);
        }
        self.handle_login_picker(key)
            .or_else(|| self.handle_login_secret(data, key))
            .or_else(|| self.handle_login_grant(key))
            .or_else(|| self.handle_switch_confirm(key))
            .or_else(|| self.handle_command_confirm(key))
            .or_else(|| self.handle_branch_choice(key))
            .or_else(|| self.handle_bug_review(data, key))
            .or_else(|| self.handle_extension_modal(data, key))
            .or_else(|| self.handle_panel(data, key))
    }

    /// Route the transcript inspect keys while a modal owns the keyboard
    /// (gh #398 gap 3): `app.tools.expand` toggles the startup table and tool
    /// cards, `app.thinking.toggle` toggles the thinking runs. Returns true when
    /// the key was one of them, so the caller consumes it without reaching the
    /// modal's own answer handler.
    fn handle_modal_inspect_key(&mut self, data: &str) -> bool {
        let expand = self.keybindings.matches(data, "app.tools.expand");
        let thinking = self.keybindings.matches(data, "app.thinking.toggle");
        if !expand && !thinking {
            return false;
        }
        if let Some(modal) = self
            .world
            .overlays
            .get_mut::<crate::state::PermissionModal>()
        {
            modal.remaining_auto_approve = None;
            modal.countdown_seen = None;
        }
        if expand {
            let _ = self.transcript.toggle_startup_resources();
            self.transcript.toggle_tools_expanded();
        }
        if thinking {
            self.transcript.toggle_thinking_expanded();
        }
        true
    }

    /// End the login flow: spill its trail to the transcript, then say why
    /// (gh #398 gap 2).
    ///
    /// A cancel is the one ending where nothing else would be said, so without
    /// the trail a cancelled login and a hung one would look the same.
    pub(super) fn end_login_with(&mut self, notice: &str) {
        if let Some(trail) = crate::state::end_login(&mut self.world) {
            self.say(trail);
        }
        self.say(notice.to_string());
    }

    /// The `/login` list picker, while open.
    fn handle_login_picker(&mut self, key: Option<&str>) -> Option<Action> {
        let mut prompt = self.world.overlays.take::<PickerPrompt>()?;
        match key {
            Some("escape") => self.end_login_with("login cancelled"),
            Some("up" | "k") => {
                prompt.selected = prompt.selected.saturating_sub(1);
                self.world.overlays.set(prompt);
            }
            Some("down" | "j") => {
                prompt.selected = (prompt.selected + 1).min(prompt.options.len().saturating_sub(1));
                self.world.overlays.set(prompt);
            }
            Some("enter") => {
                if let Some(option) = prompt.options.get(prompt.selected).cloned()
                    && let Some(pick) = self.world.options.pick_login.clone()
                {
                    let next = pick(&option.provider, &option.id);
                    self.apply_login_next(next);
                }
            }
            _ => {
                self.world.overlays.set(prompt);
            }
        }
        Some(Action::Continue)
    }

    /// The `/login` masked single-line prompt, while open.
    fn handle_login_secret(&mut self, data: &str, key: Option<&str>) -> Option<Action> {
        let mut prompt = self.world.overlays.take::<SecretPrompt>()?;
        // R1: paste is a primitive of every text input. A pasted key,
        // base URL, or model id lands in the same buffer the typist
        // fills, so it is masked when the field is masked.
        if let Some(text) = paste_text(data) {
            prompt.input.push_str(&text);
            self.world.overlays.set(prompt);
            return Some(Action::Continue);
        }
        match key {
            Some("escape") => self.end_login_with("login cancelled"),
            Some("enter") => {
                let typed = std::mem::take(&mut prompt.input);
                if typed.is_empty() {
                    self.say("nothing was entered".to_string());
                } else {
                    // Gh #398 gap 2: the answered step joins the trail *before*
                    // the next step arrives, because applying the next step is
                    // what used to clear it. Recorded outside the `complete_login`
                    // branch too: a host that installs no seam still had its step
                    // answered, and the trail is the interface's own record.
                    crate::state::record_login_answer(&mut self.world, &prompt, &typed);
                    if let Some(complete) = self.world.options.complete_login.clone() {
                        let next = complete(&prompt.provider, &typed);
                        self.apply_login_next(next);
                    }
                }
            }
            Some("backspace") => {
                prompt.input.pop();
                self.world.overlays.set(prompt);
            }
            _ => match printable(data) {
                Some(text) => {
                    prompt.input.push_str(&text);
                    self.world.overlays.set(prompt);
                }
                None => {
                    self.world.overlays.set(prompt);
                }
            },
        }
        Some(Action::Continue)
    }

    /// The permission modal, while open.
    fn handle_permission(&mut self, data: &str, key: Option<&str>) -> Option<Action> {
        use lca_permissions::Decision;
        // Gh #407 §4.4: the cancel chord is an **abort**, not one more key that
        // merely stops the countdown. It answers the question `Denied` (never
        // `AutoOnce`, so nothing is logged as an approval nobody gave) and cancels
        // the turn that was waiting on it - a key whose whole meaning is "stop"
        // must not leave the work running behind a question it dismissed.
        //
        // Every other key keeps FR-UI-18's rule: the question stays and so does
        // the worker, so a reader who is thinking cannot be auto-approved.
        if self.keybindings.matches(data, "app.clear") {
            let _ = crate::overlays::abort(self);
            return Some(if self.cancellable_turn_visible() {
                Action::CancelTurn
            } else {
                Action::Continue
            });
        }
        let crate::state::PermissionModal {
            action,
            public_site,
            respond,
            remaining_auto_approve,
            countdown_seen,
            ask_deadline,
        } = self.world.overlays.take::<PermissionModal>()?;
        let _ = (remaining_auto_approve, countdown_seen);
        let decision = match key {
            Some("o") => Some(Decision::Once),
            Some("a") => Some(Decision::Always),
            // Trust the folder for this session: later in-workspace commands
            // run without a prompt (ADR-0039).
            Some("t") => Some(Decision::TrustFolder),
            // Gh #777: the two open-ended answers exist only on a public-site
            // question; elsewhere p/e are unknown keys (countdown only).
            Some("p") if public_site => Some(Decision::PublicSites(
                lca_permissions::PublicSitesScope::Project,
            )),
            Some("e") if public_site => Some(Decision::PublicSites(
                lca_permissions::PublicSitesScope::Everywhere,
            )),
            Some("d" | "escape" | "enter") => Some(Decision::Denied),
            _ => None,
        };
        match decision {
            Some(decision) => {
                if let Some(respond) = respond {
                    let _ = respond.send(decision);
                }
                if let Decision::PublicSites(scope) = decision {
                    let place = match scope {
                        lca_permissions::PublicSitesScope::Project => "in this project",
                        lca_permissions::PublicSitesScope::Everywhere => "everywhere",
                    };
                    self.say(format!(
                        "Public sites no longer ask {place}. Undo in /grants."
                    ));
                }
            }
            None => {
                // Any other key cancels the countdown but keeps the modal -
                // and its responder, so a later answer still reaches the
                // waiting worker (R11).
                self.world.overlays.set(crate::state::PermissionModal {
                    action,
                    public_site,
                    respond,
                    // Any key cancels the countdown (FR-UI-18). The clock is
                    // cleared with it so re-arming a countdown starts clean.
                    remaining_auto_approve: None,
                    countdown_seen: None,
                    ask_deadline,
                });
            }
        }
        Some(Action::Continue)
    }

    /// An extension modal, while open.
    fn handle_extension_modal(&mut self, data: &str, key: Option<&str>) -> Option<Action> {
        if !self.world.overlays.has::<ExtensionModal>() {
            return None;
        }
        if key == Some("escape") {
            // Gh #407 §4.6: one completion, the same one a teardown runs - the
            // guest is told (so its own cleanup runs) before the frame goes.
            let _ = crate::overlays::finish(
                self,
                crate::overlays::OverlayKind::ExtensionModal,
                crate::overlays::Finish::Dismissed,
            );
            return Some(Action::Continue);
        }
        let input = if key == Some("enter") {
            lca_protocol::UiInput::Submit {
                text: self.editor.text(),
            }
        } else {
            crate::state::key_input(key.unwrap_or(data))
        };
        if let Some(interactor) = self.world.options.ui_events.clone()
            && let Some((_, effect)) = interactor("modal", &input)
        {
            return Some(self.apply_effect(effect));
        }
        Some(Action::Continue)
    }

    /// The extension side panel, while open. Returns `None` when the key
    /// belongs to the panel toggle itself.
    fn handle_panel(&mut self, data: &str, key: Option<&str>) -> Option<Action> {
        if !self.world.panel_open {
            return None;
        }
        // Gh #373 gap 6: a panel hidden by its own breakpoint does not own the
        // keyboard. Without this it quietly ate the keys of an invisible surface,
        // which is the failure mode the visibility predicate exists to prevent -
        // hiding it in the painter only would have made it worse, not better.
        if !self.panel_shown_now() {
            return None;
        }
        if key == Some("ctrl+p") {
            return None;
        }
        let input = crate::state::key_input(key.unwrap_or(data));
        if let Some(interactor) = self.world.options.ui_events.clone() {
            if let Some((_, effect)) = interactor("panel", &input) {
                return Some(self.apply_effect(effect));
            }
            self.world.panel_open = false;
        }
        None
    }

    /// Apply one extension effect (from real user input only, FR-UI-6).
    pub(super) fn apply_effect(&mut self, effect: lca_protocol::UiEffect) -> Action {
        use lca_protocol::UiEffect;
        match effect {
            UiEffect::None => Action::Continue,
            UiEffect::CloseModal => {
                self.world.overlays.clear::<ExtensionModal>();
                Action::Continue
            }
            UiEffect::OpenModal => {
                self.world.overlays.set(ExtensionModal);
                Action::Continue
            }
            UiEffect::ShowNotice(text) => {
                self.say(crate::state::sanitize_block(&text));
                Action::Continue
            }
            UiEffect::InsertText(text) => {
                self.editor.insert_str(&crate::state::sanitize_block(&text));
                Action::Continue
            }
            UiEffect::SubmitPrompt(text) => {
                self.submitted_queue = None;
                self.submit_live(text);
                Action::Submit
            }
        }
    }
}
