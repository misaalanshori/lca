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
