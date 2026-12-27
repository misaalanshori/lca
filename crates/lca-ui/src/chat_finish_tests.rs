//! The `finish()` contract for modal completions (gh #407 §4.6).
//!
//! Three triggers race to complete a surface - the user's `Escape`, the
//! permission countdown, and a teardown - so "complete it once, disposing before
//! resolving" is a contract rather than a habit. These rows drive the races:
//! two finishes, a finish that arrives after the surface is gone, and the
//! dispose/resolve order that `finish` states.

use crate::chat::Chat;
use crate::chat::tests_support::chat;
use crate::overlays::{Finish, OverlayKind, finish};
use crate::state::{DialogExchange, DialogModal, PermissionModal, SecretPrompt};

/// A host dialog with a real responder, so the row can read what the worker got.
fn dialog(chat: &mut Chat) -> std::sync::mpsc::Receiver<lca_protocol::DialogAnswer> {
    let (respond, response) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(DialogModal {
        exchange: DialogExchange {
            dialog: lca_protocol::UiDialog::Confirm {
                title: "Confirm".into(),
                message: "proceed?".into(),
            },
            respond,
        },
        query: String::new(),
        matches: Vec::new(),
        selected: 0,
        input: String::new(),
        questionnaire: None,
        modal_editor: None,
    });
    response
}

// Verifies: gh #407 §4.6 - **a double finish resolves once**. The user's `Escape`
// and the timeout can land in the same tick; the first claims the surface, the
// second finds it gone and does nothing. The waiter must receive exactly one
// answer, and the second call must say it did nothing (a caller that guesses
// "closed" twice writes two records).
#[test]
fn a_double_finish_resolves_once() {
    let mut chat = chat();
    let answers = dialog(&mut chat);
    assert!(
        finish(&mut chat, OverlayKind::Dialog, Finish::Dismissed),
        "the first finish owns the surface"
    );
    assert!(
        !finish(&mut chat, OverlayKind::Dialog, Finish::Dismissed),
        "the second finds nothing to finish"
    );
    assert_eq!(
        answers.try_recv().ok(),
        Some(lca_protocol::DialogAnswer::Confirm(false)),
        "the worker was answered once, with the denied value"
    );
    assert!(
        answers.try_recv().is_err(),
        "and exactly once: no second answer, no panic on the closed channel"
    );
    assert!(
        !chat.world.overlays.has::<DialogModal>(),
        "and the surface is gone"
    );
}

// Verifies: gh #407 §4.6 - the two *trigger* paths agree. An `Escape` followed by
// the countdown's `AutoApproved` finish (the race FR-UI-18 runs) must not approve
// what the user denied: the first claim decides the answer, the second is a no-op.
#[test]
fn an_escape_then_the_countdown_keeps_the_users_answer() {
    let mut chat = chat();
    let (respond, decisions) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(PermissionModal {
        action: "run `ls`".into(),
        public_site: false,
        respond: Some(respond),
        remaining_auto_approve: Some(std::time::Duration::from_secs(30)),
        countdown_seen: None,
        ask_deadline: None,
    });
    assert!(finish(
        &mut chat,
        OverlayKind::Permission,
        Finish::Dismissed
    ));
    assert!(
        !finish(&mut chat, OverlayKind::Permission, Finish::AutoApproved),
        "the countdown cannot answer a surface the user already closed"
    );
    assert_eq!(
        decisions.try_recv().ok(),
        Some(lca_permissions::Decision::Denied),
        "the user's denial stands"
    );
    assert!(
        decisions.try_recv().is_err(),
        "no auto-approval followed it"
    );
}

// Verifies: gh #407 §4.6 - **a finish that arrives after the surface is gone is a
// no-op**: the late-fetch case. A sign-in that lands after the user shut `/mcp`, a
// trailing `Escape` after a tab switch, a timeout that fires just after the key -
// all of them report "nothing to do" and change nothing (no record, no second
// answer, no reopened surface).
#[test]
fn a_finish_that_arrives_after_the_surface_is_gone_is_a_no_op() {
    let mut chat = chat();
    chat.world.overlays.set(SecretPrompt {
        provider: "openai".into(),
        label: "API key".into(),
        input: String::new(),
        masked: true,
    });
    assert!(finish(&mut chat, OverlayKind::Secret, Finish::Dismissed));
    assert!(
        !finish(&mut chat, OverlayKind::Secret, Finish::Dismissed),
        "the late finish reports there was nothing to close"
    );
    assert!(!chat.world.overlays.has::<SecretPrompt>());
}

// Verifies: gh #407 §4.6 - **dispose before resolve**, in the one function that
// states it. The observation is structural because the alternative is invisible
// from outside until it bites: a resolve that runs first hands the waiter its
// answer while the surface - and whatever it owns - is still live, so a child
// that renders once more paints into a box the worker has already abandoned.
// This row reads `finish`'s arms in source order: every `take`/`clear` that
// disposes a surface precedes the `respond.send` that resolves it.
#[test]
fn a_finish_disposes_before_it_resolves() {
    let source = include_str!("overlays.rs");
    let start = source
        .find("pub(crate) fn finish(")
        .expect("the one finish function");
    let body = &source[start..];
    let body = &body[..body.find("\n}\n").unwrap_or(body.len())];
    for (dispose, resolve) in [
        (
            "chat.world.overlays.take::<DialogModal>()",
            "respond.send(answer)",
        ),
        (
            "chat.world.overlays.take::<PermissionModal>()",
            "respond.send(decision)",
        ),
        (
            "chat.world.overlays.has::<ExtensionModal>()",
            "clear::<ExtensionModal>()",
        ),
    ] {
        let dispose_at = body
            .find(dispose)
            .unwrap_or_else(|| panic!("{dispose} is in finish"));
        let resolve_at = body
            .find(resolve)
            .unwrap_or_else(|| panic!("{resolve} is in finish"));
        assert!(
            dispose_at < resolve_at,
            "{dispose} is disposed before {resolve} resolves it"
        );
    }
}

// Verifies: gh #407 §4.6 - **the tab-switch path is the same completion**. A
// surface closed by the overlay registry (a tab switch, `/reload`, a handoff) runs
// `dismiss`, which is `finish` with the dismissal answer - not a second cleanup
// that could drift from the user's own `Escape`. The observation is the theme
// picker's preview: closing it without the user's choice must put the previous
// theme back.
#[test]
fn the_tab_switch_path_runs_the_same_cleanup_as_escape() {
    let mut chat = chat();
    let original = chat.theme_name.clone();
    chat.world.overlays.set(crate::chat_pickers::ThemePicker {
        selected: 1,
        original: original.clone(),
        preview_side: None,
    });
    // A preview: the live theme changed, the picker remembers what to restore.
    chat.set_theme(if original == "dark" { "light" } else { "dark" });
    assert_ne!(chat.theme_name, original, "the preview applied");
    crate::overlays::dismiss(&mut chat, OverlayKind::Theme);
    assert_eq!(
        chat.theme_name, original,
        "the dismissal restored the theme the picker remembered"
    );
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_pickers::ThemePicker>(),
        "and the surface is gone"
    );
}

// ===========================================================================
// gh #407 §4.4: the third completion input - an **abort**.
//
// #636 slice 2 taught the countdown to run only while the question was visible
// and to store the time *left*; this is the one input that rule cannot express,
// because it does not come from the clock or from the user's answer. It comes
// from whatever owns the question saying nobody is waiting any more, and it must
// converge on the **unanswered** path. The failure it closes: a cancelled turn
// left its question on screen with the countdown running, and FR-UI-18's expiry
// would then answer `AutoOnce` - an approval, recorded in the session log, for
// work the user had just cancelled.
// ===========================================================================

/// A chat with a permission question showing `left` on its countdown and a turn
/// running, so `cancellable_turn_visible` is the ordinary case.
fn questioning_chat(
    left: std::time::Duration,
) -> (Chat, std::sync::mpsc::Receiver<lca_permissions::Decision>) {
    let mut chat = chat();
    chat.turn_running = true;
    let (respond, decisions) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(PermissionModal {
        action: "run `rm -rf build`".into(),
        public_site: false,
        respond: Some(respond),
        remaining_auto_approve: Some(left),
        countdown_seen: None,
        ask_deadline: None,
    });
    (chat, decisions)
}

// Verifies: gh #407 §4.4 - **the cancel chord is an abort, not a keypress that
// merely stops the countdown.**
//
// `Ctrl+C` on a permission question used to fall into the modal's catch-all arm:
// `remaining_auto_approve` was cleared and the question stayed, so the one key
// whose whole meaning is "stop" appeared to do nothing while the turn ran on. Now
// it answers the worker `Denied` - the unanswered path, never `AutoOnce` - removes
// the question, and cancels the turn.
#[test]
fn a_cancelled_turn_stops_the_countdown_and_denies() {
    let (mut chat, decisions) = questioning_chat(std::time::Duration::from_secs(29));

    let action = chat.handle_key("\u{3}");
    assert!(
        matches!(action, crate::state::Action::CancelTurn),
        "the cancel chord cancels the turn, it does not merely quiet the question"
    );
    assert_eq!(
        decisions.try_recv().ok(),
        Some(lca_permissions::Decision::Denied),
        "the waiting worker gets a denial - an abort is an unanswered question"
    );
    assert!(
        decisions.try_recv().is_err(),
        "exactly one answer: the countdown cannot approve what the user stopped"
    );
    assert!(
        !chat.world.overlays.has::<PermissionModal>(),
        "the question is gone with the turn it belonged to"
    );
    // The answer is the *unanswered* one, so the record cannot say `auto_once`:
    // `Denied` is the only decision an abort can produce.
    assert_ne!(
        decisions.try_recv().ok(),
        Some(lca_permissions::Decision::AutoOnce),
        "an abort never converges on the auto-approve path"
    );
}

// Verifies: gh #407 §4.4 - the same chord aborts a **host dialog**, so the abort is
// one entry point rather than one per surface. The extension's worker gets the
// value its own `Escape` would give, and the turn is cancelled.
#[test]
fn a_cancelled_turn_aborts_a_host_dialog_too() {
    let mut chat = chat();
    chat.turn_running = true;
    let answers = dialog(&mut chat);

    let action = chat.handle_key("\u{3}");
    assert!(matches!(action, crate::state::Action::CancelTurn));
    assert_eq!(
        answers.try_recv().ok(),
        Some(lca_protocol::DialogAnswer::Confirm(false)),
        "the guest is answered its dismissed value, not left blocked"
    );
    assert!(
        !chat.world.overlays.has::<DialogModal>(),
        "and the box is gone"
    );
}

// Verifies: gh #407 §4.4 - **a question with no turn behind it still aborts.** A
// command can ask between turns (`/login`'s endpoint consent), and there
// `cancellable_turn_visible` is false: the chord must dismiss the question without
// inventing a turn to cancel.
#[test]
fn an_abort_with_no_turn_running_dismisses_and_cancels_nothing() {
    let (mut chat, decisions) = questioning_chat(std::time::Duration::from_secs(29));
    chat.turn_running = false;

    let action = chat.handle_key("\u{3}");
    assert!(
        matches!(action, crate::state::Action::Continue),
        "nothing to cancel"
    );
    assert_eq!(
        decisions.try_recv().ok(),
        Some(lca_permissions::Decision::Denied),
        "the question is still answered, denied"
    );
}

// Verifies: gh #407 §4.4 - the abort is **idempotent**, like every other completion,
// and it **reports** whether it claimed anything. The chord aborts, then the
// `CancelTurn` arm aborts again (the programmatic path every other cancel source
// takes); the second call must find nothing and answer nobody twice. The first call
// is asserted to answer `true` with only one of the two kinds up, because "did I
// abort anything" is what a caller of one loop over two surfaces can get wrong - an
// `&=` instead of an `|=` reports `false` for exactly this case.
#[test]
fn a_second_abort_in_the_same_tick_is_a_no_op() {
    let (mut chat, decisions) = questioning_chat(std::time::Duration::from_secs(29));
    assert!(
        crate::overlays::abort(&mut chat),
        "the first abort claims the question that was up (and only that one)"
    );

    assert!(
        !crate::overlays::abort(&mut chat),
        "there is nothing left to abort"
    );
    assert_eq!(
        decisions.try_recv().ok(),
        Some(lca_permissions::Decision::Denied),
        "one answer, and only the first abort's"
    );
    assert!(decisions.try_recv().is_err(), "no second answer");
}

// Verifies: gh #407 §4.4 - a **tab switch** (which is the overlay registry's own
// sweep, not a dismissal the user pressed) stops both countdowns by completing the
// surfaces, so nothing behind the tab the user left can still expire and approve.
#[test]
fn a_switch_that_hides_a_dialog_stops_its_countdown() {
    let (mut chat, decisions) = questioning_chat(std::time::Duration::from_secs(20));
    let answers = dialog(&mut chat);

    crate::overlay_registry::close_tab_overlays(&mut chat);

    assert!(
        !chat.world.overlays.has::<PermissionModal>() && !chat.world.overlays.has::<DialogModal>(),
        "both questions belong to the tab that was left"
    );
    assert_eq!(
        decisions.try_recv().ok(),
        Some(lca_permissions::Decision::Denied),
        "the permission worker is answered denied, not left waiting"
    );
    assert_eq!(
        answers.try_recv().ok(),
        Some(lca_protocol::DialogAnswer::Confirm(false)),
        "and so is the guest"
    );
    // The countdown cannot fire afterwards: there is no modal to expire, and the
    // tick is a no-op rather than a late approval.
    assert!(
        !crate::chat_poll::tick_permission(&mut chat),
        "nothing ticked, nothing expired"
    );
    assert!(
        decisions.try_recv().is_err(),
        "no auto-approval arrived late"
    );
}

// Verifies: gh #407 §4.4 - **a question that comes back resumes where it was.** The
// visibility rule (#636 slice 2) spends no time while the question is off screen,
// and this row pins the other half: when it returns, the clock continues from the
// number it stopped at instead of restarting at thirty seconds. The two halves are
// one property - a resume that re-arms is a fresh countdown nobody was warned
// about.
#[test]
fn a_dialog_that_comes_back_resumes_where_it_was() {
    let (mut chat, decisions) = questioning_chat(std::time::Duration::from_secs(30));
    // A visible tick arms the clock; a five-second gap then spends five seconds.
    crate::chat_poll::tick_permission(&mut chat);
    {
        let modal = chat
            .world
            .overlays
            .get_mut::<PermissionModal>()
            .expect("open");
        modal.countdown_seen = Some(std::time::Instant::now() - std::time::Duration::from_secs(5));
    }
    crate::chat_poll::tick_permission(&mut chat);
    let stopped = chat
        .world
        .overlays
        .get::<PermissionModal>()
        .expect("open")
        .remaining_auto_approve
        .expect("counting");
    assert!(
        stopped < std::time::Duration::from_secs(26),
        "five visible seconds were spent: {stopped:?}"
    );

    // Away: a `$EDITOR` handoff (or a suspend) owns the terminal, so no tick runs.
    chat.pause_permission_countdown();
    std::thread::sleep(std::time::Duration::from_millis(20));
    crate::chat_poll::tick_permission(&mut chat);
    let back = chat
        .world
        .overlays
        .get::<PermissionModal>()
        .expect("open")
        .remaining_auto_approve
        .expect("counting");
    assert!(
        back >= stopped - std::time::Duration::from_millis(50),
        "the time away is not charged: {stopped:?} -> {back:?}"
    );
    assert!(
        back < std::time::Duration::from_secs(29),
        "and it resumed where it stopped rather than re-arming at thirty: {back:?}"
    );
    assert!(
        decisions.try_recv().is_err(),
        "nothing fired while it was away"
    );
}
