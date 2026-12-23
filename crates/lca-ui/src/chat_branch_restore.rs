//! The `/tree` branch-back code-restore choice (gh #394 AC4).
//!
//! Selecting an older row in `/tree` rewinds the conversation without touching
//! the working tree. This module owns the one dialog that asks whether to
//! restore the code state before that turn or keep the files as they are, and
//! the dispatch that sends the selected row's record id (`to-turn-record <id>`)
//! to the revert extension through the normal extension-command path (never
//! reading its private store). The dialog asks the extension's
//! `checkpoint-status` query first so an evicted/retained target is named
//! unavailable before anything branches (gh #667, gh #676).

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

    /// Ask the revert extension whether the selected row's restore point is
    /// available (gh #676). The query is read-only; an unavailable answer is
    /// shown on the dialog and selecting it refuses without branching. A host
    /// with no extension or no status answer leaves the ordinary dialog.
    fn checkpoint_restore_status(&self, record_id: &str) -> Option<String> {
        let argument = format!("checkpoint-status to-turn-record {record_id}");
        let effects =
            lca_tools::without_dialogs(|| (self.world.options.invoke_command)("revert", &argument));
        effects.into_iter().find_map(|effect| match effect {
            lca_protocol::CommandEffect::ShowWidget(text) => {
                let trimmed = text.trim();
                trimmed
                    .starts_with("checkpoint unavailable")
                    .then(|| trimmed.to_string())
            }
            _ => None,
        })
    }

    /// Build the branch-back choice for `record_id`, computing restore
    /// availability through the revert extension first (gh #676). When restore
    /// is unavailable, Keep files is the default highlight so Enter cannot
    /// accidentally branch into a refused restore.
    pub(crate) fn branch_choice_for(&self, record_id: &str, turn: u32) -> BranchChoice {
        let restore_unavailable = if self.revert_extension_available() {
            self.checkpoint_restore_status(record_id)
        } else {
            None
        };
        BranchChoice {
            record_id: record_id.to_string(),
            turn,
            restore_unavailable: restore_unavailable.clone(),
            selected: if restore_unavailable.is_some() { 1 } else { 0 },
        }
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
            if let Some(reason) = &choice.restore_unavailable {
                self.say(reason.clone());
                return;
            }
            if self.branch_and_replay(&choice.record_id) {
                let argument = format!("to-turn-record {}", choice.record_id);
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
        let restore_label = match &choice.restore_unavailable {
            Some(reason) => format!("{RESTORE_OPTION} — {reason}"),
            None => RESTORE_OPTION.to_string(),
        };
        let options = [restore_label, KEEP_OPTION.to_string()];
        let body: Vec<String> = options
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
