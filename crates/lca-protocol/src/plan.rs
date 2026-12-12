//! Plan mode's shared vocabulary (gh #409 §4.1): the turn-level read-only
//! mode, its one badge projection, and the record that survives a resume.
//!
//! # Why the state is shared, not per surface
//!
//! The mode has three readers that must never disagree: the turn's system
//! prompt (does the model know), the tool gate (may it run), and the badge
//! (may the user see). They read one [`PlanMode`] cell, and the badge's two
//! forms come from one [`PlanSnapshot::badge`] projection rather than two
//! hand-kept strings. A snapshot is copied into the turn's config at start,
//! so a turn that is already running keeps the mode it began with.
//!
//! # Why persistence is a record
//!
//! `docs/session-log-format.md` makes the log the authority and forbids
//! rewriting it. A mode that is part of a session therefore lands as a
//! `custom` record (`custom_type = "plan-mode"`, `data.enabled`), never in a
//! side file: a resumed session reads the latest such entry back. Compaction
//! can suppress that entry from the **display** view, which is why the
//! resume path scans the audit view; a fork that predates the entry correctly
//! starts without it.

use serde_json::Value;

use crate::record::Record;

/// The `custom_type` a plan-mode record carries.
pub const PLAN_MODE_RECORD: &str = "plan-mode";

/// What the model is told when the mode is on.
///
/// Appended to the session's own system prompt for the turn, so the stable
/// prefix already changes when the mode does (a mode switch is not a cache
/// hint; it changes what the model may do). It says what the mode means and
/// how the user leaves it, because a model told "do not mutate" with no exit
/// will ask how to proceed.
pub const PLAN_MODE_INSTRUCTION: &str = "\
Plan mode is ON. Explore and read only: do not write, edit, or run commands \
that change the workspace or the system. Investigate the problem and answer \
with a concrete plan; the user leaves plan mode with /plan (or Ctrl+Alt+P) \
before anything is executed.";

/// The system prompt a turn runs with: the session's own, plus the plan-mode
/// instruction when the mode is on.
#[must_use]
pub fn prompt_for(base: &str, enabled: bool) -> String {
    if enabled {
        format!("{base}\n\n{PLAN_MODE_INSTRUCTION}")
    } else {
        base.to_string()
    }
}

/// The mode's live state. One per session, shared by the interface, the turn
/// runner, and the badge.
///
/// It is deliberately small and lock-light: the enabled bit is an atomic
/// (read on every badge frame), and progress is a mutex because it is a pair
/// written only when a plan is parsed (the next slice).
#[derive(Debug, Default)]
pub struct PlanMode {
    enabled: std::sync::atomic::AtomicBool,
    progress: std::sync::Mutex<Option<(u32, u32)>>,
}

impl PlanMode {
    /// Whether the mode is on.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Turn the mode on or off. Leaving the mode drops any progress: a
    /// stale `n/m` on the next entry would be a lie.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled
            .store(enabled, std::sync::atomic::Ordering::SeqCst);
        if !enabled {
            self.set_progress(None);
        }
    }

    /// Record the plan's progress (`done`, `total`), or clear it. The caller
    /// is the step extractor this slice does not build yet; the badge's second
    /// form is already derived here so both forms share one projection.
    pub fn set_progress(&self, progress: Option<(u32, u32)>) {
        *self
            .progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = progress;
    }

    /// The state a reader should render or hand to a turn.
    #[must_use]
    pub fn snapshot(&self) -> PlanSnapshot {
        PlanSnapshot {
            enabled: self.enabled(),
            progress: *self
                .progress
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        }
    }
}

/// A consistent copy of the mode's state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlanSnapshot {
    /// Whether the mode is on.
    pub enabled: bool,
    /// `(done, total)` once a plan has been parsed; `None` while planning.
    pub progress: Option<(u32, u32)>,
}

impl PlanSnapshot {
    /// The one badge projection: `None` when the mode is off, `⏸ plan` while
    /// planning, `[plan: n/m]` once there is progress.
    ///
    /// Both forms come from this function, so the badge and any other reader
    /// cannot disagree about which mode is showing. The words carry the
    /// meaning; the glyph is extra, not the signal (NFR-28).
    #[must_use]
    pub fn badge(&self) -> Option<String> {
        if !self.enabled {
            return None;
        }
        Some(match self.progress {
            Some((done, total)) => format!("[plan: {done}/{total}]"),
            None => "⏸ plan".to_string(),
        })
    }
}

/// The mode a set of records says the session was in: the latest plan-mode
/// entry wins, and no entry means off.
///
/// Callers pass the view they already have. The **display** view is correct
/// for a fork or a branch jump (the mode at that point in the branch); a
/// resume over a compacted session must use the audit view, where an entry
/// the summary replaced is still visible, or the mode would silently reset.
#[must_use]
pub fn restored_enabled(records: &[Record]) -> bool {
    records
        .iter()
        .rev()
        .find_map(|record| match record {
            Record::Custom {
                custom_type, data, ..
            } if custom_type == PLAN_MODE_RECORD => data.get("enabled").and_then(Value::as_bool),
            _ => None,
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #409 §4.1 - one projection derives both badge forms, and
    // the words (not only the glyph) name the mode. NFR-28's plain-theme rule
    // is why `plan` is in both.
    #[test]
    fn one_projection_derives_both_badge_forms() {
        let planning = PlanSnapshot {
            enabled: true,
            progress: None,
        };
        assert_eq!(planning.badge().as_deref(), Some("⏸ plan"));
        let executing = PlanSnapshot {
            enabled: true,
            progress: Some((2, 5)),
        };
        assert_eq!(executing.badge().as_deref(), Some("[plan: 2/5]"));
        assert!(!planning.badge().unwrap().contains('/'));
        assert!(!executing.badge().unwrap().contains('⏸'));
        let off = PlanSnapshot::default();
        assert_eq!(off.badge(), None, "off contributes no segment");
    }

    // Verifies: gh #409 §4.1 - the mode is a record, and the latest entry
    // wins. A session with no entry is off; an on record then an off record
    // is off; the reverse is on. This is what a resume and a fork read.
    #[test]
    fn the_latest_plan_mode_record_decides() {
        let custom = |enabled: bool| Record::Custom {
            v: crate::FORMAT_VERSION,
            ts: 1,
            id: format!("id-{enabled}"),
            parent: None,
            custom_type: PLAN_MODE_RECORD.to_string(),
            data: serde_json::json!({ "enabled": enabled }),
        };
        assert!(!restored_enabled(&[]), "no record, off");
        assert!(restored_enabled(&[custom(true)]));
        assert!(!restored_enabled(&[custom(true), custom(false)]));
        assert!(restored_enabled(&[custom(false), custom(true)]));
        // A different extension's custom entry is not ours.
        let other = Record::Custom {
            v: crate::FORMAT_VERSION,
            ts: 1,
            id: "other".to_string(),
            parent: None,
            custom_type: "other".to_string(),
            data: serde_json::json!({ "enabled": true }),
        };
        assert!(!restored_enabled(&[other]));
    }

    // Verifies: gh #409 §4.1 - the turn's instruction says the mode is ON,
    // what it means, and how the user leaves it; off leaves the base prompt
    // byte-identical so a session that never uses plan mode pays nothing.
    #[test]
    fn the_instruction_names_the_mode_and_the_way_out() {
        let base = "You are LCA.";
        assert_eq!(prompt_for(base, false), base);
        let on = prompt_for(base, true);
        assert!(on.starts_with(base));
        for needle in ["Plan mode is ON", "read only", "/plan", "Ctrl+Alt+P"] {
            assert!(on.contains(needle), "the instruction says {needle:?}");
        }
    }

    // Verifies: leaving the mode clears progress, so a stale `n/m` cannot
    // survive into a later entry.
    #[test]
    fn leaving_the_mode_clears_progress() {
        let mode = PlanMode::default();
        mode.set_enabled(true);
        mode.set_progress(Some((1, 3)));
        assert_eq!(mode.snapshot().badge().as_deref(), Some("[plan: 1/3]"));
        mode.set_enabled(false);
        assert_eq!(mode.snapshot(), PlanSnapshot::default());
        mode.set_enabled(true);
        assert_eq!(mode.snapshot().badge().as_deref(), Some("⏸ plan"));
    }
}
