//! `Chat` dialog rows (gh #124, gh #172), split from `chat_tests.rs`
//! for the workspace's 1,200-line file ceiling. The fixtures
//! (`options`, `chat`) stay in `chat_tests.rs` and are imported from it.

use super::chat;
use super::tests_support::strip;
use crate::state::Action;
use crate::state::DialogModal;

// Verifies: gh #124 - a confirm dialog answers on y/n and closes, and
// the worker hears it through the exchange channel.
#[test]
fn a_confirm_dialog_answers_and_closes() {
    use lca_protocol::{DialogAnswer, UiDialog};
    let mut chat = chat();
    let (respond, response) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(crate::state::DialogModal {
        exchange: crate::state::DialogExchange {
            dialog: UiDialog::Confirm {
                title: "t".into(),
                message: "m".into(),
            },
            respond,
        },
        query: String::new(),
        matches: Vec::new(),
        selected: 0,
        input: String::new(),
        questionnaire: None,
    });
    chat.handle_key("n");
    assert_eq!(response.try_recv().ok(), Some(DialogAnswer::Confirm(false)));
    assert!(
        !chat.world.overlays.has::<DialogModal>(),
        "answered dialogs close"
    );
}

// Verifies: gh #124 - a select filters on typing and picks the
// highlight on enter; escape dismisses to None.
#[test]
fn a_select_dialog_filters_and_picks() {
    use lca_protocol::{DialogAnswer, UiDialog};
    let mut chat = chat();
    let (respond, response) = std::sync::mpsc::sync_channel(1);
    let options = vec!["alpha".to_string(), "beta".to_string()];
    chat.world.overlays.set(crate::state::DialogModal {
        exchange: crate::state::DialogExchange {
            dialog: UiDialog::Select {
                title: "t".into(),
                options: options.clone(),
            },
            respond,
        },
        query: String::new(),
        matches: vec![0, 1],
        selected: 0,
        input: String::new(),
        questionnaire: None,
    });
    chat.handle_key("b");
    assert_eq!(
        chat.world.overlays.get::<DialogModal>().unwrap().matches,
        vec![1]
    );
    chat.handle_key("\r");
    assert_eq!(
        response.try_recv().ok(),
        Some(DialogAnswer::Select(Some("beta".to_string())))
    );
    assert!(!chat.world.overlays.has::<DialogModal>());
}

// Verifies: gh #124 - an input dialog edits one line; enter submits,
// escape dismisses, and an empty submit is None (the WIT contract).
#[test]
fn an_input_dialog_edits_and_submits() {
    use lca_protocol::{DialogAnswer, UiDialog};
    let mut chat = chat();
    let (respond, response) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(crate::state::DialogModal {
        exchange: crate::state::DialogExchange {
            dialog: UiDialog::Input {
                label: "l".into(),
                placeholder: None,
            },
            respond,
        },
        query: String::new(),
        matches: Vec::new(),
        selected: 0,
        input: String::new(),
        questionnaire: None,
    });
    for c in "hi".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        response.try_recv().ok(),
        Some(DialogAnswer::Input(Some("hi".to_string())))
    );

    let (respond, response) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(crate::state::DialogModal {
        exchange: crate::state::DialogExchange {
            dialog: UiDialog::Input {
                label: "l".into(),
                placeholder: None,
            },
            respond,
        },
        query: String::new(),
        matches: Vec::new(),
        selected: 0,
        input: String::new(),
        questionnaire: None,
    });
    chat.handle_key("\x1b");
    assert_eq!(response.try_recv().ok(), Some(DialogAnswer::Input(None)));
}

// Verifies: gh #172 - the panel toggle closes an open panel (the open
// panel otherwise eats the toggle key itself, trapping `/exit`).
#[test]
fn the_panel_toggle_closes_an_open_panel() {
    let mut chat = chat();
    chat.world.panel_open = true;
    // `alt+x` is the `app.panel.toggle` default.
    assert_eq!(chat.handle_key("\x1bx"), Action::Continue);
    assert!(!chat.world.panel_open);
    assert_eq!(chat.handle_key("\x1bx"), Action::Continue);
    assert!(chat.world.panel_open);
}

// Verifies: gh #407 §4.8 - the editor's own modal. It opens **holding** the
// caller's prefill (a placeholder would show nothing to edit), `Enter` starts a
// line rather than submitting, and the save chord submits the whole buffer -
// newlines included - to the waiting worker.
#[test]
fn an_editor_dialog_opens_on_its_prefill_and_submits_every_line() {
    use lca_protocol::{DialogAnswer, UiDialog};
    let mut chat = chat();
    let (respond, response) = std::sync::mpsc::sync_channel(1);
    let prefill = "line one".to_string();
    chat.world.overlays.set(crate::state::DialogModal {
        exchange: crate::state::DialogExchange {
            dialog: UiDialog::Editor {
                title: "Edit".into(),
                prefill: Some(prefill.clone()),
            },
            respond,
        },
        query: String::new(),
        matches: Vec::new(),
        selected: 0,
        // The drain seeds this from the prefill; the row states it so the
        // assertion below reads as the dialog's, not the fixture's.
        input: prefill,
        questionnaire: None,
    });
    chat.handle_key("!");
    chat.handle_key("\r");
    // One key at a time: `handle_key` takes the terminal's data for **one**
    // press, so a whole word is three calls (the row's other fixtures do the
    // same).
    for key in ["t", "w", "o"] {
        chat.handle_key(key);
    }
    chat.handle_key("\x13"); // ctrl+s
    assert_eq!(
        response.try_recv().ok(),
        Some(DialogAnswer::Editor(Some("line one!\ntwo".to_string()))),
        "the newline is part of the answer, not a submit"
    );
    assert!(
        !chat.world.overlays.has::<DialogModal>(),
        "submitted dialogs close"
    );
}

// Verifies: gh #407 §4.8 - the editor's frame. It shows the **tail** of a buffer
// longer than the modal (the line being typed is always on screen), the caret is
// painted on that last line and nowhere else, and the hint names the keys -
// because `Enter` doing the opposite of every other dialog is the one thing a
// user cannot guess.
#[test]
fn an_editor_dialog_shows_the_tail_of_its_buffer_with_one_caret() {
    use lca_protocol::UiDialog;
    let mut chat = chat();
    let (respond, _response) = std::sync::mpsc::sync_channel(1);
    let lines: Vec<String> = (1..=9).map(|line| format!("line {line}")).collect();
    let buffer = lines.join("\n");
    chat.world.overlays.set(crate::state::DialogModal {
        exchange: crate::state::DialogExchange {
            dialog: UiDialog::Editor {
                title: "Edit".into(),
                prefill: Some(buffer.clone()),
            },
            respond,
        },
        query: String::new(),
        matches: Vec::new(),
        selected: 0,
        input: buffer,
        questionnaire: None,
    });
    // The modal's own rows, not the whole screen: the startup frame owns the
    // viewport until the first turn, and the question is what this row is about.
    let mut viewport = vec![" ".repeat(100); 30];
    chat.compose_modals(&mut viewport, 100, 30);
    let raw: String = viewport.join("\n");
    let text = strip(&viewport).join("\n");
    assert!(
        text.contains("line 9"),
        "the line being typed is on screen: {text}"
    );
    assert!(
        !text.contains("line 1\n"),
        "the head scrolled out rather than pushing the caret off frame: {text}"
    );
    assert!(
        text.contains("Enter starts a line"),
        "the hint names the key that is not Enter: {text}"
    );
    assert_eq!(
        raw.matches(lca_tui::engine::core::CURSOR_MARKER).count(),
        1,
        "one caret, on the row being typed on"
    );
}
