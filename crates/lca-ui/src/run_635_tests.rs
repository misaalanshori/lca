//! Gh #635: a settling turn's per-turn objects belong to the tab that owned the
//! turn, not to whichever tab is visible.
//!
//! The defect this pins: `TurnState::reap` drained `take_next_pending` and
//! `restore_pending` on the **visible** tab. With Tab 0's turn finishing while
//! Tab 1 was on screen, Tab 0's `Alt+Enter` follow-ups sat in `tabs[0].stream`
//! forever (the dock never ran them) and Tab 1's leaked steer - the injection's
//! second copy - auto-submitted a turn the user never asked for in Session B.
//!
//! Split from `run_tests.rs` for gate 11; the harness (`chat`, `test_waker`) is
//! the parent's.

use std::sync::Arc;

use super::tests::{chat, test_waker};
use crate::run::TurnState;
use lca_protocol::{QueueMode, SubmitMode};

/// The parent's fixture plus the two tab hooks a second tab needs. The hooks are
/// read when a tab opens or a session switches, not at construction, so setting
/// them on the built `Chat` is the same thing `tabbed_options()` does.
fn tabbed_chat() -> crate::chat::Chat {
    let mut chat = chat();
    chat.world.options.hooks.new_session = Some(Arc::new(|| Some("s3".to_string())));
    chat.world.options.hooks.switch_session = Some(Arc::new(|id: &str| {
        Some(vec![lca_protocol::Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("hello from {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    chat
}

/// A `TurnState` holding a finished turn handle, so `reap` runs for real.
fn turns_with_a_finished_turn() -> TurnState {
    let (prompt_tx, prompt_rx) = std::sync::mpsc::sync_channel(4);
    let (_dialog_tx, dialog_rx) = std::sync::mpsc::sync_channel(4);
    let mut turns = TurnState::new(prompt_tx, prompt_rx, dialog_rx, test_waker());
    let handle = std::thread::spawn(|| lca_protocol::TurnOutcome {
        status: lca_protocol::TurnStatus::Ok,
        stop_reason: lca_protocol::StopReason::Stop,
        usage: lca_protocol::Usage::default(),
        error: None,
    });
    for _ in 0..200 {
        if handle.is_finished() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    turns.active = Some(handle);
    turns
}

/// Two tabs, Tab 0 owning a running turn, Tab 1 visible (the shipped state
/// machine's exact configuration for the defect).
fn tab_zero_running_tab_one_visible() -> crate::chat::Chat {
    let mut chat = tabbed_chat();
    chat.handle_key("\x14"); // Ctrl+T: two tabs, active = 1
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    chat.select_tab(1);
    assert_eq!(chat.active_tab, 1);
    assert_eq!(chat.turn_tab, Some(0));
    chat
}

// Verifies: gh #635 - **a finishing turn drains its own pending queue.** Tab 0
// queues a follow-up, the reader moves to Tab 1, Tab 0's turn ends: the prompt
// the loop is handed belongs to **Tab 0**, and Tab 1's queue and draft are
// untouched.
//
// Pre-fix: `submitted_for_test()` was `None` (the follow-up stayed marooned in
// `tabs[0].stream.pending`) and Tab 1's queue was the one drained.
#[test]
fn a_finishing_turn_drains_its_own_pending_queue() {
    let mut chat = tab_zero_running_tab_one_visible();
    chat.select_tab(0);
    chat.queue_submit("tab zero follow up".into(), SubmitMode::FollowUp);
    chat.select_tab(1);
    assert_eq!(chat.visible_pending_len(), 0, "Tab 1 queued nothing");

    let mut turns = turns_with_a_finished_turn();
    assert!(turns.reap(&mut chat), "the turn reaped");

    assert_eq!(
        chat.submitted_for_test(),
        Some(("tab zero follow up".to_string(), 0)),
        "the drained prompt names its owner: Tab 0"
    );
    assert_eq!(chat.visible_pending_len(), 0, "Tab 1's queue is untouched");
}

// Verifies: gh #635 - the mirror direction: with **Tab 1** visible and its own
// text queued while Tab 0 ran, Tab 0's settle starts Tab 1's turn, attributed to
// Tab 1. This is what "queued until the turn ends" promised the tab the user was
// actually typing in.
#[test]
fn a_visible_tabs_queue_runs_when_the_owners_turn_ends() {
    let mut chat = tab_zero_running_tab_one_visible();
    chat.editor.set_text("tab one prompt");
    chat.handle_key("\r");
    assert_eq!(chat.visible_pending_len(), 1, "Tab 1 parked it");

    let mut turns = turns_with_a_finished_turn();
    assert!(turns.reap(&mut chat), "the turn reaped");

    assert_eq!(
        chat.submitted_for_test(),
        Some(("tab one prompt".to_string(), 1)),
        "the visible tab's queued text starts its own turn"
    );
}

// Verifies: gh #635 - an aborted background turn restores **its own** queue into
// **its own** draft. The abort path had the same active-tab read as the drain
// path: `restore_pending` merged the owner's queue into the visible tab's
// composer, so one tab's cancelled work landed in another tab's input box.
#[test]
fn an_aborted_background_turn_restores_into_its_own_draft() {
    let mut chat = tab_zero_running_tab_one_visible();
    chat.select_tab(0);
    chat.queue_submit("tab zero queued".into(), SubmitMode::FollowUp);
    chat.select_tab(1);
    chat.editor.set_text("tab one typing");
    chat.save_tab();

    let mut turns = turns_with_a_finished_turn();
    turns.aborted = true;
    assert!(turns.reap(&mut chat), "the aborted turn reaped");

    assert_eq!(
        chat.tab_draft(1).as_deref(),
        Some("tab one typing"),
        "the visible tab's draft is byte-identical"
    );
    assert_eq!(
        chat.tab_draft(0).as_deref(),
        Some("tab zero queued"),
        "the owner's queue came back to the owner's composer"
    );
    assert_eq!(
        chat.submitted_for_test(),
        None,
        "nothing was auto-submitted by an abort"
    );
}

/// The follow-up mode is per session, so a drain must not read the visible
/// tab's mode either; this keeps the fixture honest about the default.
#[test]
fn the_fixture_uses_one_at_a_time() {
    let chat = chat();
    assert_eq!(chat.follow_up_mode, QueueMode::OneAtATime);
}

// Verifies: gh #635 - **a background turn finishing does not touch an inactive
// tab's editor.** Type in Tab 1, let Tab 0's turn finish: the draft is
// byte-identical.
//
// Pre-fix the settle called `enter_tab_session`, whose draft restore wrote
// `tabs[active].editor` over the live buffer - so the moment Tab 0 finished, the
// text the user was typing in Tab 1 vanished. The quiet rebind at settle cannot
// do that: it moves the host's write target and nothing else.
#[test]
fn a_background_turn_does_not_touch_an_inactive_editor() {
    let mut chat = tab_zero_running_tab_one_visible();
    for ch in "typing in tab one".chars() {
        chat.handle_key(&ch.to_string());
    }
    let draft = chat.editor.text();
    assert_eq!(draft, "typing in tab one");

    let mut turns = turns_with_a_finished_turn();
    assert!(turns.reap(&mut chat), "the turn reaped");

    assert_eq!(
        chat.editor.text(),
        draft,
        "the settle left the visible tab's draft byte-identical"
    );
    assert_eq!(
        chat.active_tab, 1,
        "and the reader is still on the tab they chose"
    );
}
