//! Host-rendered dialog drain (gh #124): one question at a time from
//! the session's dialog channel, split from `run.rs` for the workspace's
//! 1,200-line file ceiling. Behavior unchanged.

use std::sync::mpsc::Receiver;

use crate::chat::Chat;
use crate::chat_commands::{paste_text, printable};
use crate::state::PermissionModal;
use crate::state::{Action, DialogExchange, DialogModal};

/// Drain one dialog exchange into the chat (true when anything changed):
/// a notification notices and answers without chrome, anything else opens
/// the modal - only when no permission modal and no dialog is already open.
pub fn drain_dialog(chat: &mut Chat, dialog_rx: &Receiver<DialogExchange>) -> bool {
    // A host-rendered question (gh #124): one modal at a time, so
    // this waits for both the permission modal and any open dialog.
    // A notification never opens chrome: it notices and answers.
    if !chat.world.overlays.has::<PermissionModal>()
        && !chat.world.overlays.has::<DialogModal>()
        && let Ok(exchange) = dialog_rx.try_recv()
    {
        if let lca_protocol::UiDialog::Notify { message, .. } = &exchange.dialog {
            chat.say(message.clone());
            let _ = exchange.respond.send(lca_protocol::DialogAnswer::Notify);
        } else {
            // A select opens with every option matched (an empty
            // filter matches all, like the pickers).
            let matches = match &exchange.dialog {
                lca_protocol::UiDialog::Select { options, .. } => (0..options.len()).collect(),
                _ => Vec::new(),
            };
            // A questionnaire opens with one tab per question (gh #407).
            let questionnaire = match &exchange.dialog {
                lca_protocol::UiDialog::Questionnaire { questions, .. } => {
                    Some(crate::chat_questionnaire::Questionnaire::new(questions))
                }
                _ => None,
            };
            // A multi-line editor opens **holding** its prefill (gh #407 §4.8):
            // the caller asked the user to edit that text, so a placeholder
            // would show them nothing to edit. Every other kind starts empty.
            //
            // Gh #407 §4.2: the editor is the app's editor in a mode, not a
            // buffer. This is the **only** place one is constructed, and this
            // module runs in the interface alone - the fence is that headless
            // frontends answer the intent through the dialog contract and never
            // reach here.
            let modal_editor = match &exchange.dialog {
                lca_protocol::UiDialog::Editor { prefill, .. } => {
                    Some(crate::chat_modal_editor::ModalEditor::new(
                        chat.keybindings.clone(),
                        prefill.as_deref(),
                    ))
                }
                _ => None,
            };
            let input = match &exchange.dialog {
                // The editor's buffer lives in the editor itself now; `input`
                // stays empty for that kind so no second copy can drift.
                lca_protocol::UiDialog::Editor { .. } => String::new(),
                _ => String::new(),
            };
            chat.world.overlays.set(DialogModal {
                exchange,
                query: String::new(),
                matches,
                selected: 0,
                input,
                questionnaire,
                modal_editor,
            });
            // Gh #407 slice 9: the stack owns the initial baton (a free-text-only
            // questionnaire opens with its inline field focused; every other
            // dialog starts on its body/search as its state decides).
            chat.sync_composed_focus();
        }
        return true;
    }
    false
}

/// Re-filter a dialog select after the query changed: a case-folded
/// substring over the options, keeping the highlight in range (the
/// pickers' rule, gh #124). Split into field borrows so the caller can
/// hold the options while updating the filter state.
fn refilter_dialog(
    query: &str,
    matches: &mut Vec<usize>,
    selected: &mut usize,
    options: &[String],
) {
    let needle = query.to_lowercase();
    *matches = options
        .iter()
        .enumerate()
        .filter(|(_, option)| option.to_lowercase().contains(&needle))
        .map(|(index, _)| index)
        .collect();
    if *selected >= matches.len() {
        *selected = matches.len().saturating_sub(1);
    }
}

/// A host-rendered dialog, while open (gh #172): confirm answers
/// on y/n, select filters and picks, input edits one line. Escape
/// always denies (dismisses); the worker is never left hanging.
pub fn handle_dialog(chat: &mut Chat, data: &str, key: Option<&str>) -> Option<Action> {
    use lca_protocol::{DialogAnswer, UiDialog};
    // Gh #407 §4.4: the cancel chord aborts a question the same way it aborts a
    // permission prompt - the extension's worker gets its dismissed value instead
    // of a modal that outlives the turn, and the turn itself is cancelled. Every
    // other key stays the dialog's (`escape` dismisses; the question keeps the
    // other keys), which is what keeps `select`'s filter and `editor`'s modes
    // working under a chord that does not belong to them.
    if chat.keybindings.matches(data, "app.clear") {
        let _ = crate::overlays::abort(chat);
        return Some(if chat.cancellable_turn_visible() {
            Action::CancelTurn
        } else {
            Action::Continue
        });
    }
    let mut modal = chat.world.overlays.take::<DialogModal>()?;
    // A questionnaire owns its keys through its own module (gh #407): the
    // state machine and the paint live beside each other, and this dispatch
    // stays a dispatch.
    if matches!(modal.exchange.dialog, UiDialog::Questionnaire { .. }) {
        let answer = crate::chat_questionnaire::handle(&mut modal, data, key);
        match answer {
            Some(answer) => {
                let _ = modal.exchange.respond.send(answer);
            }
            None => {
                chat.world.overlays.set(modal);
                chat.sync_composed_focus();
            }
        }
        return Some(Action::Continue);
    }
    let answer = match &mut modal.exchange.dialog {
        UiDialog::Confirm { .. } => match key {
            Some("y" | "Y" | "enter") => Some(DialogAnswer::Confirm(true)),
            Some("n" | "N" | "escape") => Some(DialogAnswer::Confirm(false)),
            _ => None,
        },
        UiDialog::Select { options, .. } => match key {
            Some("escape") => Some(DialogAnswer::Select(None)),
            Some("enter") => Some(DialogAnswer::Select(
                modal
                    .matches
                    .get(modal.selected)
                    .and_then(|index| options.get(*index))
                    .cloned(),
            )),
            Some("up") => {
                modal.selected = modal.selected.saturating_sub(1);
                None
            }
            Some("down") => {
                modal.selected = (modal.selected + 1).min(modal.matches.len().saturating_sub(1));
                None
            }
            Some("backspace") => {
                modal.query.pop();
                refilter_dialog(
                    &modal.query,
                    &mut modal.matches,
                    &mut modal.selected,
                    options,
                );
                None
            }
            _ => match printable(data) {
                Some(text) => {
                    modal.query.push_str(&text);
                    refilter_dialog(
                        &modal.query,
                        &mut modal.matches,
                        &mut modal.selected,
                        options,
                    );
                    None
                }
                None => None,
            },
        },
        UiDialog::Input { .. } => {
            if let Some(text) = paste_text(data) {
                modal.input.push_str(&text);
                None
            } else {
                match key {
                    Some("escape") => Some(DialogAnswer::Input(None)),
                    Some("enter") => Some(if modal.input.is_empty() {
                        DialogAnswer::Input(None)
                    } else {
                        DialogAnswer::Input(Some(std::mem::take(&mut modal.input)))
                    }),
                    Some("backspace") => {
                        modal.input.pop();
                        None
                    }
                    _ => match printable(data) {
                        Some(text) => {
                            modal.input.push_str(&text);
                            None
                        }
                        None => None,
                    },
                }
            }
        }
        // Gh #407 §4.2: the modal editor owns its keys. `Escape` is two-stage
        // (leave the mode, then close), `Ctrl+S` submits, and every other key is
        // the app editor's - including the ones this arm used to re-implement
        // (arrows, kill ring, undo, paste).
        UiDialog::Editor { .. } => {
            let key = modal
                .modal_editor
                .as_mut()
                .map(|editor| editor.handle(data));
            match key {
                // Gh #398 gap 5: the external editor is a terminal handoff, not
                // a dialog answer: the modal goes back on the stack as it was
                // and the loop's handoff edits its draft.
                Some(crate::chat_modal_editor::EditKey::ExternalEditor) => {
                    chat.world.overlays.set(modal);
                    chat.sync_composed_focus();
                    return Some(Action::ExternalEditor);
                }
                Some(crate::chat_modal_editor::EditKey::Continue) => {
                    chat.world.overlays.set(modal);
                    chat.sync_composed_focus();
                    return Some(Action::Continue);
                }
                Some(crate::chat_modal_editor::EditKey::Submit(text)) => {
                    Some(DialogAnswer::Editor(Some(text)))
                }
                Some(crate::chat_modal_editor::EditKey::Close) | None => {
                    Some(DialogAnswer::Editor(None))
                }
            }
        }
        UiDialog::Notify { .. } => Some(DialogAnswer::Notify),
        // Unreachable: the questionnaire branch above owns this variant, and a
        // dismissal is the honest answer if it ever were reached.
        UiDialog::Questionnaire { .. } => Some(DialogAnswer::Questionnaire(None)),
    };
    match answer {
        Some(answer) => {
            let _ = modal.exchange.respond.send(answer);
        }
        None => {
            chat.world.overlays.set(modal);
            chat.sync_composed_focus();
        }
    }
    Some(Action::Continue)
}
