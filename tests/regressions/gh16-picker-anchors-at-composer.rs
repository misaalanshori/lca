//! GitHub issue #16 (open): "picker overlays anchor above tall notices
//! instead of above the composer" - with a notice up, pickers stacked
//! above the notice rather than sitting directly above the composer.
//!
//! Decision (composer-polish brief): pickers anchor directly above the
//! composer (pi's bottom-anchored shape), overlaying the notice area
//! when present. One layout rule in the overlay composition; every
//! picker inherits it.
//!
//! gh #234 retired tall dock notices (informational outputs ride the
//! transcript now), so the guard below raises a short notice instead:
//! the anchoring rule is unchanged.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::text::strip_terminal_sequences;
use lca_ui::overlays::ModelPicker;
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
            slash_commands: vec!["/help".into(), "/model".into()],
            dialog_commands: Vec::new(),
            command_completions: Default::default(),
            models: vec![
                lca_ui::ModelRow::from(("alpha".to_string(), "alpha".to_string())),
                lca_ui::ModelRow::from(("beta".to_string(), "beta".to_string())),
            ],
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

// With a notice up, the picker's box sits directly above the
// composer: its bottom border is the row before the editor's first row,
// so the notice area behind it is overlaid, not stacked under.
#[test]
fn the_picker_box_sits_directly_above_the_composer() {
    let mut chat = chat();
    for c in "/nope".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|n| n.contains("unknown command")),
        "the notice is up: {:?}",
        chat.last_notice()
    );
    for c in "/model".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(
        chat.world.overlays.has::<ModelPicker>(),
        "the picker is open"
    );

    let rows: Vec<String> = chat
        .viewport(100, 30, 0)
        .iter()
        .map(|l| strip_terminal_sequences(l))
        .collect();
    assert_eq!(rows.len(), 30, "fullscreen sizes to the viewport");
    // Gh #249: the composer wears a rounded frame now - the picker's
    // own bottom border comes first in the pane, the editor frame's
    // top cap right after it (rposition would land on the editor's
    // own bottom cap instead).
    let bottom = rows
        .iter()
        .position(|l| l.contains('╰'))
        .expect("the picker box bottom border is on screen");
    // Gh #249: the composer wears a rounded frame now - its top cap,
    // not a `>` row, sits directly under the picker box.
    let cap = rows
        .iter()
        .skip(bottom)
        .position(|l| l.contains('╭'))
        .map(|i| i + bottom)
        .expect("the editor frame top cap is on screen");
    assert_eq!(
        bottom + 1,
        cap,
        "the picker sits directly above the composer (box bottom {bottom}, frame cap {cap}):\n{}",
        rows.join("\n")
    );
}
