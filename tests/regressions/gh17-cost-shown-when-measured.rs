//! GitHub issue #17 (open): "pi shows $0.000 unconditionally" - LCA hides
//! a zero cost (FR-UI-19's old reading), so a free model reads the same
//! as "no usage yet".
//!
//! Decision (composer-polish brief): show the cost once usage has been
//! measured - a measured `$0.0000` (a free model) is informative; silence
//! before any usage is noise and stays.
//!
//! Verifies: FR-UI-20 (the status area shows the session cost).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::text::strip_terminal_sequences;
use lca_ui::{Chat, UiOptions};

fn chat() -> Chat {
    Chat::new(
        UiOptions {
            prompt_slot: Default::default(),
            dialog_slot: Default::default(),
            pending_models: None,
            model_label: Arc::new(Mutex::new("openai-compatible/m".to_string())),
            context_window: Arc::new(std::sync::Mutex::new(0)),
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
            invoke_command: Arc::new(|_, _| vec![lca_protocol::CommandEffect::None]),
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
            hooks: lca_ui::UiHooks::default(),
            fullscreen: true,
            follow_up_mode: lca_protocol::QueueMode::OneAtATime,
        },
        Arc::new(KeybindingsManager::new()),
    )
}

fn frame(chat: &mut Chat) -> String {
    chat.viewport(100, 30, 0)
        .iter()
        .map(|l| strip_terminal_sequences(l))
        .collect::<Vec<_>>()
        .join("\n")
}

// The policy: before any usage, the footer carries no cost segment -
// silence, not a zero.
#[test]
fn the_footer_hides_the_cost_before_any_usage() {
    let text = frame(&mut chat());
    assert!(
        !text.contains('$'),
        "no cost segment before the first usage-bearing turn:\n{text}"
    );
}

// A measured zero cost (a free model) is informative, so it shows.
//
// SANCTIONED CHANGE (gh #327): this row used to reach the footer totals
// through `on_turn_event(TurnEvent::Usage(..))`. Since gh #327 the stream
// handler feeds only the live display, and the session totals (which the
// footer renders) fold once per turn from core's authoritative outcome. So
// the row now folds through `fold_turn_usage`, which is the path a real
// turn takes — the policy it pins (a measured zero is shown, not hidden) is
// unchanged.
#[test]
fn a_measured_zero_cost_is_shown() {
    let mut chat = chat();
    chat.fold_turn_usage(&lca_protocol::Usage {
        input: 100,
        output: 10,
        ..Default::default()
    });
    let text = frame(&mut chat);
    assert!(
        text.contains("$0.0000"),
        "a free model's measured zero cost reads as measured, not missing:\n{text}"
    );
}

// A real cost is unchanged by the policy.
//
// SANCTIONED CHANGE (gh #327): same reason as the row above — the footer
// totals are fed by the per-turn fold now, not by the stream handler. The
// assertion (a priced turn renders `$0.0123`) is untouched.
#[test]
fn a_real_cost_is_shown_as_before() {
    let mut chat = chat();
    chat.fold_turn_usage(&lca_protocol::Usage {
        input: 100,
        output: 10,
        cost: 0.0123,
        ..Default::default()
    });
    let text = frame(&mut chat);
    assert!(
        text.contains("$0.0123"),
        "a priced turn keeps its cost:\n{text}"
    );
}
