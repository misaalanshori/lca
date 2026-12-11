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
        modal_editor: None,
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
        modal_editor: None,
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
        modal_editor: None,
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
        modal_editor: None,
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

// Verifies: gh #407 §4.2 - **the badge is in the bottom rule's tail**, and it is
// the accent role (not frame grey), so a reader sees the mode at a glance
// without the modal spending a row on it. pi's `modal-editor.ts` writes the label
// into its last rendered line; LCA writes it into the rule *inside* the corner,
// because an overwritten corner leaves the frame visibly open.
#[test]
fn a_modal_editor_shows_its_mode_in_the_border() {
    use crate::theme::Role;
    let mut chat = chat();
    let (respond, _response) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(crate::state::DialogModal {
        exchange: crate::state::DialogExchange {
            dialog: lca_protocol::UiDialog::Editor {
                title: "Edit".into(),
                prefill: Some("line one".into()),
            },
            respond,
        },
        query: String::new(),
        matches: Vec::new(),
        selected: 0,
        input: String::new(),
        questionnaire: None,
        modal_editor: Some(crate::chat_modal_editor::ModalEditor::new(
            chat.keybindings.clone(),
            Some("line one"),
        )),
    });
    // A coloured theme on purpose: the SGR half of this row is about the badge's
    // role reaching the terminal, and a plain theme emits none at all.
    chat.theme = crate::theme::Theme::colored();
    let mut viewport = vec![" ".repeat(100); 30];
    chat.compose_modals(&mut viewport, 100, 30);
    let raw: String = viewport.join("\n");
    let rows = strip(&viewport);

    // The rows: the mode is named on the last framed row, which is the bottom
    // rule - not a body row of its own.
    let badge_row = rows
        .iter()
        .find(|row| row.contains(" INSERT "))
        .unwrap_or_else(|| panic!("the badge is painted: {rows:#?}"));
    assert!(
        badge_row.contains('╰') && badge_row.contains('╯'),
        "the badge rides the closed bottom rule: {badge_row:?}"
    );
    let last_framed = rows
        .iter()
        .rposition(|row| row.contains('╰'))
        .expect("a bottom rule");
    assert!(
        rows[last_framed].contains(" INSERT "),
        "the badge is on the rule that closes the box, not above it: {rows:#?}"
    );

    // The raw SGR: the label carries the accent role, so it is a state indicator
    // and not part of the border. The claim is asserted against the theme's own
    // emitter, so it holds whatever the palette says today.
    assert!(
        raw.contains(&chat.theme.role(Role::Accent)(" INSERT ")),
        "the accent role reaches the frame: {raw:?}"
    );
    // And it is *not* in the frame's role: the raw row is what tells them apart,
    // since a stripped row is colourless by definition.
    assert!(
        !raw.contains(&chat.theme.role(Role::Border)(" INSERT ")),
        "the label is the accent role, not the border's: {raw:?}"
    );
}

// Verifies: gh #407 §4.2 - **an ordinary editor shows no badge**. The composer
// and every other dialog keep the frame they had: the badge belongs to the modal
// editor's mode, and a frame that says `INSERT` about something with no modes
// would be a lie the user has to learn to ignore.
#[test]
fn an_ordinary_editor_shows_no_badge() {
    // A confirm dialog - a host modal with no editor in it.
    let mut chat = chat();
    let (respond, _response) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(crate::state::DialogModal {
        exchange: crate::state::DialogExchange {
            dialog: lca_protocol::UiDialog::Confirm {
                title: "go?".into(),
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
    let mut viewport = vec![" ".repeat(100); 30];
    chat.compose_modals(&mut viewport, 100, 30);
    let text = strip(&viewport).join("\n");
    assert!(
        !text.contains(" INSERT ") && !text.contains(" NORMAL "),
        "a modal with no modes names none: {text}"
    );
}

// Verifies: gh #407 §4.2 - **`Escape` outside a mode still closes in one key.**
// The inverse of the two-stage rule, and the reason the stage has to be state:
// a dialog with no mode has nothing to leave, so taxing it a second press would
// be the "modal that takes two Escapes when the user wants out" failure.
#[test]
fn escape_outside_a_mode_still_closes_in_one_key() {
    use lca_protocol::DialogAnswer;
    for dialog in [
        lca_protocol::UiDialog::Confirm {
            title: "t".into(),
            message: "m".into(),
        },
        lca_protocol::UiDialog::Select {
            title: "t".into(),
            options: vec!["a".into()],
        },
        lca_protocol::UiDialog::Input {
            label: "l".into(),
            placeholder: None,
        },
        lca_protocol::UiDialog::Questionnaire {
            title: "t".into(),
            questions: vec![lca_protocol::UiQuestion {
                header: "h".into(),
                prompt: "p".into(),
                options: Vec::new(),
                multiple: false,
            }],
        },
    ] {
        let mut chat = chat();
        let (respond, response) = std::sync::mpsc::sync_channel(1);
        let matches = match &dialog {
            lca_protocol::UiDialog::Select { options, .. } => (0..options.len()).collect(),
            _ => Vec::new(),
        };
        let questionnaire = match &dialog {
            lca_protocol::UiDialog::Questionnaire { questions, .. } => {
                Some(crate::chat_questionnaire::Questionnaire::new(questions))
            }
            _ => None,
        };
        chat.world.overlays.set(crate::state::DialogModal {
            exchange: crate::state::DialogExchange { dialog, respond },
            query: String::new(),
            matches,
            selected: 0,
            input: String::new(),
            questionnaire,
            modal_editor: None,
        });
        chat.handle_key("\x1b");
        let answer = response.try_recv().expect("one Escape answers this dialog");
        assert_ne!(
            answer,
            DialogAnswer::Notify,
            "a dismissal is an answer, not a notice"
        );
        assert!(
            !chat.world.overlays.has::<DialogModal>(),
            "one Escape closed it"
        );
    }
}

// Verifies: gh #407 §4.2 - the **fence**, structurally. The modal editor is
// constructed in exactly one place - the dialog drain, which only the interface
// loop drives - so a headless frontend answers the `editor` intent through the
// dialog contract and never builds one. The behavioural half (a headless run
// paints no badge) is a `lca-cli` row, where a real process can be watched.
#[test]
fn a_headless_host_never_mounts_a_modal_editor() {
    let mut mounts = 0;
    for source in [
        include_str!("dialogs.rs"),
        include_str!("chat_host_dialog.rs"),
        include_str!("chat_modal_editor.rs"),
        include_str!("run_turns.rs"),
    ] {
        mounts += source.matches("ModalEditor::new").count();
    }
    assert_eq!(
        mounts, 1,
        "one constructor call site, in the drain that only the interface runs"
    );
    assert!(
        include_str!("dialogs.rs").contains("ModalEditor::new"),
        "and it is the drain"
    );
}

// Verifies: gh #407 §4.4 - **a notice never replaces an open question.**
//
// §4.4 routes `notify` to feedback that cannot steal the question, and the drain is
// where that is decided: while a host dialog (or a permission prompt) is up, the
// notice is not consumed at all - it waits in the channel, so it can neither open
// chrome over the question, take a keystroke from it, nor push it off the stack.
// The transcript is where it lands once the question is answered, which is the
// ordering the brief calls fine.
//
// The other half is the stack: a notice is not a surface, so `top_overlay` is
// still the dialog and the dialog still answers while the notice is queued.
#[test]
fn a_notice_never_replaces_an_open_dialog() {
    use lca_protocol::{DialogAnswer, UiDialog};
    let mut chat = chat();
    let (respond, response) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(crate::state::DialogModal {
        exchange: crate::state::DialogExchange {
            dialog: UiDialog::Confirm {
                title: "Deploy".into(),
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
    // A notice arrives behind the question, on the same channel every question uses.
    let (notice_tx, notice_rx) = std::sync::mpsc::sync_channel(1);
    let (notice_respond, _notice_answer) = std::sync::mpsc::sync_channel(1);
    notice_tx
        .send(crate::state::DialogExchange {
            dialog: UiDialog::Notify {
                message: "skills reloaded".into(),
                level: "info".into(),
            },
            respond: notice_respond,
        })
        .expect("queued");

    assert!(
        !crate::dialogs::drain_dialog(&mut chat, &notice_rx),
        "the drain leaves the notice in the channel while a question is up"
    );
    assert_eq!(
        chat.top_overlay(),
        Some(crate::overlays::OverlayKind::Dialog),
        "the question is still the surface on screen and the one that takes keys"
    );
    assert!(chat.toasts.is_empty(), "and no toast was raised over it");
    assert_eq!(
        chat.last_notice(),
        None,
        "nothing was written into the transcript behind it either"
    );

    // The question still answers: the notice took nothing from it.
    chat.handle_key("y");
    assert_eq!(response.try_recv().ok(), Some(DialogAnswer::Confirm(true)));

    // With the question gone the queued notice is drained, as feedback - still not
    // as a surface, because a notice is not a question.
    assert!(
        crate::dialogs::drain_dialog(&mut chat, &notice_rx),
        "the queued notice is consumed once nothing is asking"
    );
    assert_eq!(
        chat.last_notice().as_deref(),
        Some("skills reloaded"),
        "it lands where the reader can find it again"
    );
    assert_eq!(
        chat.top_overlay(),
        None,
        "and it raises no surface of its own"
    );
}
