//! The dock's footer composition (gh #635 slice 2): the one place the live
//! tab's figures - session usage, context use, the model label, the status
//! cues, the queued count - are folded into the footer widget and rendered.
//!
//! Split from `chat_render.rs` at gate 11's ceiling, by subject: the renderer
//! paints the frame, this decides what the footer *says*. It is the only
//! place that mirrors a tab's state onto the (shared) `Footer`, which is why
//! the gh #462 swap no longer moves those figures: the tab owns them, and the
//! footer is refreshed from the visible tab's state here.

use super::chat::Chat;
use crate::widget_lines;

impl Chat {
    /// The footer lines, refreshed from the live model label and usage.
    pub(crate) fn footer_lines(&self, width: u16) -> Vec<String> {
        let mut footer = self.footer.clone();
        footer.usage = self.usage.clone();
        // FR-UI-20's used side is the live tab's (gh #635 slice 2: the figure
        // moved onto the tab's state, so the footer mirrors it here the way it
        // mirrors `usage`).
        footer.context_used = self.context_used;
        // FR-UI-20: the window follows the live model choice (a cell), and
        // the used side is the last call's prompt size.
        footer.context_window = *self
            .world
            .options
            .context_window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = self.model_label();
        footer.model = if model.trim().is_empty() {
            "no model".to_string()
        } else {
            model
        };
        footer.thinking = self.thinking_level();
        if let Some(cue) = &self.turn_status {
            footer.statuses.push(cue.text.clone());
        }
        // Gh #409 §4.1: plan mode's badge, from the one snapshot projection.
        // Planning is a warning (stop and think); execution progress is accent
        // (the plan is being carried out). The words carry the mode, so a plain
        // theme still reads it (NFR-28).
        let plan = self.world.options.hooks.plan_mode.snapshot();
        if let Some(badge) = plan.badge() {
            let role = if plan.progress().is_some() {
                crate::theme::Role::Accent
            } else {
                crate::theme::Role::Warning
            };
            footer.statuses.push(self.theme.role(role)(&badge));
        }
        if let Some(notice) = self
            .world
            .options
            .update_notice
            .as_ref()
            .and_then(|cell| cell.get())
        {
            footer.statuses.push(notice.clone());
        }
        if !self.pending.is_empty() {
            footer
                .statuses
                .push(format!("{} queued", self.pending.len()));
        }
        if let Some(render) = &self.world.options.render_regions {
            for (_name, tree) in render("status-line") {
                for line in widget_lines(
                    &tree.nodes,
                    &crate::ext_widgets::widget_ctx(
                        &self.theme,
                        "status-line",
                        width as usize,
                        &self.world.ext_scroll,
                    ),
                )
                .into_iter()
                .take(1)
                {
                    footer.statuses.push(line);
                }
            }
        }
        footer.render(width, &self.theme)
    }
}
