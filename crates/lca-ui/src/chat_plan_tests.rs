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

fn plan_with(done: &[usize], total: usize) -> lca_protocol::plan::Plan {
    lca_protocol::plan::Plan {
        steps: (0..total)
            .map(|index| lca_protocol::plan::PlanStep {
                text: format!("step {}", index + 1),
                done: done.contains(&(index + 1)),
            })
            .collect(),
    }
}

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
        .set_plan(Some(plan_with(&[1, 3], 5)));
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
    let written = Arc::new(std::sync::Mutex::new(
        Vec::<lca_protocol::plan::PlanPhase>::new(),
    ));
    let sink = written.clone();
    let mut opts = options();
    opts.plain = true;
    opts.hooks.persist_plan_mode = Some(Arc::new(move |change| {
        sink.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(change.phase());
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
        vec![lca_protocol::plan::PlanPhase::Planning],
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
        vec![
            lca_protocol::plan::PlanPhase::Planning,
            lca_protocol::plan::PlanPhase::Off
        ]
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
    chat.world.options.hooks.resume_plan_mode =
        Some(Arc::new(|_id: &str| lca_protocol::plan::PlanSnapshot {
            phase: lca_protocol::plan::PlanPhase::Planning,
            plan: Some(Arc::new(plan_with(&[1], 3))),
            choice: None,
        }));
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

// Verifies: gh #409 §4.1b - the HUD shows the plan's steps with their three
// states, in the real frame above the editor, with the raw SGR each state
// uses: done is struck + dim, current is accent, pending is muted. The badge
// is the same snapshot's count.
#[test]
fn the_hud_shows_the_plans_steps_with_their_states() {
    let mut chat = plan_chat();
    chat.world.options.hooks.plan_mode.set_enabled(true);
    chat.world
        .options
        .hooks
        .plan_mode
        .set_plan(Some(plan_with(&[1], 3)));
    let frame = chat.viewport(80, 24, 0).join("\n");
    let bare = strip_terminal_sequences(&frame);
    for needle in ["✓ step 1", "• step 2", "○ step 3"] {
        assert!(bare.contains(needle), "the HUD row {needle:?}: {bare:?}");
    }
    assert!(frame.contains("\u{1b}[9m"), "done is struck: {frame:?}");
    assert!(
        frame.contains("\u{1b}[29m"),
        "and closes the strike: {frame:?}"
    );
    let badge = strip_terminal_sequences(&chat.footer_lines(80).join("\n"));
    assert!(badge.contains("[plan: 1/3]"), "the same count: {badge:?}");
}

// Verifies: gh #409 §4.1b - a resumed session shows the plan it had, derived
// from the assistant records and the mode record (not a private store).
#[test]
fn a_resumed_session_shows_the_plan_it_had() {
    use lca_protocol::{ContentBlock, Record};
    let assistant = |id: &str, text: &str| Record::Assistant {
        v: lca_protocol::FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        content: vec![ContentBlock::Text {
            text: text.to_string(),
        }],
        reasoning: None,
        reasoning_signature: None,
        provider_thinking_level: None,
        model: None,
        provider: None,
        usage: None,
    };
    let mode = Record::Custom {
        v: lca_protocol::FORMAT_VERSION,
        ts: 1,
        id: "mode".to_string(),
        parent: None,
        custom_type: lca_protocol::plan::PLAN_MODE_RECORD.to_string(),
        data: serde_json::json!({ "enabled": true }),
    };
    let records = vec![
        mode,
        assistant("a0", "Plan:\n1. read\n2. edit\n3. test"),
        assistant("a1", "step one [DONE:1]"),
    ];
    let mut chat = plan_chat();
    chat.load_records(&records, None);
    let bare = strip_terminal_sequences(&chat.viewport(80, 24, 0).join("\n"));
    assert!(bare.contains("✓ read"), "the done row: {bare:?}");
    assert!(bare.contains("• edit"), "the current row: {bare:?}");
    let badge = strip_terminal_sequences(&chat.footer_lines(80).join("\n"));
    assert!(badge.contains("[plan: 1/3]"), "the count: {badge:?}");
}

// Verifies: gh #409 §4.1b - a plan with no recognisable step is a notice
// naming the line, not a silently empty HUD. The wire is the real
// `MessageEnded` event.
#[test]
fn a_plan_with_no_recognisable_steps_says_why() {
    let mut chat = plan_chat();
    chat.world.options.hooks.plan_mode.set_enabled(true);
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageStarted { role: "assistant" },
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::TextDelta(
            "Plan:\nThis is prose, not a step\n1. a late step".to_string(),
        ),
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageEnded { role: "assistant" },
        chat.tabs[0].id,
    );
    let said = chat.last_notice().unwrap_or_default();
    assert!(said.contains("line 2"), "names the line: {said:?}");
    assert!(said.contains("prose"), "quotes it: {said:?}");
    assert!(
        chat.world.options.hooks.plan_mode.snapshot().plan.is_none(),
        "a malformed plan is not stored"
    );
}

// Verifies: gh #409 §4.1b - `[DONE:n]` flips exactly its row, the badge counts
// it, and the marker never reaches the transcript. A second flip is
// idempotent; an out-of-range marker is a notice and changes nothing.
#[test]
fn done_n_flips_exactly_that_row_and_the_badge_counts_it() {
    let mut chat = plan_chat();
    chat.world.options.hooks.plan_mode.set_enabled(true);
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageStarted { role: "assistant" },
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::TextDelta("Plan:\n1. read\n2. edit\n3. test".to_string()),
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageEnded { role: "assistant" },
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageStarted { role: "assistant" },
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::TextDelta("step two [DONE:2]".to_string()),
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageEnded { role: "assistant" },
        chat.tabs[0].id,
    );
    let bare = strip_terminal_sequences(&chat.viewport(80, 24, 0).join("\n"));
    assert!(bare.contains("• read"), "row one current: {bare:?}");
    assert!(bare.contains("✓ edit"), "row two done: {bare:?}");
    assert!(bare.contains("○ test"), "row three pending: {bare:?}");
    let badge = strip_terminal_sequences(&chat.footer_lines(80).join("\n"));
    assert!(badge.contains("[plan: 1/3]"), "the count: {badge:?}");
    assert!(
        !bare.contains("[DONE:2]"),
        "the marker is stripped from the transcript: {bare:?}"
    );

    // Twice: still one done row, no notice.
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageStarted { role: "assistant" },
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::TextDelta("[DONE:2]".to_string()),
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageEnded { role: "assistant" },
        chat.tabs[0].id,
    );
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot().progress(),
        Some((1, 3))
    );

    // A tool-only assistant message (start/end, no deltas) must not re-parse
    // the previous plan and reset the done row.
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageStarted { role: "assistant" },
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageEnded { role: "assistant" },
        chat.tabs[0].id,
    );
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot().progress(),
        Some((1, 3)),
        "a tool-only round leaves the plan alone"
    );

    // Out of range: a notice, nothing flips.
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageStarted { role: "assistant" },
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::TextDelta("[DONE:9]".to_string()),
        chat.tabs[0].id,
    );
    chat.apply_turn_event(
        lca_protocol::TurnEvent::MessageEnded { role: "assistant" },
        chat.tabs[0].id,
    );
    let said = chat.last_notice().unwrap_or_default();
    assert!(said.contains('9') && said.contains('3'), "{said:?}");
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot().progress(),
        Some((1, 3))
    );
}

// Verifies: gh #409 §4.1b - the HUD keeps the region's three-row cap even
// with a six-step plan and an extension's footer rows, and the window keeps
// the current step on screen rather than always showing row one.
#[test]
fn the_hud_respects_the_hosts_row_cap() {
    let mut opts = options();
    opts.plain = true;
    opts.render_regions = Some(Arc::new(|region: &str| {
        if region != "footer" {
            return Vec::new();
        }
        vec![(
            "demo".to_string(),
            lca_protocol::WidgetTree {
                nodes: vec![lca_protocol::Widget::Text {
                    content: "extension footer".to_string(),
                    role: "default".to_string(),
                }],
            },
        )]
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.world.options.hooks.plan_mode.set_enabled(true);
    // Current is step 5, so the window must be 4..6, not 1..3.
    chat.world
        .options
        .hooks
        .plan_mode
        .set_plan(Some(plan_with(&[1, 2, 3, 4], 6)));
    let frame = chat.viewport(80, 24, 0);
    let bare = strip_terminal_sequences(&frame.join("\n"));
    assert!(
        bare.contains("• step 5"),
        "the current row is in the window: {bare:?}"
    );
    assert_eq!(
        bare.matches("step ").count(),
        3,
        "three rows in total, not per producer: {bare:?}"
    );
    assert!(
        !bare.contains("extension footer"),
        "the host HUD took the region's cap: {bare:?}"
    );
}
