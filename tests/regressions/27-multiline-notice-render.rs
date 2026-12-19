//! Driving the P6 interaction pack: a multi-line notice (from `/help`,
//! `/hotkeys`, or a command's block output) was pushed as one line string
//! containing embedded newlines. The renderer writes each line string
//! verbatim, so the embedded `\n` reached the terminal and corrupted the
//! screen. Every rendered line must be one visual line.
//!
//! Verifies: FR-UI-2.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::CommandEffect;
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::text::strip_terminal_sequences;
use lca_ui::{Chat, UiHooks, UiOptions};

fn chat() -> Chat {
    Chat::new(
        UiOptions {
            prompt_slot: Default::default(),
            dialog_slot: Default::default(),
            pending_models: None,
            model_label: Arc::new(Mutex::new("p/m".into())),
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
            invoke_command: Arc::new(|_, _| vec![CommandEffect::None]),
            slash_commands: vec!["/help".into(), "/hotkeys".into()],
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
            fullscreen: true,
            follow_up_mode: lca_protocol::QueueMode::OneAtATime,
        },
        Arc::new(KeybindingsManager::new()),
    )
}

#[test]
fn a_multiline_notice_renders_one_visual_line_per_line() {
    let mut chat = chat();
    chat.say("first line\nsecond line\nthird line");
    let lines = chat.render(60);
    assert!(
        lines.iter().all(|l| !l.contains('\n')),
        "a rendered line embedded a newline: {lines:?}"
    );
    let text = lines
        .iter()
        .map(|l| strip_terminal_sequences(l))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("first line"), "{text}");
    assert!(text.contains("second line"), "{text}");
    assert!(text.contains("third line"), "{text}");
}

#[test]
fn hotkeys_renders_without_embedded_newlines() {
    let mut chat = chat();
    for c in "/hotkeys".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let lines = chat.render(80);
    assert!(lines.iter().all(|l| !l.contains('\n')), "{lines:?}");
    let text = lines
        .iter()
        .map(|l| strip_terminal_sequences(l))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("keys:"), "{text}");
}
