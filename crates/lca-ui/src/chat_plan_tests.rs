//! Plan mode's interface rows (gh #409 §4.1): the badge's two forms, the
//! toggle's next-frame rule, the session record a resume reads, and the
//! refusal while a turn runs.
//!
//! The turn-level guard is `lca-core`'s (`tests/plan_mode_409.rs`); these
//! drive the real footer composition and the real key/command router.

use super::options;
use crate::chat::Chat;
use crate::state::Action;
use lca_tui::engine::text::strip_terminal_sequences;
use std::sync::Arc;

fn plan_chat() -> Chat {
    let mut opts = options();
    // The SGR half of the badge: the fixture defaults to plain, which is the
    // NFR-28 configuration the words must also survive.
    opts.plain = false;
    Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    )
}

// Verifies: gh #409 §4.1 - the badge names the mode while planning, and the
// progress form once there is a plan. Both come from the one snapshot
// projection, and both keep the mode word so a plain theme still reads it.
#[test]
fn the_badge_names_the_mode_and_the_progress() {
    let chat = plan_chat();
    chat.world.options.hooks.plan_mode.set_enabled(true);
    let planning = chat.footer_lines(80).join("\n");
    let bare = strip_terminal_sequences(&planning);
    assert!(bare.contains("plan"), "the mode is named: {bare:?}");
    assert!(bare.contains('⏸'), "the planning glyph: {bare:?}");
    assert!(
        planning.contains('\u{1b}'),
        "the warning role paints: {planning:?}"
    );
    assert!(
        !bare.contains("[plan:"),
        "no half-formed fraction before a plan exists"
    );

    chat.world
        .options
        .hooks
        .plan_mode
        .set_progress(Some((2, 5)));
    let executing = chat.footer_lines(80).join("\n");
    let bare = strip_terminal_sequences(&executing);
    assert!(bare.contains("[plan: 2/5]"), "the progress form: {bare:?}");
    assert!(!bare.contains('⏸'), "one form, not both: {bare:?}");
    assert!(
        executing.contains('\u{1b}'),
        "the accent role paints: {executing:?}"
    );
}

// Verifies: gh #409 §4.1 + the #397 optimistic-render rule - the key and the
// command toggle the mode, the badge changes on the very next frame, and the
// record write happens before the badge moves. A failed write keeps the old
// mode and says why.
#[test]
fn toggling_the_mode_changes_the_badge_on_the_next_frame() {
    let written = Arc::new(std::sync::Mutex::new(Vec::<bool>::new()));
    let sink = written.clone();
    let mut opts = options();
    opts.plain = true;
    opts.hooks.persist_plan_mode = Some(Arc::new(move |enabled: bool| {
        sink.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(enabled);
        Ok(())
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );

    // `Ctrl+Alt+P` in its legacy encoding: ESC + ctrl-p.
    assert_eq!(chat.handle_key("\x1b\x10"), Action::Continue);
    assert!(
        chat.world.options.hooks.plan_mode.enabled(),
        "the key turned it on"
    );
    assert!(
        strip_terminal_sequences(&chat.footer_lines(80).join("\n")).contains("plan"),
        "the next frame shows it"
    );
    assert_eq!(
        *written
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        vec![true],
        "the record was written before the badge moved"
    );

    assert_eq!(chat.dispatch_command("/plan"), Action::Continue);
    assert!(
        !chat.world.options.hooks.plan_mode.enabled(),
        "the command turned it off"
    );
    assert!(
        !strip_terminal_sequences(&chat.footer_lines(80).join("\n")).contains("plan"),
        "and the next frame is clean"
    );
    assert_eq!(
        *written
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        vec![true, false]
    );

    // The failure path: the badge must not claim a mode the log refused.
    let mut failing = options();
    failing.hooks.persist_plan_mode = Some(Arc::new(|_| Err("disk full".to_string())));
    let mut chat = Chat::new(
        failing,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    assert_eq!(chat.dispatch_command("/plan"), Action::Continue);
    assert!(
        !chat.world.options.hooks.plan_mode.enabled(),
        "a refused write leaves the mode off"
    );
    let said = chat.last_notice().unwrap_or_default();
    assert!(said.contains("disk full"), "and says why: {said:?}");
}

// Verifies: gh #409 §4.1 - the mode is part of the session's records. A
// replay with a `plan-mode` entry turns it on, an empty replay (a new session)
// turns it off, and a resume whose display view lost the entry to compaction
// recovers it through the audit-view hook.
#[test]
fn a_resumed_session_restores_plan_mode() {
    let mut chat = plan_chat();
    let on = lca_protocol::Record::Custom {
        v: lca_protocol::FORMAT_VERSION,
        ts: 1,
        id: "plan-1".to_string(),
        parent: None,
        custom_type: lca_protocol::plan::PLAN_MODE_RECORD.to_string(),
        data: serde_json::json!({ "enabled": true }),
    };
    chat.load_records(&[on], None);
    assert!(
        chat.world.options.hooks.plan_mode.enabled(),
        "the session's own record restores the mode"
    );
    chat.load_records(&[], None);
    assert!(
        !chat.world.options.hooks.plan_mode.enabled(),
        "a new/empty session starts off"
    );

    // The compacted resume: the display records carry no entry, the hook's
    // audit read does. It must win over the empty replay.
    chat.world.options.hooks.plan_mode.set_enabled(false);
    chat.world.options.hooks.switch_session = Some(Arc::new(|_id: &str| Some(Vec::new())));
    chat.world.options.hooks.resume_plan_mode = Some(Arc::new(|_id: &str| true));
    chat.switch_or_announce("compacted");
    assert!(
        chat.world.options.hooks.plan_mode.enabled(),
        "the audit-view hook restores a mode the display view hid"
    );
}

// Verifies: gh #409 §4.1 - the mode cannot change under a running turn. A
// turn snapshots the mode when it starts; a badge that flipped mid-turn would
// describe a guard that turn is not using, so the toggle refuses and names the
// way out.
#[test]
fn a_running_turn_refuses_the_toggle() {
    let mut chat = plan_chat();
    chat.tabs[0].running = true;
    assert_eq!(chat.dispatch_command("/plan"), Action::Continue);
    assert!(
        !chat.world.options.hooks.plan_mode.enabled(),
        "the mode did not change"
    );
    let said = chat.last_notice().unwrap_or_default();
    assert!(
        said.contains("turn is running"),
        "names the reason: {said:?}"
    );
}
