//! The `/settings` **write queue** (gh #397 §4.3): the screen shows the choice on
//! the next frame, and the file catches up behind it.
//!
//! # Why a queue rather than a write
//!
//! The obvious implementation - apply the value, write the file, re-read the rows,
//! paint - makes the *display* wait for the disk. Measured on a pane with the
//! config's temp path blocked, pressing `Enter` on a settings row showed the old
//! value and froze the interface: the row is re-read from the file, so nothing can
//! paint until the write returns. A settings screen that lags its own keypress
//! reads as a broken key, and a write that hangs freezes the whole loop.
//!
//! So the order is inverted: the choice updates the row **and** queues the write;
//! the frame that shows the choice is painted; then [`Chat::flush_pending_settings`]
//! runs, after the paint, and only there does the disk work happen. The reader
//! sees their `Enter` land on the frame it happened in.
//!
//! # A failure must not be silent
//!
//! The optimistic value is a promise the file has not kept yet, so the writer
//! answers `Result` (`SettingPersist`) and a failure **corrects the row and says
//! why** - a toast for the reader who is looking at the box, and a transcript
//! notice for the record, since a toast fades. Measured before this landed: with
//! the config directory read-only the notice said `ui.fullscreen_wheel_lines = 1`,
//! the row still said `auto`, and the only other word was a `tracing::warn` nobody
//! sees - the reader was told a change they did not get.
//!
//! What a failed write does *not* undo is the running session: `ui.theme`,
//! `thinking`, `permissions.mode` and `ui.fullscreen` have already taken effect,
//! and pretending otherwise would be a second lie. The failure line says which
//! one it was.

use crate::chat::Chat;
use crate::chat_pickers::SettingsPicker;

/// What one `/settings` change did, and what still has to be written (gh #397
/// §4.3): the effect has already happened, so this is the *description* a queue
/// entry carries rather than a decision.
pub(crate) struct SettingChange {
    /// The line the reader is told (`key = value`, or why it applies later).
    pub notice: String,
    /// Whether the running session already uses the value.
    pub live: bool,
    /// Which writer the flush calls.
    pub target: SettingTarget,
}

/// Which writer a queued change goes through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingTarget {
    /// `~/.lca/config.toml`, through `SettingPersist`.
    Config,
    /// `~/.lca/ui.json`, through `ScreenModePersist`: `ui.fullscreen`'s own file
    /// (FR-UI-21), which is why it is a target and not an exception.
    ScreenMode,
}

/// One change waiting to be written.
pub(crate) struct PendingSetting {
    /// The configuration key.
    pub key: String,
    /// What to write; `None` removes the key (the `default` stop).
    pub value: Option<String>,
    /// The row's `(value, source)` before the choice, so a failed write can put
    /// the row back even for a host that cannot re-read its own rows.
    pub was: Option<(String, String)>,
    /// Which writer the flush calls.
    pub target: SettingTarget,
    /// Whether the running session already uses the value, so a failure can say
    /// "this session only" instead of implying nothing happened at all.
    pub live: bool,
}

impl Chat {
    /// Choose a settings value: apply it to the session, show it **now**, and
    /// queue the write (gh #397 §4.3).
    ///
    /// Returns the notice for the transcript. The write's outcome arrives later,
    /// from [`Self::flush_pending_settings`], because the point of the queue is
    /// that the frame does not wait for it.
    pub(crate) fn choose_setting(&mut self, key: &str, value: Option<&str>) -> String {
        self.choose_setting_in(None, key, value)
    }

    /// [`Self::choose_setting`] for a caller that has the picker **taken out of
    /// the stack** - the cycle and the inline edit both do, so the row has to be
    /// marked through the value they hold rather than through the overlay.
    pub(crate) fn choose_setting_in(
        &mut self,
        picker: Option<&mut SettingsPicker>,
        key: &str,
        value: Option<&str>,
    ) -> String {
        let change = self.apply_setting_change(key, value);
        let shown = value.unwrap_or("default");
        let was = match picker {
            Some(picker) => picker.mark_chosen(key, shown),
            None => self.mark_setting_chosen(key, shown),
        };
        self.queue_setting_write(PendingSetting {
            key: key.to_string(),
            value: value.map(str::to_string),
            was,
            target: change.target,
            live: change.live,
        });
        change.notice
    }

    /// Queue a write for a call site that has already applied its own runtime
    /// effect (gh #397 §4.3): the theme picker and the thinking picker own their
    /// cells, so they queue instead of re-applying.
    ///
    /// No `was` is recorded: those call sites re-read their rows right after the
    /// change, so the row's truth comes from the host rather than from a snapshot
    /// taken here.
    pub(crate) fn queue_setting(&mut self, key: &str, value: Option<String>) {
        self.queue_setting_write(PendingSetting {
            key: key.to_string(),
            value,
            was: None,
            target: SettingTarget::Config,
            live: true,
        });
    }

    /// Show `shown` on the row for `key` without writing anything, returning the
    /// `(value, source)` it replaced (gh #397 §4.3).
    ///
    /// A second choice for the same key keeps the **first** remembered value: a
    /// failed write has to put back what the file holds, not the previous
    /// keystroke's optimistic value.
    fn mark_setting_chosen(&mut self, key: &str, shown: &str) -> Option<(String, String)> {
        if let Some(already) = self
            .pending_settings
            .iter()
            .find(|pending| pending.key == key)
        {
            return already.was.clone();
        }
        self.world
            .overlays
            .get_mut::<SettingsPicker>()
            .and_then(|picker| picker.mark_chosen(key, shown))
    }

    /// Queue (or replace) the write for one key.
    fn queue_setting_write(&mut self, pending: PendingSetting) {
        // Coalesce: a cycle pressed five times is one write of the value the
        // reader stopped on, which is also what keeps the file's mtime honest.
        if let Some(slot) = self
            .pending_settings
            .iter_mut()
            .find(|queued| queued.key == pending.key)
        {
            slot.value = pending.value;
            slot.target = pending.target;
            slot.live = pending.live;
            return;
        }
        self.pending_settings.push(pending);
    }

    /// Whether a write is waiting for the next flush (the row on screen is
    /// **ahead** of the file while this is true).
    pub fn has_pending_settings(&self) -> bool {
        !self.pending_settings.is_empty()
    }

    /// Write everything queued (gh #397 §4.3): called **after** a frame has been
    /// painted, so the displayed value never waits for the disk.
    ///
    /// Returns whether the frame moved (a source column is now correct, or a
    /// failure put a row back).
    pub fn flush_pending_settings(&mut self) -> bool {
        if self.pending_settings.is_empty() {
            // Gh #397 slice 3: `/config`'s rule queue shares this after-frame
            // flush point even when no settings write is waiting.
            return self.flush_pending_config();
        }
        let pending = std::mem::take(&mut self.pending_settings);
        let mut wrote = false;
        // `(line, key, what the row held before)` - the key is carried so the
        // restore can find its row after the re-read rebuilt them.
        let mut failures: Vec<FailedWrite> = Vec::new();
        for write in &pending {
            let outcome = match write.target {
                SettingTarget::Config => match &self.world.options.hooks.persist_setting {
                    Some(persist) => persist(&write.key, write.value.clone()),
                    // No writer is the headless-shaped host: the session value
                    // stands and there is nothing to lie about.
                    None => Err("this host cannot write a config file".to_string()),
                },
                SettingTarget::ScreenMode => match &self.world.options.hooks.persist_screen_mode {
                    Some(persist) => persist(write.value.as_deref() == Some("true")),
                    None => Err("this host cannot write its screen mode".to_string()),
                },
            };
            match outcome {
                Ok(()) => wrote = true,
                Err(reason) => failures.push(FailedWrite {
                    line: failure_line(write, &reason),
                    key: write.key.clone(),
                    was: write.was.clone(),
                }),
            }
        }
        // One re-read for the **writes that landed**: the queued set is drained, so
        // the rows can only move forward to what the files now say. A failure does
        // not re-read - the file did not move, so neither should the source column,
        // and the failed rows are put back below instead. (A host with no rows hook
        // would otherwise have its list replaced by nothing at all.)
        if wrote {
            self.refresh_settings_rows();
        }
        // After the re-read, so a landed write cannot leave a failed row showing the
        // value it did not save.
        for failed in &failures {
            if let Some((value, source)) = &failed.was
                && let Some(picker) = self.world.overlays.get_mut::<SettingsPicker>()
            {
                picker.restore_row(&failed.key, value, source);
            }
        }
        let surfaced = !failures.is_empty();
        for failed in failures {
            let line = failed.line;
            // A toast is what a reader looking at the settings box actually sees
            // (the transcript is behind it); the notice is what survives closing
            // it. One string, so the two cannot say different things.
            self.toast_error(line.clone());
            self.say(line);
        }
        // Gh #397 slice 3: `/config`'s rule writes share this flush point and
        // the same failure notice shape, so the frame never waits for them.
        let config_moved = self.flush_pending_config();
        wrote || surfaced || config_moved
    }
}

/// One write that did not land: what to say, which row to put back, and what it
/// held before the choice.
struct FailedWrite {
    /// The sentence the reader is told.
    line: String,
    /// The configuration key, so the row can be found after a re-read.
    key: String,
    /// The row's `(value, source)` before the choice, when one was recorded.
    was: Option<(String, String)>,
}

/// What a failed write says.
///
/// The two halves are the two things a reader needs: **what did not happen** (the
/// file is unchanged) and **what is true right now** (a live setting is in force
/// for this session; a startup-resolved one never took).
fn failure_line(write: &PendingSetting, reason: &str) -> String {
    let value = write.value.as_deref().unwrap_or("default");
    if write.live {
        format!(
            "could not save {} = {value} ({reason}) - it is in effect for this session, not in the file",
            write.key
        )
    } else {
        format!(
            "could not save {} = {value} ({reason}) - nothing changed",
            write.key
        )
    }
}

#[cfg(test)]
#[path = "chat_setting_write_tests.rs"]
mod tests;
