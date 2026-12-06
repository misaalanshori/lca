//! Per-tick polls: background steps report back here so slow work
//! never blocks the loop. Split from `run.rs` for the workspace file
//! ceiling (gate 11). Behaviour unchanged.

use super::chat::Chat;
use crate::ModelPicker;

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
    let loading = chat.model_picker.as_ref().is_some_and(|open| open.loading);
    if chat.model_picker.is_some() && !loading {
        return false;
    }
    // gh #233: consent grants landed with these rows; the snapshot
    // predates them.
    chat.invalidate_models();
    chat.model_picker = Some(ModelPicker::new(rows));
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
    let withdrawn = chat.world.permission.as_ref().is_some_and(|modal| {
        modal
            .ask_deadline
            .is_some_and(|d| std::time::Instant::now() >= d)
    });
    if withdrawn {
        chat.world.permission = None;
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
    let Some(modal) = chat.world.permission.as_mut() else {
        return false;
    };
    if !modal.counts_down(top) {
        // Hidden, or no countdown: no time is spent, and the next visible tick
        // starts a fresh interval rather than billing the gap.
        modal.countdown_seen = None;
        return false;
    }
    // One loop step at most, so a *blocked* loop (a handoff, a suspend, a
    // debugger) cannot spend the countdown while the question is invisible: the
    // tick charges what really elapsed on a live frame and no more, and the
    // countdown resumes where it stopped. Charging a flat step instead would
    // make every input-driven wake spend time that did not pass.
    let step = modal
        .countdown_seen
        .map_or(crate::run_wake::WAIT_TICK, |seen| {
            now.saturating_duration_since(seen)
                .min(crate::run_wake::WAIT_TICK)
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
    if let Some(modal) = chat.world.permission.take()
        && let Some(respond) = modal.respond
    {
        let _ = respond.send(lca_permissions::Decision::AutoOnce);
    }
    chat.say(AUTO_APPROVED_NOTICE);
    true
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
