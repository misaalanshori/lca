//! The modal and picker key handlers: one function per surface that can own
//! the keyboard while it is open.
//!
//! Split from `chat_keys.rs` at the 1,200-line ceiling (gh #574). `chat_keys.rs`
//! keeps the *predicates* - who owns the keyboard, and what a key means when the
//! viewport owns it - and this file keeps the *handlers* those predicates gate:
//! the paging arithmetic every picker shares, the `/settings` row activation, the
//! dispatcher that walks each open picker in turn, and the three pickers whose
//! key handling is large enough to sit on its own (gh #204, gh #203, R2, R9).
//!
//! The seam is dispatch, not subject: a handler here may open or close another
//! surface (a `/settings` row steps aside for the theme picker), because that is
//! what the keyboard's owner does.

use super::chat::Chat;
use super::chat_commands::{paste_text, printable};
use super::chat_pickers::TRUST_OPTIONS;
use super::state::{Action, TrustChoice};
use crate::chat_pickers::SteppedWizard;
use crate::chat_pickers::{
    ForkPicker, GrantPicker, ModelPicker, ScopedModelsPicker, SettingsPicker, ThemePicker,
    ThinkingPicker, TrustPicker,
};
use crate::chat_tree::TreePicker;
use crate::resume::ResumePicker;

impl Chat {
    /// Page/home/end for pickers (gh #226): the rolling window follows
    /// `selected`, so paging is a longer step. The stride matches the
    /// dialog list's ten rows.
    pub(super) const PICKER_PAGE_STRIDE: usize = 10;

    /// Move `selected` for a paging key, clamped into `0..=max`.
    /// `None` for any other key (the caller's match owns those).
    pub(super) fn page_selected(selected: usize, max: usize, key: &str) -> Option<usize> {
        // The parse layer yields camelCase for the tilde sequences
        // (`pageUp`/`pageDown`) and lowercase elsewhere: accept both.
        match key {
            "pageup" | "pageUp" => Some(selected.saturating_sub(Self::PICKER_PAGE_STRIDE)),
            "pagedown" | "pageDown" => {
                Some(selected.saturating_add(Self::PICKER_PAGE_STRIDE).min(max))
            }
            "home" => Some(0),
            "end" => Some(max),
            _ => None,
        }
    }

    /// Activate the `/settings` row under the cursor (gh #174, gh #386 gap 3).
    ///
    /// The **one** activate behaviour: `Enter`, `Right`/`Left` and gh #386 gap 3's
    /// `Space` all route here, in pi's `settings-list.ts::activateItem` order. Three
    /// row shapes: a sub-picker row (`ui.theme`, `thinking`) **steps aside** rather
    /// than closing the list; a row with no cycle values opens its **inline editor**
    /// (gh #174) at the stored value; anything else **cycles** in `forward`'s
    /// direction. Returning the picker on every path is what makes "step aside"
    /// work - the caller stores it, so no arm can silently close the list.
    pub(super) fn activate_setting_row(
        &mut self,
        mut picker: crate::chat_pickers::SettingsPicker,
        forward: bool,
    ) -> crate::chat_pickers::SettingsPicker {
        // Gh #637: **nothing drawn, nothing activated.** The selection is a row
        // and survives a filter, so it can name a row the query hides; acting on
        // that row from a key whose only feedback is the cursor would be an edit
        // the reader cannot see. Enter on a hidden selection is a no-op, and
        // clearing the query brings the row (and the cursor) back.
        if picker.selected_position().is_none() {
            return picker;
        }
        // Cloned out so the borrow ends: two arms call back into `self` mutably.
        let row = picker.selected_row().cloned();
        match row.as_ref().map(|row| row.key.as_str()) {
            Some("ui.theme") => self.open_theme_picker(),
            // Gh #397: the **stepped wizard** (model, then its level), not the flat
            // level picker - a step two that depends on step one, with nothing
            // written until both are confirmed.
            Some("thinking") => self.open_thinking_wizard(),
            _ => {
                let key = row.as_ref().map(|row| row.key.clone()).unwrap_or_default();
                if row.as_ref().is_some_and(|row| row.values.is_empty()) {
                    picker.editing = Some(row.map(|row| row.value).unwrap_or_default());
                } else {
                    let notice = self.cycle_setting(&mut picker, forward);
                    let notice = crate::state::sanitize_block(&notice);
                    self.say_setting_change(&key, notice);
                }
            }
        }
        picker
    }

    /// picker is open, so the editor path runs).
    pub(super) fn handle_picker_key(&mut self, data: &str, key: Option<&str>) -> Option<Action> {
        // Gh #407 slice 9: a surface unfocused to the composer stays visible
        // but no longer takes keys.
        if self.overlay_keyboard_paused() {
            return None;
        }
        // The plan's execute-choice owns the keyboard while it is open (gh #409
        // slice 3). It is a question about what the turn does next, so it is
        // routed before every list picker; the four answers and `escape`-as-
        // stay live in `chat_plan_choice.rs`.
        if self
            .world
            .overlays
            .has::<crate::chat_plan_choice::PlanChoicePicker>()
        {
            let _ = data;
            return Some(self.handle_plan_choice_key(key));
        }
        // The `/tree` navigator owns the keyboard while open (FR-UI-16,
        // gh #231): Up/Down walk, Left/Right fold, `f` cycles filters,
        // `e` edits the bookmark, Enter branches in place.
        if let Some(mut picker) = self.world.overlays.take::<TreePicker>() {
            // A label edit owns every key until it commits (gh #231).
            if picker.editing.is_some() {
                match key {
                    Some("escape") => {
                        picker.editing = None;
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                    Some("enter") => {
                        let name = picker.editing.take().unwrap_or_default();
                        let id = picker.selected_id().unwrap_or_default();
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                        self.commit_tree_label(&id, name.trim());
                    }
                    Some("backspace") => {
                        if let Some(buffer) = picker.editing.as_mut() {
                            buffer.pop();
                        }
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                    _ => {
                        if let Some(text) = printable(data).or_else(|| paste_text(data))
                            && let Some(buffer) = picker.editing.as_mut()
                        {
                            buffer.push_str(&text);
                        }
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                }
                return Some(Action::Continue);
            }
            // gh #394: the dual-action branch keys are read through the
            // binding table, because the arrow-modifier dialects
            // (`CSI 1;3D`, `ESC b`) do not all round-trip through
            // `parse_key`. Fold the fork you are on, else walk the segment;
            // plain Left/Right keep their gh #231 meanings.
            let word_left = self.keybindings.matches(data, "tui.editor.cursorWordLeft");
            let word_right = self.keybindings.matches(data, "tui.editor.cursorWordRight");
            if word_left {
                picker.fold_or_up();
                self.world.overlays.set(picker);
                return Some(Action::Continue);
            }
            if word_right {
                picker.unfold_or_down();
                self.world.overlays.set(picker);
                return Some(Action::Continue);
            }
            match key {
                Some("escape") => {}
                Some("enter") => {
                    // gh #37: tree rows are records now, so Enter
                    // branches in place (session switches live on
                    // `/resume`). Gh #394 AC4: an older row asks whether
                    // to restore code before branching.
                    if let Some(id) = picker.selected_id() {
                        if let Some(turn) = self.tree_branch_back_turn(&picker, &id) {
                            let choice = self.branch_choice_for(&id, turn);
                            self.world.overlays.set(choice);
                        } else {
                            self.branch_and_replay(&id);
                        }
                    } else {
                        self.world.overlays.set(picker);
                    }
                }
                Some("up") | Some("k") => {
                    picker.selected = picker.selected.saturating_sub(1);
                    self.world.overlays.set(picker);
                }
                Some("down") | Some("j") => {
                    picker.selected =
                        (picker.selected + 1).min(picker.visible_len().saturating_sub(1));
                    self.world.overlays.set(picker);
                }
                // gh #231: Left folds (or climbs to the parent),
                // Right unfolds (or drops to the first child).
                Some("left") => {
                    let at = picker.selected;
                    if !picker.toggle_fold_at(at) {
                        picker.move_to_parent();
                    }
                    self.world.overlays.set(picker);
                }
                Some("right") => {
                    if !picker.move_to_first_child() {
                        let at = picker.selected;
                        picker.toggle_fold_at(at);
                    }
                    self.world.overlays.set(picker);
                }
                // gh #231: `f` cycles the filter forward, wrapping.
                Some("f") => {
                    picker.set_filter(picker.filter.cycle_forward());
                    self.world.overlays.set(picker);
                }
                // Gh #601: `s` summarizes the branch being left, then leaves - the
                // explicit trigger the owner's decision names (an explicit key, never
                // automatic-on-navigation: the summary is a model call the user pays
                // for, so it is asked for).
                Some("s") => {
                    if let Some(id) = picker.selected_id() {
                        self.summarize_branch_and_replay(&id);
                    } else {
                        self.world.overlays.set(picker);
                    }
                }
                // gh #231: `e` edits the selected row's bookmark.
                Some("e") => {
                    let current = picker.visible_label(picker.selected).unwrap_or_default();
                    picker.editing = Some(current);
                    self.world.overlays.set(picker);
                    self.sync_composed_focus();
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    if let Some(next) = key.and_then(|key| {
                        Self::page_selected(
                            picker.selected,
                            picker.visible_len().saturating_sub(1),
                            key,
                        )
                    }) {
                        picker.selected = next;
                    }
                    self.world.overlays.set(picker);
                }
                _ => {
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }

        // The `/grants` view owns the keyboard while open (S8): Up/Down
        // move, Enter revokes a revocable row (or names the manual path for
        // an install-consent one), Esc closes.
        if let Some(mut picker) = self.world.overlays.take::<GrantPicker>() {
            match key {
                Some("escape") => {}
                Some("enter") => {
                    if let Some(entry) = picker.entries.get(picker.selected).cloned() {
                        let report = self.revoke_grant(&entry);
                        self.say(report);
                        if let Some(list) = self.world.options.hooks.grants.as_ref()
                            && let Ok(entries) =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| list()))
                        {
                            if entries.is_empty() {
                                return Some(Action::Continue);
                            }
                            picker.selected = picker.selected.min(entries.len() - 1);
                            picker.entries = entries;
                        }
                    }
                    self.world.overlays.set(picker);
                }
                Some("up") | Some("k") => {
                    picker.selected = picker.selected.saturating_sub(1);
                    self.world.overlays.set(picker);
                }
                Some("down") | Some("j") => {
                    picker.selected =
                        (picker.selected + 1).min(picker.entries.len().saturating_sub(1));
                    self.world.overlays.set(picker);
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    if let Some(next) = key.and_then(|key| {
                        Self::page_selected(
                            picker.selected,
                            picker.entries.len().saturating_sub(1),
                            key,
                        )
                    }) {
                        picker.selected = next;
                    }
                    self.world.overlays.set(picker);
                }
                _ => {
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }

        // The `/theme` picker previews live and restores on cancel (FR-UI-17).
        if let Some(mut picker) = self.world.overlays.take::<ThemePicker>() {
            match key {
                Some("escape") => {
                    // Gh #397 slice 2: the preview rollback lives in the #636
                    // close dispatcher, not a second backup field. Put the
                    // picker back so the dispatcher takes it and restores.
                    self.world.overlays.set(picker);
                    crate::overlays::dismiss(self, crate::overlays::OverlayKind::Theme);
                    // Gh #397 §4: the submenu's own `Escape` returns to the list,
                    // and the list keeps its place - `/settings` is still open
                    // underneath and its cursor is the row that opened this.
                    self.close_submenu(crate::chat_pickers::SubmenuExit::opener("ui.theme"));
                }
                Some("enter") => {
                    if let Some(name) = self.theme_names.get(picker.selected).cloned() {
                        // E2 + gh #397 §4.3: the commit applies the theme, shows it
                        // on the row **now**, and queues the write behind the frame
                        // - one path, so the theme row cannot lag the picker.
                        let notice = self.choose_setting("ui.theme", Some(name.as_str()));
                        self.say_setting_change("ui.theme", notice);
                        // Gh #397 §4.3: the row shows the commit already (the
                        // `choose_setting` above marked it), so nothing is
                        // re-read here; the flush updates the source column after
                        // the paint.
                    }
                    self.close_submenu(crate::chat_pickers::SubmenuExit::opener("ui.theme"));
                }
                Some("m") => {
                    if let Some(name) = self.theme_names.get(picker.selected).cloned()
                        && self.theme_is_pair(&name)
                    {
                        let current = picker.preview_side.unwrap_or_else(|| {
                            crate::theme::detect_scheme()
                                .unwrap_or(lca_tui::engine::colors::ColorScheme::Dark)
                        });
                        let next = match current {
                            lca_tui::engine::colors::ColorScheme::Light => {
                                lca_tui::engine::colors::ColorScheme::Dark
                            }
                            lca_tui::engine::colors::ColorScheme::Dark => {
                                lca_tui::engine::colors::ColorScheme::Light
                            }
                        };
                        picker.preview_side = Some(next);
                        self.preview_theme_at(picker.selected, Some(next));
                    }
                    self.world.overlays.set(picker);
                }
                Some("up") | Some("k") => {
                    picker.selected = picker.selected.saturating_sub(1);
                    picker.preview_side = None;
                    self.preview_theme_at(picker.selected, None);
                    self.world.overlays.set(picker);
                }
                Some("down") | Some("j") => {
                    picker.selected =
                        (picker.selected + 1).min(self.theme_names.len().saturating_sub(1));
                    picker.preview_side = None;
                    self.preview_theme_at(picker.selected, None);
                    self.world.overlays.set(picker);
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    if let Some(next) = key.and_then(|key| {
                        Self::page_selected(
                            picker.selected,
                            self.theme_names.len().saturating_sub(1),
                            key,
                        )
                    }) {
                        picker.selected = next;
                    }
                    picker.preview_side = None;
                    self.preview_theme_at(picker.selected, None);
                    self.world.overlays.set(picker);
                }
                _ => {
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }

        // The `/trust` picker owns the keyboard while open (ADR-0039).
        if let Some(mut picker) = self.world.overlays.take::<TrustPicker>() {
            match key {
                Some("escape") => {
                    // Gh #636 §2: the **startup** question cannot be closed
                    // without an answer - doing that would leave the launch
                    // gate holding a question nobody can see, and every key
                    // behind it dead. Escape is the non-trusting,
                    // non-persisting answer: the same choice the startup row
                    // offers, reached by the key a reader presses to back out.
                    if self.startup.is_awaiting() {
                        self.answer_trust(TrustChoice::Session(false));
                    }
                }
                Some("enter") => {
                    let choice = match picker.selected {
                        0 => TrustChoice::Persist(true),
                        1 => TrustChoice::Session(true),
                        2 => TrustChoice::Persist(false),
                        _ => TrustChoice::Session(false),
                    };
                    self.answer_trust(choice);
                }
                Some("up") | Some("k") => {
                    picker.selected = picker.selected.saturating_sub(1);
                    self.world.overlays.set(picker);
                }
                Some("down") | Some("j") => {
                    picker.selected = (picker.selected + 1).min(TRUST_OPTIONS.len() - 1);
                    self.world.overlays.set(picker);
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    if let Some(next) = key.and_then(|key| {
                        Self::page_selected(picker.selected, TRUST_OPTIONS.len() - 1, key)
                    }) {
                        picker.selected = next;
                    }
                    self.world.overlays.set(picker);
                }
                _ => {
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }

        // The `/thinking` picker owns the keyboard while open (R1).
        if let Some(mut picker) = self.world.overlays.take::<ThinkingPicker>() {
            match key {
                // Gh #396: pi's `app.thinking.save` - the highlighted level
                // becomes the default for new sessions, mirroring the `/model`
                // picker's `app.models.save`. The host writes it (the config file
                // is its file) and answers with what to show; the picker stays
                // open, pi's shape.
                Some("ctrl+s") => {
                    let level = if picker.selected == 0 {
                        None
                    } else {
                        picker.offered.get(picker.selected - 1).cloned()
                    };
                    let notice = match &self.world.options.hooks.save_default_thinking {
                        Some(save) => save(level.as_deref()),
                        None => "saving a default thinking level is not available in this host"
                            .to_string(),
                    };
                    self.say(crate::state::sanitize_block(&notice));
                    self.world.overlays.set(picker);
                }
                Some("escape") => {}
                Some("enter") => {
                    let level = if picker.selected == 0 {
                        None
                    } else {
                        picker.offered.get(picker.selected - 1).cloned()
                    };
                    let set_thinking = self.world.options.hooks.set_thinking.clone();
                    match set_thinking {
                        // gh #8 phase 4: the host clamps the pick to the
                        // current model's allowed set, stores what landed,
                        // and says so - a level this model refuses becomes
                        // its default, never a request that ignores it.
                        Some(set) => {
                            let notice = self.with_live_session(|_| set(level.as_deref()));
                            let notice = crate::state::sanitize_block(&notice);
                            self.say_command_output(notice);
                        }
                        // A host without the seam behaves as it always did.
                        None => {
                            *self
                                .world
                                .options
                                .thinking
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner()) = level.clone();
                            // E2 + gh #397 §4.3: the pick is persisted through the
                            // same queue `/settings` uses (`unset` removes the key),
                            // so the row shows this choice before the file does.
                            self.queue_setting("thinking", level.clone());
                            self.say_status(
                                "thinking",
                                match level {
                                    Some(level) => format!("thinking: {level}"),
                                    None => "thinking: provider default".to_string(),
                                },
                            );
                        }
                    }
                    // The `/settings` selector underneath answers with
                    // what just landed (gh #30).
                    self.refresh_settings_rows();
                }
                Some("up") | Some("k") => {
                    picker.selected = picker.selected.saturating_sub(1);
                    self.world.overlays.set(picker);
                }
                Some("down") | Some("j") => {
                    picker.selected = (picker.selected + 1).min(picker.offered.len());
                    self.world.overlays.set(picker);
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    if let Some(next) = key.and_then(|key| {
                        Self::page_selected(picker.selected, picker.offered.len(), key)
                    }) {
                        picker.selected = next;
                    }
                    self.world.overlays.set(picker);
                }
                _ => {
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }

        // The `/settings` selector owns the keyboard while open (gh #30):
        // up/down move, Enter/→/← act (a sub-picker row opens its picker -
        // the selector steps aside and comes back when it closes - a
        // free-text row edits inline (gh #174), and anything else cycles
        // the value through the one persist seam), q/Escape close.
        // While a row edits, keystrokes land in its buffer; navigation
        // waits for Enter (apply) or Escape (cancel).
        // Gh #397: a stepped wizard owns the keyboard while it walks, and it
        // paints above the `/settings` list it was opened from, so cancelling
        // puts the reader back on the opener row rather than at the top.
        //
        // Nothing is written here except on the finishing `enter`: every step is
        // a *proposal* until then, which is what makes `esc` at the last step
        // apply nothing (not "the steps you already confirmed").
        if let Some(mut wizard) = self.world.overlays.take::<SteppedWizard>() {
            match key {
                Some("escape") => {
                    // Cancel the whole wizard. Gh #397 §4: the close goes through
                    // the one navigation contract, which puts the cursor back on
                    // the row that opened it instead of dumping the reader at the
                    // top - and keeps `/settings` itself open (this overlay is
                    // the *submenu*; the list was never closed).
                    wizard.cancel();
                    let opener = wizard.opener_key.clone();
                    self.close_submenu(crate::chat_pickers::SubmenuExit::opener(&opener));
                    self.say("wizard cancelled - nothing changed".to_string());
                }
                Some("left") => {
                    wizard.step_back();
                    self.world.overlays.set(wizard);
                }
                Some("enter") if wizard.current + 1 >= wizard.steps.len() => {
                    // Last step: commit every pending choice through the shared
                    // `persist_setting` hook `/settings` uses (one writer).
                    let commits = wizard.commit();
                    let opener = wizard.opener_key.clone();
                    let mut changed = Vec::new();
                    for (wizard_key, value) in commits {
                        let Some(value) = value else { continue };
                        let notice = self.choose_setting(&wizard_key, Some(&value));
                        changed.push((wizard_key, notice));
                    }
                    // Gh #397 §4.3: the steps' values are already on the rows and
                    // their writes are queued, so nothing is re-read here (a read
                    // would undo the optimistic values before the frame).
                    //
                    // Gh #397 §4: a finished wizard is a *close*, so it lands on
                    // the opener row through the same contract the cancellation
                    // uses - one place decides where the cursor goes.
                    self.close_submenu(crate::chat_pickers::SubmenuExit::opener(&opener));
                    if changed.is_empty() {
                        self.say("wizard finished - nothing changed".to_string());
                    } else {
                        for (key, notice) in changed {
                            let notice = crate::state::sanitize_block(&notice);
                            self.say_setting_change(&key, notice);
                        }
                    }
                }
                Some("enter") | Some("right") => {
                    // Advance; the choice was already recorded by up/down.
                    wizard.step_forward();
                    self.world.overlays.set(wizard);
                }
                Some("up" | "k") | Some("down" | "j") => {
                    // Choose the neighbouring value on the current step.
                    let step = wizard.current_step().cloned();
                    if let Some(step) = step
                        && !step.values.is_empty()
                    {
                        let current = wizard
                            .pending_value(&step.key)
                            .unwrap_or(step.value.as_str())
                            .to_string();
                        let forward = key == Some("down") || key == Some("j");
                        let next = Self::next_cycle_value(&step.values, &current, forward);
                        wizard.choose(&next);
                    }
                    self.world.overlays.set(wizard);
                }
                _ => {
                    self.world.overlays.set(wizard);
                }
            }
            return Some(Action::Continue);
        }

        if let Some(mut picker) = self.world.overlays.take::<SettingsPicker>() {
            if picker.editing.is_some() {
                match key {
                    Some("escape") => {
                        picker.editing = None;
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                    Some("enter") => {
                        let buffer = picker.editing.take().unwrap_or_default();
                        let row = picker.selected_row().cloned();
                        if let Some(row) = row {
                            // An untouched buffer writes nothing: the file
                            // keeps its comments and mtime.
                            let notice = if buffer.trim() == row.value {
                                format!("{} = {} (unchanged)", row.key, row.value)
                            } else {
                                self.choose_setting_in(
                                    Some(&mut picker),
                                    &row.key,
                                    Some(buffer.trim()),
                                )
                            };
                            let notice = crate::state::sanitize_block(&notice);
                            self.say_setting_change(&row.key, notice);
                        }
                        // Gh #397 §4.3: no re-read here either - the value is
                        // already on the row and the write is queued, so a read
                        // now would undo it. The flush re-reads after the paint.
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                    Some("backspace") => {
                        if let Some(buffer) = picker.editing.as_mut() {
                            buffer.pop();
                        }
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                    _ => {
                        if let Some(text) = printable(data).or_else(|| paste_text(data))
                            && let Some(buffer) = picker.editing.as_mut()
                        {
                            buffer.push_str(&text);
                        }
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                }
                return Some(Action::Continue);
            }
            // Gh #272 parity pass: the list filters as you type (pi's
            // `ConfigSelector`). Every navigation step is bounded by the
            // *visible* count, and each selection change maps back to a
            // row index, so a filter that shrinks the list can never leave
            // the cursor on a row that is not on screen.
            let visible_len = picker.visible().len();
            match key {
                Some("escape") if !picker.query.is_empty() => {
                    // Pi's Esc clears the query before it closes the list.
                    picker.query.clear();
                    // Gh #637: clearing gives the reader back the row the query
                    // hid (the memory), and only then is the row set clamped.
                    picker.after_query_change();
                    picker.clamp_selection();
                    self.world.overlays.set(picker);
                }
                Some("escape") | Some("q") => {}
                // Gh #637: navigation moves through the **drawn** list, and the
                // picker owns the conversion back to a row. Writing `selected`
                // here would be a drawn position stored as a row position.
                Some("up") => {
                    picker.move_selection(-1);
                    self.world.overlays.set(picker);
                }
                Some("down") => {
                    picker.move_selection(1);
                    self.world.overlays.set(picker);
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    let from = picker.selected_position().unwrap_or_default().0;
                    if let Some(next) = key.and_then(|key| {
                        Self::page_selected(from, visible_len.saturating_sub(1), key)
                    }) {
                        picker.select_visible(crate::chat_pickers::VisibleIdx(next));
                    }
                    self.world.overlays.set(picker);
                }
                Some("backspace") if !picker.query.is_empty() => {
                    picker.query.pop();
                    picker.after_query_change();
                    picker.clamp_selection();
                    self.world.overlays.set(picker);
                }
                // Gh #386 gap 3: `Space` has two jobs in this list and pi's rule is
                // the **precedence** between them, not a special case for one of
                // them - see `SettingsPicker::space_activates`, which is the whole
                // rule. With an empty filter there is nothing to type into, so
                // `Space` activates the row; once a query exists a space belongs to
                // it. Without the search the rule is always "activate", which the
                // predicate answers on its own rather than this arm special-casing.
                //
                // It routes into the same helper the `enter` arm calls, because
                // activating a row *is* that arm: `Space` is a second key for it, not
                // a third behaviour, so the two keys cannot drift apart.
                Some("space") if picker.space_activates_row() => {
                    picker = self.activate_setting_row(picker, true);
                    self.world.overlays.set(picker);
                    self.sync_composed_focus();
                }
                // Gh #397: `Tab` cycles the **project override**, the
                // three-state control (`inherit → on → off → inherit`) that a
                // session cycle cannot express. A separate key on purpose: the
                // environment cycle writes the user file and is what `Enter`
                // has always done, while `Tab` states something about *this
                // project* - a different file with different consequences.
                Some("tab") => {
                    if picker.selected_position().is_none() {
                        self.world.overlays.set(picker);
                        return Some(Action::Continue);
                    }
                    let row = picker.selected_row().cloned();
                    if row.as_ref().is_some_and(|row| row.project.is_none()) {
                        self.world.overlays.set(picker);
                        return Some(Action::Continue);
                    }
                    let notice = self.cycle_project_override(&mut picker, true);
                    self.say(crate::state::sanitize_block(&notice));
                    self.world.overlays.set(picker);
                }
                Some("enter") | Some("right") | Some("left") => {
                    let forward = key != Some("left");
                    picker = self.activate_setting_row(picker, forward);
                    self.world.overlays.set(picker);
                    self.sync_composed_focus();
                }
                _ => {
                    // A printable keystroke is a search term, not a dead
                    // key (gh #272 parity pass). Rows still need Enter to
                    // change, so typing to filter can never edit a value.
                    if let Some(text) = printable(data).or_else(|| paste_text(data)) {
                        picker.query.push_str(&text);
                        // Gh #637: typing is a search, so the cursor follows it
                        // to the first match when the query hides the row it was
                        // on - and the row it left is remembered for the clear.
                        picker.after_query_change();
                    }
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }

        if let Some(action) = self.handle_resume_picker_key(data, key) {
            return Some(action);
        }

        if let Some(action) = self.handle_model_picker_key(data, key) {
            return Some(action);
        }

        if let Some(action) = self.handle_install_consent_key(data, key) {
            return Some(action);
        }

        if let Some(action) = self.handle_extension_hub_key(data, key) {
            return Some(action);
        }

        if let Some(action) = self.handle_config_manager_key(data, key) {
            return Some(action);
        }

        if let Some(action) = self.handle_extension_manager_key(data, key) {
            return Some(action);
        }

        if let Some(action) = self.handle_mcp_manager_key(data, key) {
            return Some(action);
        }

        if let Some(action) = self.handle_fork_picker_key(data, key) {
            return Some(action);
        }

        if let Some(action) = self.handle_scoped_models_key(data, key) {
            return Some(action);
        }
        None
    }

    /// The `/scoped-models` checklist keys (gh #204): up/down move,
    /// space toggles the row, `a` flips the whole list, enter saves
    /// (an empty save refuses - an empty scope means no restriction),
    /// escape discards.
    pub(super) fn handle_scoped_models_key(
        &mut self,
        _data: &str,
        key: Option<&str>,
    ) -> Option<Action> {
        if let Some(mut picker) = self.world.overlays.take::<ScopedModelsPicker>() {
            match key {
                Some("escape") => {}
                Some("up") => {
                    picker.selected = picker.selected.saturating_sub(1);
                    self.world.overlays.set(picker);
                }
                Some("down") => {
                    if !picker.rows.is_empty() {
                        picker.selected = (picker.selected + 1).min(picker.rows.len() - 1);
                    }
                    self.world.overlays.set(picker);
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    if let Some(next) = key.and_then(|key| {
                        Self::page_selected(
                            picker.selected,
                            picker.rows.len().saturating_sub(1),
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
                Some("a") => {
                    picker.toggle_all();
                    self.world.overlays.set(picker);
                }
                Some("enter") => {
                    if picker.checked.is_empty() {
                        self.say("keep at least one model in rotation".to_string());
                        self.world.overlays.set(picker);
                    } else if let Some(save) = self.world.options.hooks.save_scoped_models.clone() {
                        // gh #233: the rotation scope shapes the offered set.
                        self.invalidate_models();
                        self.say(save(picker.checked.clone()));
                    } else {
                        self.say("scoped models are not available in this host".to_string());
                    }
                }
                _ => {
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }
        None
    }

    /// The `/fork` user-message picker's keys (gh #203): up/down move
    /// (wrapping, pi's shape), enter forks and switches in-process,
    /// escape closes.
    pub(super) fn handle_fork_picker_key(
        &mut self,
        _data: &str,
        key: Option<&str>,
    ) -> Option<Action> {
        if let Some(mut picker) = self.world.overlays.take::<ForkPicker>() {
            match key {
                Some("escape") => {}
                Some("enter") => {
                    let index = picker.selected;
                    self.fork_and_switch(index);
                }
                Some("up") => {
                    picker.selected = picker
                        .selected
                        .checked_sub(1)
                        .unwrap_or_else(|| picker.messages.len().saturating_sub(1));
                    self.world.overlays.set(picker);
                }
                Some("down") => {
                    if !picker.messages.is_empty() {
                        picker.selected = (picker.selected + 1) % picker.messages.len();
                    }
                    self.world.overlays.set(picker);
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    if let Some(next) = key.and_then(|key| {
                        Self::page_selected(
                            picker.selected,
                            picker.messages.len().saturating_sub(1),
                            key,
                        )
                    }) {
                        picker.selected = next;
                    }
                    self.world.overlays.set(picker);
                }
                _ => {
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }
        None
    }

    /// The `/resume` picker's keys (R2): a search box where up/down navigate and printable keys edit the query.
    pub(super) fn handle_resume_picker_key(
        &mut self,
        data: &str,
        key: Option<&str>,
    ) -> Option<Action> {
        // The `/resume` picker owns the keyboard while open (R2): a search
        // box where up/down navigate and printable keys edit the query.
        if let Some(mut picker) = self.world.overlays.take::<ResumePicker>() {
            // A rename owns the keyboard while it is open (gh #395 slice 4): the
            // row is a one-field form, so `Ctrl+D`/`Ctrl+Backspace` must not arm a
            // delete, the arrows must not move the cursor off the session being
            // edited, and `Tab` must not swap the list under the draft. That is
            // the delete confirm's key lock one level deeper, and for the same
            // reason: an act with a second meaning is how a session goes missing.
            if picker.rename.is_some() {
                match key {
                    Some("enter") => {
                        // Validation and the store call live in one Chat method,
                        // so the picker goes back before it runs.
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                        self.commit_resume_rename();
                    }
                    Some("escape") => {
                        picker.cancel_rename();
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                    Some("backspace") => {
                        picker.rename_backspace();
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                    // The word kill the search box has, applied to the draft: with
                    // the input open it cannot mean "delete this session".
                    Some("ctrl+backspace") => {
                        picker.rename_word_kill();
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                    _ => {
                        if let Some(text) = printable(data).or_else(|| paste_text(data)) {
                            picker.rename_type(&text);
                        }
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                    }
                }
                return Some(Action::Continue);
            }
            // A delete confirm owns **every** key until it resolves (gh #75,
            // gh #395): `enter` deletes, `escape` keeps, and anything else is
            // swallowed rather than becoming a second action - a destructive
            // question that a stray `d`, `q` or `ctrl+d` could answer twice (or
            // re-ask) is how a session goes missing. The swallow holds while a
            // background refresh lands too: the pending id is not a row index, so
            // nothing a rebuild does can retarget or discharge it.
            if picker.confirming.is_some() {
                match key {
                    Some("enter") => {
                        let id = picker.confirming.take();
                        self.world.overlays.set(picker);
                        self.commit_resume_delete(id);
                    }
                    Some("escape") => {
                        picker.confirming = None;
                        self.world.overlays.set(picker);
                    }
                    _ => {
                        self.world.overlays.set(picker);
                    }
                }
                return Some(Action::Continue);
            }
            match key {
                Some("escape") => {}
                Some("enter") => {
                    if let Some(entry) = picker.selected_entry() {
                        let id = entry.id.clone();
                        self.switch_or_announce(&id);
                    }
                }
                // Gh #395 slice 3: the first move **touches** the selection.
                // From here the session is the anchor, and a batch that lands
                // later may reorder the view but must not move the cursor off
                // it; before here the top row is the anchor.
                Some("up") => {
                    picker.touch();
                    picker.selected = picker.selected.saturating_sub(1);
                    self.world.overlays.set(picker);
                }
                Some("down") => {
                    picker.touch();
                    if !picker.matches.is_empty() {
                        picker.selected = (picker.selected + 1).min(picker.matches.len() - 1);
                    }
                    self.world.overlays.set(picker);
                }
                Some("pageup" | "pageUp" | "pagedown" | "pageDown" | "home" | "end") => {
                    picker.touch();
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
                // Gh #395 slice 4: `Tab` widens the list to every project. The
                // picker is put back before the switch because the switch reads
                // it out of the overlay stack again - one owner at a time.
                Some("tab") => {
                    self.world.overlays.set(picker);
                    self.toggle_resume_scope();
                }
                Some("backspace") => {
                    picker.query.pop();
                    picker.refilter();
                    self.world.overlays.set(picker);
                    // Gh #395 slice 5: the query changed, so the conversation the
                    // new one needs may not be indexed yet.
                    self.resume_index_missing();
                }
                // gh #75: Ctrl+D asks, then trashes (gh #395: the confirm's own
                // `enter`). The live session refuses - trash it and the
                // transcript loses its floor.
                Some("ctrl+d") => {
                    self.request_resume_delete(&mut picker);
                    self.world.overlays.set(picker);
                }
                // Gh #395 slice 4: `Ctrl+R` renames the highlighted row in place.
                // Refused while a delete confirm is up (that lock is above, so the
                // key never reaches here) and on a list with no rows.
                Some("ctrl+r") => {
                    if !picker.begin_rename() {
                        self.world.overlays.set(picker);
                        self.sync_composed_focus();
                        return Some(Action::Continue);
                    }
                    self.world.overlays.set(picker);
                    self.sync_composed_focus();
                }
                // Gh #395: `Ctrl+Backspace` deletes only while the search box is
                // empty. With a query it is a **word kill in the field**, the same
                // edit the composer's `ctrl+w` makes - a delete key that also
                // deletes a session from a filtered list is a trap.
                Some("ctrl+backspace") if picker.query.is_empty() => {
                    self.request_resume_delete(&mut picker);
                    self.world.overlays.set(picker);
                }
                Some("ctrl+backspace") => {
                    picker.word_kill();
                    picker.refilter();
                    self.world.overlays.set(picker);
                    self.resume_index_missing();
                }
                _ => {
                    let typed = printable(data).or_else(|| paste_text(data));
                    let edited = typed.is_some();
                    if let Some(text) = typed {
                        picker.query.push_str(&text);
                        picker.refilter();
                    }
                    self.world.overlays.set(picker);
                    if edited {
                        self.resume_index_missing();
                    }
                }
            }
            return Some(Action::Continue);
        }
        None
    }

    /// The `/model` picker's keys (R9): a search box where up/down navigate and printable keys edit the query.
    pub(super) fn handle_model_picker_key(
        &mut self,
        data: &str,
        key: Option<&str>,
    ) -> Option<Action> {
        // The `/model` picker owns the keyboard while open (R9): a search box
        // where up/down navigate and printable keys edit the query.
        if let Some(mut picker) = self.world.overlays.take::<ModelPicker>() {
            match key {
                // pi's `app.models.save`: the highlighted row becomes the
                // default every new session resolves (gh #8). The host
                // writes it - the config file is its file - and answers
                // with what to show; the picker stays open, pi's shape.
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
                Some("escape") => {}
                Some("enter") => {
                    if let Some(id) = picker.selected_model().map(str::to_string) {
                        // The row's id, raw: the label decoration never
                        // reaches this path (G2).
                        // Gh #123: the invoker answers with a plan now, so the
                        // picker runs it through the same executor every command
                        // goes through instead of reading one effect out of it.
                        // Gh #672: the model record belongs to the visible tab.
                        let effects = self.with_live_session(|chat| {
                            (chat.world.options.invoke_command)("model", &id)
                        });
                        // A silent plan still needs a receipt here: confirming a
                        // picker row must name what it chose (gh #386 gap 2's row),
                        // and a command that says nothing is normal everywhere else.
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
                    }
                    self.world.overlays.set(picker);
                }
            }
            return Some(Action::Continue);
        }
        None
    }
}
