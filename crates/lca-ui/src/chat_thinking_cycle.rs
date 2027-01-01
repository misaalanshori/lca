//! The `app.thinking.cycle` action (gh #396): stepping the current model's
//! supported thinking levels in place, with footer and border reading the
//! same cell.

use super::chat::Chat;
use crate::chat_pickers::thinking_offered_all;

impl Chat {
    /// Step to the next level the current model supports (gh #396). The set
    /// comes from the host's `thinking_offered` hook, the same source the
    /// `/thinking` picker uses; setting goes through `set_thinking`, so the
    /// cell, the footer, the editor border, the record and the config all move
    /// together.
    pub(crate) fn cycle_thinking_level(&mut self) {
        let offered = self
            .world
            .options
            .hooks
            .thinking_offered
            .as_ref()
            .map(|offer| offer())
            .unwrap_or_else(thinking_offered_all);
        if offered.is_empty() {
            self.say(format!(
                "Current model ({}) does not support thinking",
                self.model_label()
            ));
            return;
        }
        let current = self.thinking_level();
        let next = match current.as_deref() {
            None => offered[0].clone(),
            Some(level) => match offered.iter().position(|candidate| candidate == level) {
                Some(index) => offered[(index + 1) % offered.len()].clone(),
                None => offered[0].clone(),
            },
        };
        let notice = match self.world.options.hooks.set_thinking.clone() {
            Some(set) => {
                let notice = self.with_live_session(|_| set(Some(&next)));
                crate::state::sanitize_block(&notice)
            }
            None => {
                *self
                    .world
                    .options
                    .thinking
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(next.clone());
                self.queue_setting("thinking", Some(next.clone()));
                format!("thinking: {next}")
            }
        };
        self.say_command_output(notice);
        self.refresh_settings_rows();
    }
}
