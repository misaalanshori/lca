//! The extension UI lifecycle (gh #407 §4.7): the session generation on the
//! interface's UI host, revoked on a session switch and on `/reload`, and the
//! late delivery from the previous session that changes nothing.
//!
//! The generation itself lives in `lca_protocol::ui::SharedUiHost` (its unit
//! rows pin the drop and the lease's timer release); these rows pin that the
//! **interface** bumps it at the right moments and that a stale delivery cannot
//! touch the session the reader moved to.

use super::{Chat, KeybindingsManager};
use crate::overlays::ExtensionModal;
use crate::state::ReloadReport;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A chat whose callbacks count deliveries, and whose `switch_session` hands
/// back an empty record list (a switch with nothing to replay is still a
/// switch).
fn switchable() -> (Chat, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let mut opts = crate::chat::tests_support::options();
    opts.hooks.switch_session = Some(Arc::new(|_id: &str| Some(Vec::new())));
    let redraws = Arc::new(AtomicUsize::new(0));
    let closes = Arc::new(AtomicUsize::new(0));
    let chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    let count = redraws.clone();
    chat.world.options.ui_host.install_redraw(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
    }));
    let count = closes.clone();
    chat.world
        .options
        .ui_host
        .install_close_modal(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
    (chat, redraws, closes)
}

/// Put a modal on screen so a `close_modal` has something to close.
fn open_extension_modal(chat: &mut Chat) {
    chat.world.overlays.set(ExtensionModal);
}

// Verifies: gh #407 §4.7 - **a late UI result from the previous session changes
// nothing.** A `close-modal`/`request-redraw` stamped with the generation the
// extension's work began in is dropped once the reader has switched sessions: the
// modal the *new* session has open stays open, the loop is not woken, and the
// same delivery from a lease taken after the switch lands - so the drop is about
// the session, not about the slot being wired wrong.
#[test]
fn a_late_ui_result_from_the_previous_session_changes_nothing() {
    let (mut chat, redraws, closes) = switchable();
    let stale = chat.world.options.ui_host.lease();
    let generation = chat.world.options.ui_host.generation();

    chat.switch_or_announce("s2");
    assert_ne!(
        chat.world.options.ui_host.generation(),
        generation,
        "a session switch begins a new UI generation"
    );
    // The new session opens its own extension modal.
    open_extension_modal(&mut chat);

    assert!(!stale.is_live(), "the old session's lease is dead");
    assert!(!stale.close_modal(), "the stale close is dropped");
    assert!(!stale.redraw(), "the stale redraw is dropped");
    assert!(
        !chat.world.options.ui_host.request_redraw_from(generation),
        "the generation-stamped redraw is dropped too"
    );
    assert!(
        !chat.world.options.ui_host.close_modal_from(generation),
        "the generation-stamped close is dropped too"
    );
    assert_eq!(redraws.load(Ordering::SeqCst), 0, "no frame was asked for");
    assert_eq!(closes.load(Ordering::SeqCst), 0, "no close was delivered");
    assert!(
        chat.world.overlays.has::<ExtensionModal>(),
        "the new session's modal is still open"
    );

    // The current session's own delivery lands, so the slot is live.
    let current = chat.world.options.ui_host.lease();
    assert!(current.is_live());
    assert!(current.redraw(), "the current lease redraws");
    assert_eq!(redraws.load(Ordering::SeqCst), 1);
}

// Verifies: gh #407 §4.7 - **a session switch revokes every lease**: two holders
// from one session both die on one switch, with no list walked, and a lease taken
// after the switch belongs to the new session.
#[test]
fn a_session_switch_revokes_every_lease() {
    let (mut chat, _, _) = switchable();
    let first = chat.world.options.ui_host.lease();
    let second = chat.world.options.ui_host.lease();
    assert!(first.is_live() && second.is_live());
    chat.switch_or_announce("s2");
    assert!(!first.is_live(), "the first lease is revoked");
    assert!(!second.is_live(), "the second lease is revoked");
    assert!(
        chat.world.options.ui_host.lease().is_live(),
        "a lease taken after the switch is live"
    );
}

// Verifies: gh #407 §4.7 - **a reload revokes every lease**: `/reload` replaces
// the registry the old handles belonged to, so the generation bumps there too and
// an old instance's poll cannot keep painting into the reloaded chrome.
#[test]
fn a_reload_revokes_every_lease() {
    let (mut chat, redraws, _) = switchable();
    chat.world.options.hooks.reload = Some(Arc::new(|| ReloadReport {
        notice: "reloaded".to_string(),
        themes: Vec::new(),
        key_bindings: Default::default(),
        keybinding_error: None,
    }));
    let before = chat.world.options.ui_host.lease();
    assert!(before.is_live());
    for c in "/reload".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(!before.is_live(), "the reload revoked the lease");
    assert!(
        !before.redraw(),
        "the old instance's redraw is dropped after the reload"
    );
    assert_eq!(redraws.load(Ordering::SeqCst), 0, "nothing was delivered");
    assert!(
        chat.world.options.ui_host.lease().is_live(),
        "the reloaded interface has its own live lease"
    );
}
