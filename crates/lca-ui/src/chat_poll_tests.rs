//! `tick_permission`'s two clocks, one row each: FR-UI-18's auto-approve
//! countdown, and gh #634's withdrawal of a question whose asker gave up.
//!
//! The tool that raises a timed consent ask (`webfetch` under its `timeout`)
//! refuses at its own deadline and stops reading the answer. Two things must
//! follow in the interface, and both are pinned here:
//!
//! * the modal goes away, because a question nobody can answer is not a state
//!   the user should be left in; and
//! * the FR-UI-18 countdown must **not** fire into it - an approval is the one
//!   outcome worse than the modal lingering.
//!
//! Gh #636 §3 added the countdown's two other rules: it spends time only while
//! the question is the **visible top surface**, and it answers `AutoOnce` -
//! named as an automatic approval, never as a human `once`.
//!
//! Uses the `chat_tests` fixtures like the other overlay journeys.

use super::chat;
use crate::chat_poll::{AUTO_APPROVED_NOTICE, tick_permission};
use crate::overlays::ExtensionModal;
use crate::state::PermissionModal;

/// A chat with a permission modal open, its responder live, the asker's
/// deadline at `asker`, and `countdown` of the countdown left.
fn chat_with_modal(
    asker: Option<std::time::Instant>,
    countdown: Option<std::time::Duration>,
) -> (
    crate::Chat,
    std::sync::mpsc::Receiver<lca_permissions::Decision>,
) {
    let mut chat = chat();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(crate::state::PermissionModal {
        action: "connect to example.com".to_string(),
        public_site: false,
        respond: Some(tx),
        remaining_auto_approve: countdown,
        countdown_seen: None,
        ask_deadline: asker,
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
    let (mut chat, rx) = chat_with_modal(Some(asked), Some(std::time::Duration::ZERO));

    assert!(
        tick_permission(&mut chat),
        "the tick reports a change, so the frame repaints"
    );
    assert!(
        !chat.world.overlays.has::<PermissionModal>(),
        "the modal is withdrawn"
    );
    assert!(
        rx.try_recv().is_err(),
        "and no decision was sent into a call that gave up"
    );
}

// Verifies: FR-UI-18 as shipped - the visible prompt still expires, and the
// expiry **approves once** rather than denying.
//
// Read from the code before pinning: the shipped decision was `Once`, and this
// slice changes only *what it is called* (`AutoOnce`). The brief asked for a row
// named "...expires_and_denies" with the instruction to pin what the build
// actually does; it approves, so the row says so. Denying on expiry would be a
// product decision (a long build would be killed by the clock), not a fix.
#[test]
fn the_visible_permission_modal_still_expires_and_approves() {
    let (mut chat, rx) = chat_with_modal(None, Some(std::time::Duration::ZERO));

    // The first tick arms the clock (a fresh countdown charges nothing); a
    // countdown that is already at zero fires on that same tick.
    assert!(tick_permission(&mut chat));
    assert!(
        !chat.world.overlays.has::<PermissionModal>(),
        "the countdown fired"
    );
    assert_eq!(
        rx.try_recv().ok(),
        Some(lca_permissions::Decision::AutoOnce),
        "an approval, named as an automatic one"
    );
}

// Verifies: gh #636 §3 - the auto-approve says so in the transcript.
//
// The record is the audit trail; this is the reader's. A line that only said
// "approved" would be indistinguishable from an answer they gave.
#[test]
fn an_auto_approved_permission_says_so_in_the_transcript() {
    let (mut chat, _rx) = chat_with_modal(None, Some(std::time::Duration::ZERO));
    tick_permission(&mut chat);
    let text = chat
        .viewport(120, 30, 0)
        .iter()
        .map(|line| lca_tui::engine::text::strip_terminal_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("auto-approved once"),
        "the transcript names what happened:\n{text}"
    );
    assert!(
        text.contains("not a decision you made"),
        "and refuses to attribute it to the reader:\n{text}"
    );
    assert!(
        AUTO_APPROVED_NOTICE.contains("auto-approved"),
        "the constant is the sentence the pane shows"
    );
}

// Verifies: gh #636 §3 - a question that is **not the visible top surface**
// spends no time.
//
// This is the rule the countdown reads ([`PermissionModal::counts_down`]), and
// it is stated as a predicate so it stays true if the design ever lets another
// surface outrank the question: a hidden minute is a minute not spent, and a
// visible tick is exactly one loop step.
#[test]
fn a_hidden_permission_modal_does_not_count_down() {
    let (mut chat, rx) = chat_with_modal(None, Some(std::time::Duration::from_secs(30)));
    {
        let modal = chat.world.overlays.get::<PermissionModal>().expect("open");
        assert!(
            !modal.counts_down(Some(crate::overlays::OverlayKind::Model)),
            "a surface above the question means no countdown"
        );
        assert!(
            !modal.counts_down(None),
            "and neither does a frame with no overlay on top"
        );
        assert!(
            modal.counts_down(Some(crate::overlays::OverlayKind::Permission)),
            "it counts down only when it is the top surface"
        );
    }

    // The reachable hidden state at this layer is the tab one: a background
    // tab's `world` is not ticked at all, so the same rule covers it. Here we
    // pin the tick's own behaviour: the first tick arms the clock, the next one
    // (after real time has passed) spends it.
    tick_permission(&mut chat);
    std::thread::sleep(std::time::Duration::from_millis(2));
    tick_permission(&mut chat);
    let spent = chat
        .world
        .overlays
        .get::<PermissionModal>()
        .expect("open")
        .remaining_auto_approve
        .expect("counting");
    assert!(
        spent < std::time::Duration::from_secs(30),
        "a visible tick spends"
    );

    // A picker cannot hide it any more (the paint chain paints the question
    // first); this asserts the two rules agree rather than assuming it.
    chat.world
        .overlays
        .set(crate::chat_pickers::ModelPicker::new(vec![
            crate::chat_model_search::ModelEntry::without_provider("p/m", "p/m"),
        ]));
    assert_eq!(
        chat.top_overlay(),
        Some(crate::overlays::OverlayKind::Permission),
        "the question outranks a picker: nothing can hide it while it is open"
    );
    for _ in 0..1_200 {
        tick_permission(&mut chat);
    }
    assert!(
        chat.world.overlays.has::<PermissionModal>(),
        "and it was not answered"
    );
    assert!(rx.try_recv().is_err(), "nothing reached the worker");
}

// Verifies: gh #636 §3 - a permission question is painted even when another
// surface was already up, so the keys it takes and the box the reader sees are
// the same surface.
//
// The pre-fix paint chain drew `login`, `picker`, `grant`, `bug_review` and the
// confirms *before* `permission`, so a question that arrived during any of them
// was invisible while it owned the keyboard - and its countdown approved it.
#[test]
fn no_overlay_can_hide_a_permission_question() {
    let (mut chat, _rx) = chat_with_modal(None, Some(std::time::Duration::from_secs(30)));
    chat.world
        .overlays
        .set(crate::chat_pickers::ModelPicker::new(vec![
            crate::chat_model_search::ModelEntry::without_provider("p/m", "p/m"),
        ]));
    chat.world.overlays.set(ExtensionModal);
    let text = chat
        .viewport(120, 30, 0)
        .iter()
        .map(|line| lca_tui::engine::text::strip_terminal_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("permission required") && text.contains("Allow this action?"),
        "the question is what the frame shows:\n{text}"
    );
}

// Verifies: gh #636 §3 - a handoff pauses the countdown.
//
// `$EDITOR`, a suspend and an interactive `!cmd` all block the loop: no tick
// runs while the terminal is gone, and the first tick after it returns sees a
// `countdown_seen` that is minutes old. Charging that elapsed time would fire
// the countdown the moment the user came back - the bug, in a different clock.
// One step at most is charged, so the countdown resumes where it stopped.
#[test]
fn a_permission_modal_pauses_during_a_handoff_and_resumes_after() {
    let (mut chat, rx) = chat_with_modal(None, Some(std::time::Duration::from_secs(30)));
    // A visible tick arms the clock.
    tick_permission(&mut chat);
    // The handoff: the three sites call this before the child takes the
    // terminal, and the loop is blocked until it returns - no ticks at all.
    chat.pause_permission_countdown();
    // The child owned `$EDITOR` for a minute. Time passed; nothing ticked.
    std::thread::sleep(std::time::Duration::from_millis(50));

    tick_permission(&mut chat);
    assert!(
        chat.world.overlays.has::<PermissionModal>(),
        "the question survives"
    );
    assert!(rx.try_recv().is_err(), "and the countdown did not fire");
    let left = chat
        .world
        .overlays
        .get::<PermissionModal>()
        .expect("open")
        .remaining_auto_approve
        .expect("counting");
    assert!(
        left > std::time::Duration::from_secs(29),
        "the minute the child owned the terminal is not charged: {left:?}"
    );

    // A slow loop is the mirror case: time that really elapsed while the
    // question was on screen **is** spent, at wall-clock rate. The first
    // version of this pause capped each tick at one loop step, which made a
    // loaded runner's countdown crawl (macOS CI, 2026-12-06: `9s` left after
    // 75 s) and turned 30 s into minutes.
    if let Some(modal) = chat.world.overlays.get_mut::<PermissionModal>() {
        modal.countdown_seen = Some(std::time::Instant::now() - std::time::Duration::from_secs(5));
    }
    tick_permission(&mut chat);
    let left = chat
        .world
        .overlays
        .get::<PermissionModal>()
        .expect("open")
        .remaining_auto_approve
        .expect("counting");
    assert!(
        left < std::time::Duration::from_secs(26),
        "five visible seconds spend five seconds: {left:?}"
    );
}

// Verifies: gh #634 - a modal inside its window is left alone: neither the
// withdrawal nor the countdown may fire early.
#[test]
fn a_modal_before_its_deadline_stays_open() {
    let later = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let (mut chat, rx) = chat_with_modal(Some(later), Some(std::time::Duration::from_secs(30)));

    tick_permission(&mut chat);
    assert!(
        chat.world.overlays.has::<PermissionModal>(),
        "the question is still being asked"
    );
    assert!(rx.try_recv().is_err(), "and nothing was answered");
}

// Nothing open: nothing to do, and nothing to repaint.
#[test]
fn no_permission_modal_means_no_tick_work() {
    let mut chat = chat();
    assert!(!tick_permission(&mut chat));
}
