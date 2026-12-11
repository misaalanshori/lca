//! Per-tick polls: background steps report back here so slow work
//! never blocks the loop. Split from `run.rs` for the workspace file
//! ceiling (gate 11). Behaviour unchanged.

use super::chat::Chat;
use crate::ModelPicker;
use crate::state::PermissionModal;

pub(crate) fn poll_login(chat: &mut Chat) -> bool {
    let Some(poll) = chat.world.options.hooks.poll_login.clone() else {
        return false;
    };
    match poll() {
        Some(next) => {
            chat.apply_login_next(next);
            true
        }
        None => false,
    }
}

/// Open the `/model` picker when the host has rows ready for it - the
/// consent flow's second step (gh #31 review): the ask ran off-thread, so
/// the modal could render, and the list it produced arrives here. One-shot:
/// the host clears its cell as it hands the rows over.
pub(crate) fn poll_pending_models(chat: &mut Chat) -> bool {
    let Some(pending) = chat.world.options.pending_models.clone() else {
        return false;
    };
    let rows = pending();
    if rows.is_empty() {
        return false;
    }
    // gh #232: consent rows replace a loading picker (the background
    // discovery it waited on is over); any other open picker keeps
    // the floor.
    let loading = chat
        .world
        .overlays
        .get::<ModelPicker>()
        .is_some_and(|open| open.loading);
    if chat.world.overlays.has::<ModelPicker>() && !loading {
        return false;
    }
    // gh #233: consent grants landed with these rows; the snapshot
    // predates them.
    chat.invalidate_models();
    chat.world.overlays.set(ModelPicker::new(rows));
    true
}

/// anything changed). Repaints while it runs so it ticks visibly. It needs
/// no turn state, so it is not a `TurnState` method.
pub(crate) fn tick_permission(chat: &mut Chat) -> bool {
    // Gh #634: withdraw a question whose asker has given up. Checked **before**
    // the countdown, because the countdown answers `once` - and an approval is
    // the one thing a dead call must never receive. This clock is the *asker's*
    // and stays wall-clock on purpose: the caller refuses on its own schedule
    // whether or not the question was ever visible.
    let withdrawn = chat
        .world
        .overlays
        .get::<PermissionModal>()
        .is_some_and(|modal| {
            modal
                .ask_deadline
                .is_some_and(|d| std::time::Instant::now() >= d)
        });
    if withdrawn {
        chat.world.overlays.clear::<PermissionModal>();
        return true;
    }

    // Gh #636 §3: the countdown runs **only while the question is the visible
    // top surface**. It used to decrement on every tick regardless, so a
    // permission prompt hidden behind a picker, a dialog or the masked secret
    // field - or one left sitting while `$EDITOR` or a suspend owned the
    // terminal - approved itself after thirty seconds and the log recorded a
    // human decision nobody made.
    let top = chat.top_overlay();
    let now = std::time::Instant::now();
    let Some(modal) = chat.world.overlays.get_mut::<PermissionModal>() else {
        return false;
    };
    if !modal.counts_down(top) {
        // Hidden, or no countdown: no time is spent, and the next visible tick
        // starts a fresh interval rather than billing the gap.
        modal.countdown_seen = None;
        return false;
    }
    // The time since the last counted tick, and nothing more. A **handoff** (the
    // `$EDITOR`, an interactive `!cmd`, a suspend) clears `countdown_seen` before
    // the child takes the terminal (`Chat::pause_permission_countdown`), so the
    // first tick after it returns charges nothing and the countdown resumes where
    // it stopped.
    //
    // A per-tick *cap* instead was the first attempt, and it was wrong: it charged
    // one loop step per iteration, so a slow loop charged less than the wall clock
    // - measured on macOS CI 2026-12-06, the 30 s countdown showed `9s` left after
    // 75 s of real time and the gh #592 row failed. A slow loop is not a pause.
    let step = modal
        .countdown_seen
        .map_or(std::time::Duration::ZERO, |seen| {
            now.saturating_duration_since(seen)
        });
    modal.countdown_seen = Some(now);
    let remaining = modal.remaining_auto_approve.unwrap_or_default();
    if step < remaining {
        modal.remaining_auto_approve = Some(remaining - step);
        return true;
    }

    // Expired. The answer is `AutoOnce`, not `Once`: the worker's outcome and
    // the session record both name it, so the audit trail cannot report an
    // approval nobody gave (gh #636 §3).
    // Gh #407 §4.6: the countdown is one of the three completion triggers, so it
    // goes through the same `finish` the user's key and the teardown do. It asks
    // for `AutoApproved`, which only a permission prompt can answer with - and a
    // surface that an `Escape` already completed is a no-op, so the notice below
    // cannot claim an approval nobody waited for.
    if !crate::overlays::finish(
        chat,
        crate::overlays::OverlayKind::Permission,
        crate::overlays::Finish::AutoApproved,
    ) {
        return false;
    }
    chat.say(AUTO_APPROVED_NOTICE);
    true
}

impl Chat {
    /// Stop the countdown's clock for a terminal handoff (gh #636 §3).
    ///
    /// The loop is blocked while a child owns the terminal, so no tick runs -
    /// but the clock is *elapsed-based* (a slow loop must count in wall time), and
    /// the first tick after a five-minute `$EDITOR` would otherwise charge five
    /// minutes at once. Clearing the mark is the whole pause: the next tick starts
    /// from zero, so the countdown resumes where it stopped and no separate
    /// "handed off" flag has to be kept true and false in the right order.
    ///
    /// Called by the three handoff sites in `run` - the external editor, an
    /// interactive command, and a suspend - before the child takes the terminal.
    pub(crate) fn pause_permission_countdown(&mut self) {
        if let Some(modal) = self.world.overlays.get_mut::<PermissionModal>() {
            modal.countdown_seen = None;
        }
    }
}

/// What the transcript says when the countdown answers for the user.
///
/// It states the fact in the reader's terms and names the consequence nobody
/// would guess: this was not a decision of theirs, and the log says so. A line
/// that only said "approved" would be indistinguishable from a real answer,
/// which is the failure the countdown exists to avoid (gh #636 §3).
pub const AUTO_APPROVED_NOTICE: &str = "no answer in 30s - this action was auto-approved \
     once; nothing was clicked, and the session log records it as an automatic approval, not \
     a decision you made";
