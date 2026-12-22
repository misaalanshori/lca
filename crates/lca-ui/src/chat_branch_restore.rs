//! The `/tree` branch-back code-restore choice (gh #394 AC4).
//!
//! Selecting an older row in `/tree` rewinds the conversation without touching
//! the working tree. This module owns the one dialog that asks whether to
//! restore the code state before that turn or keep the files as they are, and
//! the dispatch that sends `to-turn <N>` to the revert extension through the
//! normal extension-command path (never reading its private store).

use super::chat::Chat;
use crate::chat_tree::TreePicker;
use crate::render::{DialogShell, overlay_box_shell};
use crate::state::{Action, BranchChoice};

/// The choice option that restores the workspace from the revert extension.
pub(crate) const RESTORE_OPTION: &str = "Restore code to that turn's checkpoint";
/// The choice option that leaves the working files alone.
pub(crate) const KEEP_OPTION: &str = "Keep the files as they are";
/// The refusal when no revert extension is installed/registered.
pub(crate) const MISSING_EXTENSION: &str =
    "no checkpoint extension installed — install revert to restore code";

impl Chat {
    /// The turn number to restore before when selecting `id` in `picker` is a
    /// branch back from the live leaf; `None` keeps the ordinary direct branch
    /// (the live leaf itself, a latest/orphan row, or a host without one).
    pub(crate) fn tree_branch_back_turn(&self, picker: &TreePicker, id: &str) -> Option<u32> {
        if self.turn_running || self.world.options.hooks.branch_here.is_none() {
            return None;
        }
        let leaf = picker.live_leaf_id()?;
        if leaf == id {
            return None;
        }
        let target = self.turn_for_record(picker, id)?;
        let leaf_turn = self.turn_for_record(picker, &leaf)?;
        let row = picker.rows.iter().find(|row| row.id == id)?;
        let older = target < leaf_turn
            || (target == leaf_turn && (picker.is_ancestor(id, &leaf) || row.live))
            || (row.live && !row.live_leaf && target <= leaf_turn);
        older.then_some(target)
    }

    fn turn_for_record(&self, picker: &TreePicker, id: &str) -> Option<u32> {
        self.world
            .options
            .hooks
            .record_turn
            .as_ref()
            .and_then(|read| read(id))
            .or_else(|| picker.turn_of(id))
    }

    /// Handle one key of the branch-back choice while it is on top.
    pub(crate) fn handle_branch_choice(&mut self, key: Option<&str>) -> Option<Action> {
        let mut choice = self.world.overlays.take::<BranchChoice>()?;
        match key {
            Some("escape") => {
                self.say("branch cancelled; nothing changed".to_string());
            }
            Some("up") | Some("k") => {
                choice.selected = choice.selected.saturating_sub(1);
                self.world.overlays.set(choice);
            }
            Some("down") | Some("j") => {
                choice.selected = (choice.selected + 1).min(1);
                self.world.overlays.set(choice);
            }
            Some("enter") | Some("space") => {
                self.choose_branch_restore(choice);
            }
            _ => {
                self.world.overlays.set(choice);
            }
        }
        Some(Action::Continue)
    }

    /// Whether the revert extension is registered for this host. The host's
    /// slash-command list and dialog-capable command list both carry it only
    /// while the extension is enabled; absent means the refusal below.
    fn revert_extension_available(&self) -> bool {
        self.world
            .options
            .slash_commands
            .iter()
            .any(|name| name == "/revert" || name == "/revert.revert" || name == "/diff")
            || self
                .world
                .options
                .dialog_commands
                .iter()
                .any(|name| name == "revert" || name == "revert.revert")
    }

    fn choose_branch_restore(&mut self, choice: BranchChoice) {
        if choice.selected == 0 {
            if !self.revert_extension_available() {
                self.say(MISSING_EXTENSION.to_string());
                return;
            }
            if self.branch_and_replay(&choice.record_id) {
                let argument = format!("to-turn {}", choice.turn);
                let _ = self.dispatch_extension_command("revert", &argument);
            }
        } else if self.branch_and_replay(&choice.record_id) {
            self.say("kept the files as they are".to_string());
        }
    }

    /// Paint the choice dialog with the shared shell: two options with the
    /// cursor on the restore row by default.
    pub(super) fn compose_branch_choice(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
        choice: &BranchChoice,
    ) {
        let caption = format!("turn {}", choice.turn);
        let body: Vec<String> = [RESTORE_OPTION, KEEP_OPTION]
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let marker = if index == choice.selected { '>' } else { ' ' };
                format!(" {marker} {option}")
            })
            .collect();
        overlay_box_shell(
            viewport,
            width,
            height,
            DialogShell {
                title: "restore code?",
                caption: Some(&caption),
                legend: Some("↑↓ move · enter choose · esc cancel"),
                ..DialogShell::default()
            },
            &body,
            &self.theme,
            Some(choice.selected),
        );
    }
}
