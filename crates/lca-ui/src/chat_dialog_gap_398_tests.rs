//! Gh #398 gaps 3 and 5: inspect keys while a modal holds focus, dialog text
//! re-colouring on theme changes, and the modal editor's external-editor path.
//!
//! Each row drives the real `Chat` or `ModalEditor`; no stand-in renderer.

use crate::chat::Chat;
use crate::chat::tests_support::{chat, options};
use crate::state::{Action, DialogExchange, DialogModal, PermissionModal};
use lca_protocol::UiDialog;
use lca_tui::engine::keybindings::KeybindingsManager;
use std::sync::Arc;

fn strip(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .map(|line| lca_tui::engine::text::strip_terminal_sequences(line))
        .collect()
}

fn collapsed_card_chat() -> Chat {
    let mut chat = chat();
    chat.transcript.start_tool("read", r#"{"path":"a.rs"}"#);
    chat.transcript.finish_tool(
        crate::transcript::ToolStatus::Ok,
        Some("line one\nline two\nline three".into()),
    );
    chat
}

fn confirm_dialog_open(chat: &mut Chat) {
    let (respond, _rx) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(DialogModal {
        exchange: DialogExchange {
            dialog: UiDialog::Confirm {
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
}

// Verifies: gh #398 acceptance 3 - `Ctrl+O` expands the transcript card while a
// permission, question or extension confirm modal holds the keyboard, without
// cancelling the modal, yielding focus, or leaving the permission countdown
// running while the user reads.
#[test]
fn expand_keys_reach_transcript_cards_while_a_confirm_modal_holds_focus() {
    for kind in ["permission", "question", "extension"] {
        let mut chat = collapsed_card_chat();
        match kind {
            "permission" => {
                chat.world.show_permission("rm -rf /tmp/x".into());
                if let Some(modal) = chat.world.overlays.get_mut::<PermissionModal>() {
                    modal.remaining_auto_approve = Some(std::time::Duration::from_secs(30));
                    modal.countdown_seen = Some(std::time::Instant::now());
                }
            }
            "question" => confirm_dialog_open(&mut chat),
            _ => {
                chat.world.overlays.set(crate::overlays::ExtensionModal);
            }
        }
        let focus_before = chat.keyboard_owner();
        assert!(
            !chat.transcript.tools_expanded(),
            "{kind}: starts collapsed"
        );
        assert_eq!(
            chat.handle_key("\x0f"),
            Action::Continue,
            "{kind}: Ctrl+O is consumed"
        );
        assert!(chat.transcript.tools_expanded(), "{kind}: the card toggled");
        assert_eq!(
            chat.keyboard_owner(),
            focus_before,
            "{kind}: focus did not move"
        );
        match kind {
            "permission" => {
                let modal = chat
                    .world
                    .overlays
                    .get::<PermissionModal>()
                    .expect("the permission question stays open");
                assert_eq!(modal.action, "rm -rf /tmp/x");
                assert!(
                    modal.remaining_auto_approve.is_none() && modal.countdown_seen.is_none(),
                    "any key stands the countdown down (FR-UI-18)"
                );
            }
            "question" => assert!(chat.world.overlays.has::<DialogModal>()),
            _ => assert!(chat.world.overlays.has::<crate::overlays::ExtensionModal>()),
        }
        // The rendered frame shows the expanded row beneath the still-open box.
        let frame = strip(&chat.viewport(90, 50, 0)).join("\n");
        assert!(
            frame.contains("line two"),
            "{kind}: expanded output is painted: {frame}"
        );
    }
}

// Verifies: gh #398 gap 3's other inspect key - `app.thinking.toggle` also
// reaches the transcript while a modal owns the keyboard, and cannot mutate
// the modal.
#[test]
fn the_thinking_toggle_also_reaches_the_transcript_under_a_modal() {
    let mut chat = chat();
    chat.transcript.begin_assistant();
    chat.transcript.append_reasoning("one\ntwo\nthree\nfour");
    chat.transcript.append_text("the answer");
    chat.transcript.finish_assistant();
    chat.world.show_permission("rm -rf /tmp/x".into());
    let before = strip(&chat.transcript.render(60, &crate::theme::Theme::plain())).join("\n");
    assert!(before.contains("+1 lines"), "{before}");
    assert_eq!(chat.handle_key("\x1bt"), Action::Continue);
    let after = strip(&chat.transcript.render(60, &crate::theme::Theme::plain())).join("\n");
    assert!(after.contains("four"), "the thinking run expanded: {after}");
    assert!(chat.world.overlays.has::<PermissionModal>());
}

fn themed_chat(theme: &str) -> Chat {
    let mut opts = options();
    opts.plain = false;
    opts.theme = theme.to_string();
    Chat::new(opts, Arc::new(KeybindingsManager::new()))
}

fn open_waiting(chat: &mut Chat) {
    chat.apply_login_next(crate::state::LoginNext::Waiting {
        label: "waiting for browser sign-in… (esc cancels)\n\n\
                https://accounts.example.test/auth?client_id=7&scope=email"
            .into(),
    });
    chat.world
        .login_history
        .push(crate::state::LoginHistoryEntry::Answer {
            prompt: "Workspace:".into(),
            value: "acme".into(),
            plain: Some("acme".into()),
        });
}

// Verifies: gh #398 acceptance 5 - dialog text is styled from the live theme
// each frame, so it re-colours on `/theme` and on a palette settle (the system
// theme answering the terminal background) while the visible text is unchanged.
#[test]
fn dialog_text_recolours_on_theme_change_and_palette_settle() {
    let mut chat = themed_chat("dark");
    open_waiting(&mut chat);
    let dark = chat.viewport(90, 30, 0).join("\n");
    let dark_plain = strip(&chat.viewport(90, 30, 0)).join("\n");
    chat.set_theme("light");
    let light = chat.viewport(90, 30, 0).join("\n");
    let light_plain = strip(&chat.viewport(90, 30, 0)).join("\n");
    assert_eq!(
        dark_plain, light_plain,
        "the text is identical across themes"
    );
    assert_ne!(dark, light, "the painted ANSI differs after a theme change");
    assert!(dark.contains("\x1b["), "the dark dialog paints");
    assert!(
        dark.contains("38;2;171;143;245"),
        "dark accent paints the trail/borders: {dark:?}"
    );
    assert!(
        light.contains("38;2;112;43;210"),
        "light accent reclaimed the same rows: {light:?}"
    );
    assert!(
        !light.contains("38;2;171;143;245"),
        "no dark accent survived the switch: {light:?}"
    );

    // Palette settle: the `system` theme rebuilds from the terminal's own
    // reported background; the dialog recolours without being rebuilt.
    let mut settled = themed_chat("system");
    open_waiting(&mut settled);
    let before = settled.viewport(90, 30, 0).join("\n");
    let before_plain = strip(&settled.viewport(90, 30, 0)).join("\n");
    settled.apply_terminal_background(lca_tui::engine::colors::RgbColor {
        r: 250,
        g: 250,
        b: 250,
    });
    let after = settled.viewport(90, 30, 0).join("\n");
    let after_plain = strip(&settled.viewport(90, 30, 0)).join("\n");
    assert_eq!(before_plain, after_plain, "settle keeps the dialog text");
    assert_ne!(before, after, "settle recolours the dialog");
}

fn open_editor_dialog(chat: &mut Chat, prefill: &str) {
    let (respond, _rx) = std::sync::mpsc::sync_channel(1);
    let modal_editor = Some(crate::chat_modal_editor::ModalEditor::new(
        chat.keybindings.clone(),
        Some(prefill),
    ));
    chat.world.overlays.set(DialogModal {
        exchange: DialogExchange {
            dialog: UiDialog::Editor {
                title: "Edit".into(),
                prefill: Some(prefill.into()),
            },
            respond,
        },
        query: String::new(),
        matches: Vec::new(),
        selected: 0,
        input: String::new(),
        questionnaire: None,
        modal_editor,
    });
}

// Verifies: gh #398 acceptance 5 - the extension/dialog multi-line editor
// keeps the full app editor and opens the external editor from its own draft,
// with the live keybinding named in the modal legend; a rebind to pi's
// `ctrl+g` opens on one key.
#[test]
fn a_dialog_modal_editor_offers_the_external_editor_for_its_draft() {
    let mut chat = chat();
    open_editor_dialog(&mut chat, "draft text");
    let legend = strip(&chat.viewport(90, 30, 0)).join("\n");
    assert!(
        legend.contains("ctrl+x then ctrl+e external editor"),
        "the legend names the live chord: {legend}"
    );
    assert_eq!(chat.handle_key("\x18"), Action::Continue, "Ctrl+X arms");
    assert_eq!(
        chat.handle_key("\x05"),
        Action::ExternalEditor,
        "Ctrl+E opens"
    );
    assert!(
        chat.world.overlays.has::<DialogModal>(),
        "the dialog stays open"
    );
    assert_eq!(chat.external_editor_text(), "draft text");
    chat.apply_external_editor_text("edited in editor");
    let frame = strip(&chat.viewport(90, 30, 0)).join("\n");
    assert!(frame.contains("edited in editor"), "{frame}");
    assert!(
        chat.editor.text().is_empty(),
        "the composer buffer was not touched"
    );

    // A single-key rebind (pi's `ctrl+g`) opens directly in both places.
    let kb = Arc::new(KeybindingsManager::with_user_bindings(
        std::collections::BTreeMap::from([(
            "app.editor.external".to_string(),
            vec!["ctrl+g".to_string()],
        )]),
    ));
    let mut rebound = chat_with_keybindings(kb);
    open_editor_dialog(&mut rebound, "draft");
    assert_eq!(rebound.handle_key("\x07"), Action::ExternalEditor);
    assert_eq!(rebound.external_editor_text(), "draft");
    // And from the composer, Ctrl+G is now the single key.
    rebound.world.overlays.clear::<DialogModal>();
    rebound.editor.set_text("prompt");
    assert_eq!(rebound.handle_key("\x07"), Action::ExternalEditor);
    assert_eq!(rebound.external_editor_text(), "prompt");
}

fn chat_with_keybindings(kb: Arc<KeybindingsManager>) -> Chat {
    Chat::new(options(), kb)
}
