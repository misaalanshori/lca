//! The modal editor (gh #407 §4.2): the app's own editor in a mode, with the
//! mode written into the frame and two stages of `Escape`.
//!
//! # pi's shape, and what "subclass" means in Rust
//!
//! `examples/extensions/modal-editor.ts` (85 lines, read at `c63b40f4a`) is the
//! reference. It declares `class ModalEditor extends CustomEditor`, overrides
//! `handleInput` - translating `h`/`j`/`k`/`l` into the arrow escape sequences
//! the base editor already understands and delegating everything else to
//! `super.handleInput` - and overrides `render`, replacing the **last line** of
//! what `super.render` produced with `truncateToWidth(last, width - label) +
//! label`, so ` NORMAL ` / ` INSERT ` sits in the bottom border's tail. Its
//! `Escape` is two-stage: from `insert` it switches to `normal`; from `normal`
//! it calls `super.handleInput` (the app's own handling).
//!
//! LCA has no `CustomEditor` class to extend - the app editor is a concrete
//! [`lca_tui::widgets::Editor`] - so the steward rule ("subclass, never
//! reimplement") takes its Rust form: **composition with delegation**. This type
//! *owns* a real `Editor`, so the kill ring, undo, word motions, bracketed
//! paste, wrapping and caret painting are the same code the composer runs, and
//! the mode layer only decides which keys to translate. A non-mode key is handed
//! to the editor, never re-implemented here.
//!
//! # Why nothing is transferred on a mode switch
//!
//! The steward rule also says a swap must carry the draft and the history across.
//! The strongest way to satisfy it is not to swap: `Insert -> Normal -> Insert`
//! changes one enum field, so the draft, the undo stack, the kill ring and the
//! history entries are **the same objects** before and after. The row that pins
//! it asserts exactly that (undo and yank still reach text typed before the
//! round trip), which a rebuild would fail.
//!
//! # The fence
//!
//! Nothing here is mounted without a UI: [`crate::dialogs::drain_dialog`] is the
//! only constructor caller, and that module is driven by the interface loop
//! alone. Print and RPC modes answer an `editor` intent through the dialog
//! contract (denied when no prompter is installed) and never build this.

use std::sync::Arc;

use lca_tui::engine::core::CURSOR_MARKER;
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::keys;
use lca_tui::widgets::editor::{Editor, EditorEvent};

use crate::chat_commands::printable;

/// How many of the editor's rows the modal shows: enough to see a paragraph and
/// the caret, small enough that the box never eats the transcript behind it.
pub(crate) const MODAL_EDITOR_ROWS: usize = 6;

/// Which mode the editor is in. The badge and the `Escape` stage are both
/// functions of this one field - one fact, two readers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Keys type. The state a modal editor opens in.
    Insert,
    /// Keys navigate (`h`/`j`/`k`/`l`, `w`/`b`, `0`/`$`), `i`/`a` return to
    /// insert, and `Escape` closes the modal.
    Normal,
}

impl Mode {
    /// The label the frame's bottom rule carries, spaces included (pi's
    /// `" NORMAL "` / `" INSERT "`, so the word is separated from the rule on
    /// both sides without a second padding decision at the call site).
    pub(crate) fn badge(self) -> &'static str {
        match self {
            Mode::Insert => " INSERT ",
            Mode::Normal => " NORMAL ",
        }
    }
}

/// What one key meant to the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditKey {
    /// The editor (or the mode) handled it; the modal stays open.
    Continue,
    /// The user submitted the buffer (`Ctrl+S`).
    Submit(String),
    /// The user closed the dialog (`Escape` from `Normal`, `Ctrl+C`, or a
    /// submit of an empty buffer - an empty answer is a dismissal here, the
    /// rule [`lca_protocol::UiDialog::Editor`] documents).
    Close,
    /// Open the draft in the external editor (`app.editor.external`, gh #398
    /// gap 5): the dialog stays open and the loop hands the terminal to
    /// `$EDITOR`/`$VISUAL`, then replaces the draft with what it saved.
    ExternalEditor,
}

/// The app editor, in a mode.
pub(crate) struct ModalEditor {
    mode: Mode,
    /// The app's editor, not a buffer: the whole point of the seam.
    editor: Editor,
    /// The app's key map, kept beside the editor so the modal can match
    /// application actions (`app.editor.external`) that the editor itself
    /// never claims.
    keybindings: Arc<KeybindingsManager>,
    /// `Ctrl+X` seen, waiting for the chord's `Ctrl+E` (FR-UI-15): mirrors the
    /// composer's two-key spelling for the default binding.
    pending_ctrl_x: bool,
}

impl std::fmt::Debug for ModalEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The editor has no `Debug` (it holds a keybinding manager and a
        // provider); the mode and the size are what a log line needs.
        f.debug_struct("ModalEditor")
            .field("mode", &self.mode)
            .field("lines", &self.editor.lines().len())
            .finish_non_exhaustive()
    }
}

impl ModalEditor {
    /// An editor for one dialog, holding `prefill` and starting in `Insert`.
    ///
    /// The keybindings are the **app's**, so every editor chord (`Ctrl+W`,
    /// `Ctrl+-`, `Ctrl+Y`, word motions, paste) behaves exactly as in the
    /// composer: one keymap, not a modal copy of it.
    pub(crate) fn new(keybindings: Arc<KeybindingsManager>, prefill: Option<&str>) -> ModalEditor {
        let mut editor = Editor::new();
        editor.set_keybindings(keybindings.clone());
        // `Enter` starts a line here: the dialog's answer is multi-line, so the
        // submit chord is `Ctrl+S` (documented in the modal's hint row).
        editor.set_enter_inserts_newline(true);
        editor.set_paint_caret(true);
        if let Some(prefill) = prefill.filter(|text| !text.is_empty()) {
            editor.set_text(prefill);
        }
        ModalEditor {
            mode: Mode::Insert,
            editor,
            keybindings,
            pending_ctrl_x: false,
        }
    }

    /// The mode the frame's badge reports.
    pub(crate) fn mode(&self) -> Mode {
        self.mode
    }

    /// The rows the modal shows: the window around the caret.
    ///
    /// Windowed by the caret, not by the buffer's end: in `Normal` mode the
    /// cursor moves *up*, so a tail window would scroll the caret off the screen
    /// and leave the user editing text they cannot see.
    pub(crate) fn rows(&self, width: u16) -> Vec<String> {
        let all = self.editor.render(width);
        let caret = all.iter().position(|row| row.contains(CURSOR_MARKER));
        let max_start = all.len().saturating_sub(MODAL_EDITOR_ROWS);
        let start = caret
            .map(|row| row.saturating_sub(MODAL_EDITOR_ROWS / 2))
            .unwrap_or(max_start)
            .min(max_start);
        all[start..]
            .iter()
            .take(MODAL_EDITOR_ROWS)
            .cloned()
            .collect()
    }

    /// The buffer as it stands.
    pub(crate) fn text(&self) -> String {
        self.editor.text()
    }

    /// Replace the buffer with the external editor's saved text (gh #398 gap 5):
    /// the same `Editor::set_text` the composer uses, so undo/history and the
    /// caret treat it as a normal edit.
    pub(crate) fn set_text(&mut self, text: &str) {
        self.editor.set_text(text);
    }

    /// One key, in the current mode.
    pub(crate) fn handle(&mut self, data: &str) -> EditKey {
        let key = keys::parse_key(data);
        let key = key.as_deref();
        // Gh #398 gap 5: the external editor chord works in either mode, the
        // same as the composer's `app.editor.external` (default `Ctrl+X` then
        // `Ctrl+E`, FR-UI-15). A rebind to a single key opens it directly.
        if self.pending_ctrl_x {
            self.pending_ctrl_x = false;
            if key == Some("ctrl+e") {
                return EditKey::ExternalEditor;
            }
        }
        if self.keybindings.matches(data, "app.editor.external") {
            if key == Some("ctrl+x") {
                self.pending_ctrl_x = true;
                return EditKey::Continue;
            }
            return EditKey::ExternalEditor;
        }
        // The submit chord comes before the modes: `Escape` is the *mode* key
        // here, so submit has to be one that cannot change meaning with the
        // mode. It is `Ctrl+S` in both, which is also the chord the modal's hint
        // row names.
        if key == Some("ctrl+s") {
            let text = self.text();
            return if text.is_empty() {
                EditKey::Close
            } else {
                EditKey::Submit(text)
            };
        }
        if key == Some("escape") {
            return match self.mode {
                // Stage one: leave the mode, keep everything typed.
                Mode::Insert => {
                    self.mode = Mode::Normal;
                    EditKey::Continue
                }
                // Stage two: the mode is already left, so this Escape is the
                // dismiss every other modal gets on its first press.
                Mode::Normal => EditKey::Close,
            };
        }
        match self.mode {
            Mode::Insert => self.delegate(data),
            Mode::Normal => self.normal_key(data),
        }
    }

    /// Hand a key to the app editor and translate its verdict.
    fn delegate(&mut self, data: &str) -> EditKey {
        match self.editor.handle_key(data) {
            // Unreachable while `Enter` inserts a newline, and translated
            // anyway: an ABI-level "submitted" must not be swallowed silently.
            EditorEvent::Submitted(text) => EditKey::Submit(text),
            // `Ctrl+C` on an empty buffer is the editor's own "get me out".
            EditorEvent::Exit => EditKey::Close,
            EditorEvent::None | EditorEvent::Changed | EditorEvent::Dismissed => EditKey::Continue,
        }
    }

    /// One key in `Normal` mode: pi's `NORMAL_KEYS` table, translated into the
    /// sequences the app editor already understands.
    ///
    /// The mapping is pi's `examples/extensions/modal-editor.ts` verbatim, plus
    /// `w`/`b` (its study `d4-50` names them and the editor already has the
    /// motions): a mode that can only move by one cell is not worth the mode.
    fn normal_key(&mut self, data: &str) -> EditKey {
        let sequence = match data {
            "h" => Some("\x1b[D"),  // left
            "j" => Some("\x1b[B"),  // down
            "k" => Some("\x1b[A"),  // up
            "l" => Some("\x1b[C"),  // right
            "0" => Some("\x01"),    // line start (the editor's ctrl+a)
            "$" => Some("\x05"),    // line end (the editor's ctrl+e)
            "w" => Some("\x1bf"),   // word forward (alt+f)
            "b" => Some("\x1bb"),   // word back (alt+b)
            "x" => Some("\x1b[3~"), // delete forward
            _ => None,
        };
        match data {
            "i" => {
                self.mode = Mode::Insert;
                EditKey::Continue
            }
            // pi's `a`: insert *after* the caret, so the caret moves right first.
            "a" => {
                self.mode = Mode::Insert;
                self.delegate("\x1b[C")
            }
            _ => match sequence {
                Some(sequence) => self.delegate(sequence),
                // A printable key is the mode's business and nobody else's:
                // swallowing it is what stops `j` from typing a `j` (pi:
                // `if (data.length === 1 && data.charCodeAt(0) >= 32) return`).
                None if printable(data).is_some() => EditKey::Continue,
                // Everything else - a control chord, a bracketed paste - is the
                // app editor's, in either mode. That is the steward rule at its
                // sharpest: the mode adds keys, it never removes them.
                None => self.delegate(data),
            },
        }
    }
}

impl crate::chat::Chat {
    /// The text an external-editor handoff edits (FR-UI-15, gh #398 gap 5): the
    /// open host dialog's modal editor when one owns the screen, else the
    /// composer prompt.
    pub(crate) fn external_editor_text(&self) -> String {
        self.world
            .overlays
            .get::<crate::state::DialogModal>()
            .and_then(|modal| modal.modal_editor.as_ref())
            .map_or_else(|| self.editor.expanded_text(), |editor| editor.text())
    }

    /// Put the external editor's saved text back where
    /// [`Self::external_editor_text`] read it.
    pub(crate) fn apply_external_editor_text(&mut self, text: &str) {
        if let Some(editor) = self
            .world
            .overlays
            .get_mut::<crate::state::DialogModal>()
            .and_then(|modal| modal.modal_editor.as_mut())
        {
            editor.set_text(text);
        } else {
            self.editor.set_text(text);
        }
    }
}

#[cfg(test)]
mod tests;
