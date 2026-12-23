//! GitHub #666: switching tabs on a compacted plan-mode session must restore
//! the plan state from the host's audit view, the same way startup `--resume`
//! and the `/resume` picker do.
//!
//! The display view a compacted session replays no longer carries the
//! `plan-mode` entry or the assistant `Plan:` block, so before the fix every
//! tab entry (select, close-tab landing) reset the badge/HUD to Off while the
//! state was still on disk. These rows pin the shared hydration seam and the
//! three entry paths without a terminal; the real-pane row lives in
//! `crates/lca-cli/tests/e2e_plan_tab_switch_666.rs`.
//!
//! Verifies: gh #666.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::plan::{Plan, PlanChoice, PlanPhase, PlanSnapshot, PlanStep};
use lca_protocol::{QueueMode, Record};
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_ui::Chat;
use lca_ui::resume::{ResumeScope, SessionEntry};
use lca_ui::state::{UiHooks, UiOptions};

fn audit_snapshot() -> PlanSnapshot {
    PlanSnapshot {
        phase: PlanPhase::Planning,
        plan: Some(Arc::new(Plan {
            steps: vec![
                PlanStep {
                    text: "Inspect the repository".to_string(),
                    done: true,
                },
                PlanStep {
                    text: "Change the file".to_string(),
                    done: false,
                },
                PlanStep {
                    text: "Run the check".to_string(),
                    done: false,
                },
            ],
        })),
        choice: Some(PlanChoice::Stay),
    }
}

fn base_options() -> UiOptions {
    UiOptions {
        prompt_slot: Default::default(),
        dialog_slot: Default::default(),
        pending_models: None,
        model_label: Arc::new(Mutex::new("p/m".to_string())),
        context_window: Arc::new(Mutex::new(0)),
        thinking: Arc::new(Mutex::new(None)),
        theme: "auto".to_string(),
        export_view: Default::default(),
        theme_extra_dirs: Vec::new(),
        themes: lca_ui::theme::THEMES
            .iter()
            .map(|s| s.to_string())
            .collect(),
        initial_lines: Vec::new(),
        initial_header: (Vec::new(), Vec::new()),
        initial_records: Vec::new(),
        initial_tail_lines: Vec::new(),
        initial_messages: Vec::new(),
        open_resume_picker: false,
        yolo: false,
        early_input: None,
        thinking_visibility: Default::default(),
        codeblock_border: Default::default(),
        plain: true,
        color_depth: lca_tui::engine::colors::ColorDepth::Truecolor,
        invoke_command: Arc::new(|_, _| vec![]),
        slash_commands: Vec::new(),
        dialog_commands: Vec::new(),
        command_completions: Default::default(),
        models: Vec::new(),
        workspace: PathBuf::from("."),
        keybinding_overrides: Default::default(),
        keybinding_error: None,
        render_regions: None,
        tool_cards: None,
        editor_component: None,
        fleet: None,
        ui_events: None,
        ui_host: lca_protocol::ui::SharedUiHost::default(),
        update_notice: None,
        login: None,
        complete_login: None,
        pick_login: None,
        confirm_login_grant: None,
        confirm_switch: None,
        hooks: UiHooks::default(),
        fullscreen: false,
        follow_up_mode: QueueMode::OneAtATime,
    }
}

/// A two-tab host whose display view for the compacted session lost the plan
/// records while the audit view still has them; every persisted plan change is
/// counted so the row can prove hydration writes nothing.
fn compacted_options(written: Arc<Mutex<Vec<PlanPhase>>>) -> UiOptions {
    let mut opts = base_options();
    let minted = Arc::new(Mutex::new(3u32));
    let next = minted.clone();
    opts.hooks.new_session = Some(Arc::new(move || {
        let mut n = next.lock().unwrap_or_else(|p| p.into_inner());
        let id = format!("s{}", *n);
        *n += 1;
        Some(id)
    }));
    opts.hooks.switch_session = Some(Arc::new(|id: &str| {
        Some(vec![Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("history of {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    opts.hooks.resume_plan_mode = Some(Arc::new(move |id: &str| {
        if id == "s1" {
            audit_snapshot()
        } else {
            PlanSnapshot::default()
        }
    }));
    opts.hooks.persist_plan_mode = Some(Arc::new(move |change| {
        written
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(change.phase());
        Ok(())
    }));
    opts.hooks.session_list = Some(Arc::new(|_: ResumeScope| {
        ["s1", "s2", "s3", "s4"]
            .into_iter()
            .map(|id| SessionEntry {
                id: id.to_string(),
                title: format!("title {id}"),
                messages: 1,
                age: "now".to_string(),
                labels: Vec::new(),
                modified_ms: 0,
                parent: None,
                project: None,
            })
            .collect()
    }));
    opts.hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
    opts
}

// Verifies: gh #666 - the compacted plan snapshot (phase, plan rows, choice)
// survives a tab switch A -> B -> A and a close-tab landing, stays idempotent
// across repeated switches, and appends no plan-mode record.
#[test]
fn a_compacted_plan_mode_session_keeps_its_plan_state_across_a_tab_switch() {
    let written = Arc::new(Mutex::new(Vec::new()));
    let mut chat = Chat::new(
        compacted_options(written.clone()),
        Arc::new(KeybindingsManager::new()),
    );
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot(),
        audit_snapshot(),
        "startup restores the audit snapshot (the control path)"
    );

    // A -> B: the other tab has no plan, so the shared mode goes off.
    chat.handle_key("\x14");
    assert_eq!(chat.active_tab_index(), 1);
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot(),
        PlanSnapshot::default(),
        "the other tab is Off"
    );

    // B -> A: entering the compacted tab restores the audit snapshot.
    chat.handle_key("\x1b1");
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot(),
        audit_snapshot(),
        "switching back restores phase, plan rows and choice"
    );
    let frame = lca_tui::engine::text::strip_terminal_sequences(&chat.rendered_frame());
    assert!(
        frame.contains("[plan: 1/3]"),
        "the badge is back: {frame:?}"
    );
    assert!(frame.contains("✓ Inspect the repository"), "{frame:?}");
    assert!(frame.contains("• Change the file"), "{frame:?}");
    assert!(frame.contains("○ Run the check"), "{frame:?}");

    // Idempotent: switching away and back twice keeps the same snapshot.
    chat.handle_key("\x1b2");
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot(),
        PlanSnapshot::default()
    );
    chat.handle_key("\x1b1");
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot(),
        audit_snapshot()
    );

    // Close-tab landing: open a fresh tab from the compacted one and close it,
    // which lands back on the compacted tab through `enter_tab_session`.
    chat.handle_key("\x14");
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot(),
        PlanSnapshot::default()
    );
    chat.handle_key("\x17");
    assert_eq!(chat.active_tab_index(), 0);
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot(),
        audit_snapshot(),
        "closing the active tab restores the landed tab's audit snapshot"
    );

    assert!(
        written.lock().unwrap_or_else(|p| p.into_inner()).is_empty(),
        "hydration appends no plan-mode record"
    );
}

// Verifies: gh #666 - a never-compacted session keeps its display-derived
// snapshot (no regression for forks/branch jumps before the toggle), and a
// session with no plan stays Off across tab switches.
#[test]
fn an_uncompacted_tab_switch_keeps_its_display_derived_plan() {
    let mut opts = base_options();
    let minted = Arc::new(Mutex::new(2u32));
    let next = minted.clone();
    opts.hooks.new_session = Some(Arc::new(move || {
        let mut n = next.lock().unwrap_or_else(|p| p.into_inner());
        let id = format!("s{}", *n);
        *n += 1;
        Some(id)
    }));
    opts.hooks.switch_session = Some(Arc::new(|id: &str| {
        let mut records = vec![Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("history of {id}"),
            attachments: Vec::new(),
            queue: None,
        }];
        if id == "s1" {
            records.push(Record::Custom {
                v: lca_protocol::FORMAT_VERSION,
                ts: 2,
                id: "plan-mode".to_string(),
                parent: None,
                custom_type: lca_protocol::plan::PLAN_MODE_RECORD.to_string(),
                data: lca_protocol::plan::PlanModeChange::Toggle(true).record_data(),
            });
            records.push(Record::Assistant {
                v: lca_protocol::FORMAT_VERSION,
                ts: 3,
                id: "a1".to_string(),
                parent: None,
                content: vec![lca_protocol::ContentBlock::Text {
                    text: "Plan:\n1. one\n2. two".to_string(),
                }],
                reasoning: None,
                reasoning_signature: None,
                provider_thinking_level: None,
                model: None,
                provider: None,
                usage: None,
            });
        }
        Some(records)
    }));
    opts.hooks.resume_plan_mode = Some(Arc::new(|id: &str| {
        let records = opts_records(id);
        lca_protocol::plan::snapshot_from_records(&records)
    }));
    opts.hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot(),
        PlanSnapshot::default(),
        "the fresh tab has no plan"
    );
    chat.handle_key("\x1b1");
    let snapshot = chat.world.options.hooks.plan_mode.snapshot();
    assert_eq!(snapshot.phase, PlanPhase::Planning);
    assert_eq!(snapshot.progress(), Some((0, 2)));
}

/// The display records the uncompacted host replays, shared by its switch and
/// audit hooks.
fn opts_records(id: &str) -> Vec<Record> {
    let mut records = vec![Record::User {
        v: lca_protocol::FORMAT_VERSION,
        ts: 1,
        id: format!("{id}-u"),
        parent: None,
        content: format!("history of {id}"),
        attachments: Vec::new(),
        queue: None,
    }];
    if id == "s1" {
        records.push(Record::Custom {
            v: lca_protocol::FORMAT_VERSION,
            ts: 2,
            id: "plan-mode".to_string(),
            parent: None,
            custom_type: lca_protocol::plan::PLAN_MODE_RECORD.to_string(),
            data: lca_protocol::plan::PlanModeChange::Toggle(true).record_data(),
        });
        records.push(Record::Assistant {
            v: lca_protocol::FORMAT_VERSION,
            ts: 3,
            id: "a1".to_string(),
            parent: None,
            content: vec![lca_protocol::ContentBlock::Text {
                text: "Plan:\n1. one\n2. two".to_string(),
            }],
            reasoning: None,
            reasoning_signature: None,
            provider_thinking_level: None,
            model: None,
            provider: None,
            usage: None,
        });
    }
    records
}
