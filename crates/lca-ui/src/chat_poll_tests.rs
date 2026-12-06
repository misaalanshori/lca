//! `tick_permission`'s two clocks, one row each: FR-UI-18's auto-approve
//! countdown, and gh #634's withdrawal of a question whose asker gave up.
//!
//! The tool that raises a timed consent ask (`webfetch` under its `timeout`)
//! refuses at its own deadline and stops reading the answer. Two things must
//! follow in the interface, and both are pinned here:
//!
//! * the modal goes away, because a question nobody can answer is not a state
//!   the user should be left in; and
//! * the FR-UI-18 countdown must **not** fire into it - `Decision::Once` is an
//!   approval, and approving a call that has already given up is the one outcome
//!   worse than the modal lingering.
//!
//! Uses the `chat_tests` fixtures like the other overlay journeys.

use super::chat;
use crate::chat_poll::tick_permission;

/// A chat with a permission modal open, its responder live, and the asker's
/// deadline at `deadline`.
fn chat_with_modal(
    deadline: Option<std::time::Instant>,
    countdown: Option<std::time::Instant>,
) -> (
    crate::Chat,
    std::sync::mpsc::Receiver<lca_permissions::Decision>,
) {
    let mut chat = chat();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    chat.world.permission = Some(crate::state::PermissionModal {
        action: "connect to example.com".to_string(),
        respond: Some(tx),
        deadline: countdown,
        ask_deadline: deadline,
    });
    (chat, rx)
}

// Verifies: gh #634 - past its asker's deadline the modal is dismissed **and
// nothing is sent**: the worker is gone, so an answer would be dropped anyway -
// but a countdown answer would read as a real approval in the ledger if the
// worker were still there.
#[test]
fn a_modal_whose_asker_gave_up_is_withdrawn_unanswered() {
    let asked = std::time::Instant::now() - std::time::Duration::from_millis(1);
    // The countdown is *also* due, and the withdrawal has to win: this is the
    // webfetch shape, where the fetch's 30 s deadline and FR-UI-18's 30 s
    // countdown land on the same instant.
    let (mut chat, rx) = chat_with_modal(Some(asked), Some(asked));

    assert!(
        tick_permission(&mut chat),
        "the tick reports a change, so the frame repaints"
    );
    assert!(chat.world.permission.is_none(), "the modal is withdrawn");
    assert!(
        rx.try_recv().is_err(),
        "and no decision was sent into a call that gave up"
    );
}

// Verifies: gh #634 - the control. An ordinary modal (no asker deadline) still
// counts down to `Once` (FR-UI-18), so the withdrawal cannot pass by making the
// countdown inert.
#[test]
fn an_ordinary_modal_still_counts_down_to_once() {
    let due = std::time::Instant::now() - std::time::Duration::from_millis(1);
    let (mut chat, rx) = chat_with_modal(None, Some(due));

    assert!(tick_permission(&mut chat));
    assert!(chat.world.permission.is_none(), "the countdown fired");
    assert_eq!(
        rx.try_recv().ok(),
        Some(lca_permissions::Decision::Once),
        "and it answered `Once`, which is FR-UI-18's automatic decision"
    );
}

// Verifies: gh #634 - a modal inside its window is left alone: neither the
// withdrawal nor the countdown may fire early.
#[test]
fn a_modal_before_its_deadline_stays_open() {
    let later = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let (mut chat, rx) = chat_with_modal(Some(later), Some(later));

    tick_permission(&mut chat);
    assert!(
        chat.world.permission.is_some(),
        "the question is still being asked"
    );
    assert!(rx.try_recv().is_err(), "and nothing was answered");
}
// Verifies: R19 - the auto-approve countdown (FR-UI-18) fires exactly at
// its deadline, with the same decision pressing Allow would send. Moved here
// from `run_tests.rs` when the modal gained its second clock (gh #634): both
// rows are `tick_permission`'s, and the barrel was at the ceiling.
#[test]
fn the_auto_approve_countdown_fires_at_the_deadline() {
    let mut chat = chat();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    chat.world.permission = Some(crate::state::PermissionModal {
        action: "rm -rf /tmp/x".into(),
        respond: Some(tx),
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(30)),
        ask_deadline: None,
    });
    // Not due: it keeps the modal and asks for a repaint.
    assert!(tick_permission(&mut chat));
    assert!(chat.world.permission.is_some());
    assert!(rx.try_recv().is_err(), "nothing fired yet");
    // Due: it fires `Once` and closes the modal.
    if let Some(modal) = chat.world.permission.as_mut() {
        modal.deadline = Some(std::time::Instant::now());
    }
    assert!(tick_permission(&mut chat));
    assert!(chat.world.permission.is_none());
    assert_eq!(rx.try_recv().ok(), Some(lca_permissions::Decision::Once));
    // Nothing open: nothing to do.
    assert!(!tick_permission(&mut chat));
}
