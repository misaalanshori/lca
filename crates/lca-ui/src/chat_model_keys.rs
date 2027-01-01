//! Key handling for the `/model` and `/scoped-models` pickers (gh #396),
//! moved out of `chat_modal_keys.rs` at gate 11's ceiling.

use super::chat::Chat;
use crate::chat_commands::{paste_text, printable};
use crate::chat_pickers::{ModelPicker, ScopedModelsPicker};
use crate::state::Action;

impl Chat {
    /// The `/scoped-models` checklist keys (gh #204 + gh #396): up/down move,
    /// space toggles, `Ctrl+A` toggles the matching rows, printable keys edit
    /// the ranked query, `Alt+Up`/`Alt+Down` reorder without a query.
    pub(super) fn handle_scoped_models_key(
        &mut self,
        data: &str,
        key: Option<&str>,
    ) -> Option<Action> {
        if let Some(mut picker) = self.world.overlays.take::<ScopedModelsPicker>() {
            // Alt+Up/Down arrive in several terminal dialects; read them
            // through the shared matcher rather than parse_key's spelling.
            if lca_tui::engine::keys::matches_key(data, "alt+up") {
                picker.move_selected_entry(-1);
                self.world.overlays.set(picker);
                return Some(Action::Continue);
            }
            if lca_tui::engine::keys::matches_key(data, "alt+down") {
                picker.move_selected_entry(1);
                self.world.overlays.set(picker);
                return Some(Action::Continue);
            }
            match key {
                Some("escape") => {}
                Some("ctrl+c") if !picker.query.is_empty() => {
                    picker.query.clear();
                    picker.refilter();
                    picker.selected = picker.selected.min(picker.matches.len().saturating_sub(1));
                    self.world.overlays.set(picker);
                }
                Some("ctrl+c") => {}
                Some("up") => {
                    picker.selected = picker.selected.saturating_sub(1);
                    self.world.overlays.set(picker);
                }
                Some("down") => {
                    if !picker.matches.is_empty() {
                        picker.selected = (picker.selected + 1).min(picker.matches.len() - 1);
                    }
                    self.world.overlays.set(picker);
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    if let Some(next) = key.and_then(|key| {
                        Self::page_selected(
                            picker.selected,
                            picker.matches.len().saturating_sub(1),
                            key,
                        )
                    }) {
                        picker.selected = next;
                    }
                    self.world.overlays.set(picker);
                }
                Some("space") => {
                    picker.toggle_selected();
                    self.world.overlays.set(picker);
                }
                Some("ctrl+a") => {
                    picker.toggle_matching();
                    self.world.overlays.set(picker);
                }
                Some("backspace") => {
                    picker.query.pop();
                    picker.refilter();
                    self.world.overlays.set(picker);
                }
                Some("enter") => {
                    if picker.checked.is_empty() {
                        self.say("keep at least one model in rotation".to_string());
                        self.world.overlays.set(picker);
                    } else if let Some(save) = self.world.options.hooks.save_scoped_models.clone() {
                        self.invalidate_models();
                        self.say(save(picker.checked.clone()));
                    } else {
                        self.say("scoped models are not available in this host".to_string());
                        self.world.overlays.set(picker);
                    }
                }
                _ => {
                    if let Some(text) = printable(data).or_else(|| paste_text(data)) {
                        picker.query.push_str(&text);
                        picker.refilter();
                        picker.selected = 0;
                    }
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }
        None
    }

    /// The `/model` picker's keys (R9 + gh #396): type-to-filter, `Tab` toggles
    /// the scope row, `Ctrl+S` saves the default.
    pub(super) fn handle_model_picker_key(
        &mut self,
        data: &str,
        key: Option<&str>,
    ) -> Option<Action> {
        if let Some(mut picker) = self.world.overlays.take::<ModelPicker>() {
            match key {
                Some("ctrl+s") => {
                    if let Some(id) = picker.selected_model().map(str::to_string) {
                        let notice = match &self.world.options.hooks.save_default_model {
                            Some(save) => save(&id),
                            None => {
                                "saving a default model is not available in this host".to_string()
                            }
                        };
                        self.say(crate::state::sanitize_block(&notice));
                    }
                    self.world.overlays.set(picker);
                }
                Some("tab") => {
                    picker.toggle_scope();
                    self.world.overlays.set(picker);
                }
                Some("escape") => {}
                Some("enter") => {
                    if let Some(id) = picker.selected_model().map(str::to_string) {
                        let effects = self.with_live_session(|chat| {
                            (chat.world.options.invoke_command)("model", &id)
                        });
                        let silent = effects
                            .iter()
                            .all(|effect| matches!(effect, lca_protocol::CommandEffect::None));
                        if self.run_command_effects(effects) == Action::Submit {
                            return Some(Action::Submit);
                        }
                        if silent {
                            self.say_status("model", format!("model: {id}"));
                        }
                    }
                }
                Some("up") => {
                    picker.selected = picker.selected.saturating_sub(1);
                    self.world.overlays.set(picker);
                }
                Some("down") => {
                    if !picker.matches.is_empty() {
                        picker.selected = (picker.selected + 1).min(picker.matches.len() - 1);
                    }
                    self.world.overlays.set(picker);
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    if let Some(next) = key.and_then(|key| {
                        Self::page_selected(
                            picker.selected,
                            picker.matches.len().saturating_sub(1),
                            key,
                        )
                    }) {
                        picker.selected = next;
                    }
                    self.world.overlays.set(picker);
                }
                Some("backspace") => {
                    picker.query.pop();
                    picker.refilter();
                    self.world.overlays.set(picker);
                }
                _ => {
                    if let Some(text) = printable(data).or_else(|| paste_text(data)) {
                        picker.query.push_str(&text);
                        picker.refilter();
                        picker.selected = 0;
                    }
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }
        None
    }
}
