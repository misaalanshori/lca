//! The host-rendered dialog fields (gh #124), split from `chat_overlays.rs`
//! at the workspace ceiling.
//!
//! A dialog is the extension asking a question through the host's chrome, so the
//! extension's name never appears: the frame must read as the agent asking. Gh
//! #371 bug 3 gave the two keyboard-owning kinds their carets here, because these
//! are fields like any other - they ask `Chat::keyboard_owner`, the one
//! predicate, rather than deciding for themselves that they have focus.

use super::chat::Chat;
use crate::chat_focus::Field;
use crate::render::{DialogShell, overlay_box_shell};

impl Chat {
    /// Draw one host-rendered dialog (gh #124): confirm is a yes/no box,
    /// select is a filterable list on the pickers' chrome, input is one line.
    /// The extension's name never appears - the chrome is the host's, so the
    /// user always knows who is asking.
    pub(super) fn compose_host_dialog(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
        modal: &crate::state::DialogModal,
    ) {
        use lca_protocol::UiDialog;
        match &modal.exchange.dialog {
            UiDialog::Confirm { title, message } => {
                let body = vec![message.clone()];
                overlay_box_shell(
                    viewport,
                    width,
                    height,
                    DialogShell {
                        title,
                        legend: Some("y yes · n no · esc dismiss"),
                        ..DialogShell::default()
                    },
                    &body,
                    &self.theme,
                    None,
                );
            }
            UiDialog::Select { .. } => self.compose_select_dialog(viewport, width, height, modal),
            // Gh #407: the tabbed questionnaire's chrome lives beside its keys
            // in `chat_questionnaire.rs`; the arm is a delegation so this file
            // never grows into a second widget.
            UiDialog::Questionnaire { .. } => {
                self.compose_questionnaire(viewport, width, height, modal);
            }
            UiDialog::Input { .. } => self.compose_input_dialog(viewport, width, height, modal),
            UiDialog::Editor { .. } => self.compose_editor_dialog(viewport, width, height, modal),
            UiDialog::Notify { .. } => {
                // Never opens (the drain notices and answers); reaching here
                // means a bug, and a stuck modal is worse than a dropped notice.
            }
        }
    }

    /// A host `Select`: a filterable list on the pickers' chrome.
    ///
    /// The filter row only exists once something has been typed, which is why
    /// the ownership predicate answers `DialogSelect` only in that state: while
    /// the query is empty there is no field to anchor to, and a marker on a row
    /// nobody painted would park the IME candidate window on unrelated text.
    pub(super) fn compose_select_dialog(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
        modal: &crate::state::DialogModal,
    ) {
        use lca_protocol::UiDialog;
        let UiDialog::Select { title, options, .. } = &modal.exchange.dialog else {
            return;
        };
        let rows = 10usize.min(height.saturating_sub(7) as usize).max(1);
        let total = modal.matches.len();
        let start = modal
            .selected
            .saturating_sub(rows - 1)
            .min(total.saturating_sub(rows));
        let end = (start + rows).min(total);
        // Gh #371 bug 3: the filter is the field being typed into while it holds
        // the keyboard. Gh #407 §4.6 moved it into the frame's **search row**, so
        // the body is the list in every dialog that filters.
        let search = (!modal.query.is_empty())
            .then(|| self.caret_row("", &modal.query, "", Field::DialogSelect));
        let mut body = Vec::new();
        let base = body.len();
        for position in start..end {
            let marker = if position == modal.selected { '>' } else { ' ' };
            let option = modal
                .matches
                .get(position)
                .and_then(|index| options.get(*index))
                .map(String::as_str)
                .unwrap_or("");
            body.push(format!(" {marker} {option}"));
        }
        if modal.matches.is_empty() {
            body.push(format!(
                " {}",
                crate::empty_states::empty_state(
                    crate::empty_states::EmptySurface::DialogSelectNoMatches
                )
            ));
        }
        let selected =
            (!modal.matches.is_empty()).then(|| base + modal.selected.saturating_sub(start));
        // The caption is the list's own count: how many of the offered options
        // the query left, and where the highlight is in them.
        let position = modal.selected.saturating_add(1).min(total);
        let caption = format!("{position}/{total}");
        overlay_box_shell(
            viewport,
            width,
            height,
            DialogShell {
                title,
                caption: Some(&caption),
                search: search.as_deref(),
                legend: Some("↑↓ move · enter select · esc dismiss · type to filter"),
                ..DialogShell::default()
            },
            &body,
            &self.theme,
            selected,
        );
    }

    /// A host `Editor` (gh #407 §4.2): the app's editor in a mode, with the
    /// mode written into the **bottom rule's tail** and a hint that says what
    /// the keys do *in that mode*.
    ///
    /// The rows come from the editor itself (`ModalEditor::rows`), so wrapping
    /// and the caret are the editor's and the frame only draws the box - which
    /// is why the width is asked of the frame's own layout
    /// ([`crate::render::dialog_inner_width`]) instead of guessed.
    pub(super) fn compose_editor_dialog(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
        modal: &crate::state::DialogModal,
    ) {
        use crate::chat_modal_editor::Mode;
        use lca_protocol::UiDialog;
        let UiDialog::Editor { title, .. } = &modal.exchange.dialog else {
            return;
        };
        let Some(editor) = modal.modal_editor.as_ref() else {
            return;
        };
        let mut body = editor.rows(crate::render::dialog_inner_width(width));
        if body.is_empty() {
            body.push(String::new());
        }
        // The legend is mode-specific because `Escape` is: one key, two meanings,
        // and the user cannot guess which applies without being told. Gh #398
        // gap 5: it also names the live external-editor binding, like pi's
        // `ExtensionEditorComponent` hint row.
        let mut legend = match editor.mode() {
            Mode::Insert => {
                "Enter starts a line · Ctrl+S submits · Esc leaves the mode".to_string()
            }
            Mode::Normal => {
                "i/a insert · hjkl move · w/b words · Esc closes · Ctrl+S submits".to_string()
            }
        };
        let external = self.external_editor_hint();
        if !external.is_empty() {
            legend.push_str(&format!(" · {external} external editor"));
        }
        overlay_box_shell(
            viewport,
            width,
            height,
            DialogShell {
                title,
                legend: Some(&legend),
                badge: Some((editor.mode().badge(), crate::theme::Role::Accent)),
                ..DialogShell::default()
            },
            &body,
            &self.theme,
            None,
        );
    }

    /// A host `Input`: one line, plus the caret at its insertion point.
    ///
    /// This was the surface where the composer's marker reached the frame with
    /// no competitor at all, so a CJK user typing an extension's prompt got the
    /// candidate window at the bottom of the screen. An empty field shows the
    /// extension's own placeholder under the caret (pi's `Input`: "a focused
    /// empty field looks alive"); with none declared, the host's wording stands
    /// in, so the row never collapses to a bare caret with nothing naming it.
    pub(super) fn compose_input_dialog(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
        modal: &crate::state::DialogModal,
    ) {
        use lca_protocol::UiDialog;
        let UiDialog::Input { label, placeholder } = &modal.exchange.dialog else {
            return;
        };
        let declared = placeholder.clone().unwrap_or_default();
        let placeholder = if declared.is_empty() {
            "(type a value)"
        } else {
            declared.as_str()
        };
        let body = vec![self.caret_row("  ", &modal.input, placeholder, Field::DialogInput)];
        overlay_box_shell(
            viewport,
            width,
            height,
            DialogShell {
                title: label,
                legend: Some("enter submits · esc cancels"),
                ..DialogShell::default()
            },
            &body,
            &self.theme,
            None,
        );
    }
}
