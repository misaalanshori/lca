//! Gh #388 gap 3: Escape/Ctrl+D/history precedence rows.
//!
//! Split from `chat_tests.rs` at gate 11's ceiling. The editor-level
//! `Dismissed` row lives in `chat_tests.rs`; these rows pin the full ladder
//! from the interface side, including the Ctrl+D exit/delete split.

use super::tests_support::{chat as fresh_chat, options};
use super::*;

// Verifies: gh #388 - with the autocomplete popup open, Escape closes the popup
// first and only a second Escape interrupts; Ctrl+D deletes forward on non-empty
// input and exits only when the editor is empty.
#[test]
fn escape_closes_the_popup_before_interrupting_and_ctrl_d_deletes_forward_unless_empty() {
    let mut chat = fresh_chat();
    chat.turn_running = true;
    for c in "/mo".chars() {
        chat.handle_key(&c.to_string());
    }
    assert!(chat.editor.suggestions().is_some(), "the popup is open");
    assert_eq!(
        chat.handle_key("\x1b"),
        Action::Continue,
        "the first Escape belongs to the popup"
    );
    assert!(chat.editor.suggestions().is_none(), "the popup closed");
    assert_eq!(
        chat.handle_key("\x1b"),
        Action::CancelTurn,
        "the second Escape interrupts"
    );

    // Ctrl+D with text present: delete-forward, never exit.
    let mut typed = fresh_chat();
    typed.editor.set_text("ab");
    let moved = typed.editor.handle_key("\x1b[D");
    assert!(matches!(
        moved,
        lca_tui::widgets::editor::EditorEvent::Changed
    ));
    assert_eq!(
        typed.handle_key("\x04"),
        Action::Continue,
        "Ctrl+D with text never exits"
    );
    assert_eq!(typed.editor.text(), "a", "it deletes the character forward");

    // Even at end-of-line with non-empty input it is not an exit.
    assert_eq!(typed.handle_key("\x04"), Action::Continue);
    assert_eq!(typed.editor.text(), "a", "nothing forward to delete");

    // Empty editor: Ctrl+D exits.
    let mut empty = fresh_chat();
    assert_eq!(empty.handle_key("\x04"), Action::Exit);
}

// Verifies: gh #388 - a user's explicit history binding wins over the app-level
// binding while the editor has the focus (pi's `custom-editor.ts` rule).
#[test]
fn a_users_history_binding_wins_while_the_editor_is_focused() {
    use std::collections::BTreeMap;
    let mut overrides = BTreeMap::new();
    overrides.insert(
        "tui.editor.historyPrevious".to_string(),
        vec!["ctrl+p".to_string()],
    );
    let mut chat = Chat::new(
        options(),
        Arc::new(KeybindingsManager::with_user_bindings(overrides)),
    );
    chat.turn_running = true;
    chat.editor.set_text("first prompt");
    chat.handle_key("\r");
    chat.take_submitted();
    chat.editor.set_text("draft");

    assert_eq!(chat.handle_key("\x10"), Action::Continue);
    assert_eq!(chat.editor.text(), "first prompt");
    assert!(
        !chat
            .last_notice()
            .unwrap_or_default()
            .contains("model cycling"),
        "the app model-cycle did not run: {:?}",
        chat.last_notice()
    );
}

// Verifies: gh #380 - Enter on a no-op completion still submits (never a
// dead key), and Escape during a streaming turn dismisses only the popup.
#[test]
fn enter_that_changed_nothing_still_submits_and_escape_dismisses_the_popup_without_interrupting() {
    use lca_tui::widgets::autocomplete::{AutocompleteItem, Origin, Suggestions};
    let mut chat = fresh_chat();
    chat.editor.set_text("plain");
    chat.editor.set_suggestions(Suggestions {
        items: vec![AutocompleteItem {
            value: "plain".into(),
            label: "plain".into(),
            description: None,
            origin: Origin::Builtin,
            dim: false,
        }],
        prefix: "plain".into(),
        file_completion: false,
    });
    let event = chat.editor.handle_key("\r");
    assert!(
        matches!(event, lca_tui::widgets::editor::EditorEvent::Submitted(ref text) if text == "plain"),
        "Enter still submits when the acceptance changed nothing: {event:?}"
    );

    let mut streaming = fresh_chat();
    streaming.turn_running = true;
    for c in "/mo".chars() {
        streaming.handle_key(&c.to_string());
    }
    assert!(
        streaming.editor.suggestions().is_some(),
        "the popup is open"
    );
    assert_eq!(
        streaming.handle_key("\x1b"),
        Action::Continue,
        "Escape dismisses the popup"
    );
    assert!(streaming.editor.suggestions().is_none(), "the popup closed");
    assert!(
        streaming.turn_running,
        "the streaming turn was not interrupted by popup dismissal"
    );
}
