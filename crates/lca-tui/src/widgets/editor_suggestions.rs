//! The editor's autocomplete lifecycle: refresh, move, accept, and the
//! refresh-or-close rule a **caret move** follows (gh #382 gap 2).
//!
//! Split out of `editor.rs` when that file crossed the 1,200-line ceiling, the same
//! reason `editor_rows.rs`, `editor_atomic.rs` and `word.rs` were. The functions are
//! `impl Editor` methods and see the whole struct, so nothing moved out of reach.
//!
//! The single rule this module exists to hold: **a move re-derives the popup; it does
//! not clear it.** Gh #638 added the other half of the same rule for **mutations**:
//! every mutation (typing, deleting, an undo, a paste) ends in
//! [`Editor::refresh_suggestions`], so the popup's `prefix` always describes the
//! text at the caret, and [`Editor::accept_suggestion`] refuses a span that no
//! longer matches rather than deleting the wrong characters. `clear_suggestions()` on every arrow press is what made arrowing
//! left from `/model` back into `/mod` shut the completion instead of narrowing it, and
//! it is why a `Tab` there concatenated a stale row onto the partial command.

use super::*;

impl Editor {
    /// Re-derive the popup after a **move**, or close it when there is nothing left to
    /// complete (gh #382 gap 2).
    ///
    /// The defect was `clear_suggestions()` on every horizontal move: arrowing left from
    /// `/model` back into `/mod` shut the completion instead of narrowing it, and a `Tab`
    /// there concatenated the stale row onto the partial command. The rule is pi's
    /// (`moveCursor`'s tail, `editor.ts:1946-1956`): ask the provider again at the new
    /// position and let **"no suggestions"** be what closes the popup - not the fact that
    /// the caret moved.
    ///
    /// `force = false` because a move is not an explicit completion request: a provider
    /// that only answers when asked (a bare `/`, an empty `@`) must not be made to fire
    /// by arrowing over it.
    pub(super) fn refresh_or_close_suggestions(&mut self) {
        if self.suggestions.is_none() {
            // Nothing was open, so a move has nothing to update - and re-querying could
            // *open* a popup the user did not ask for.
            return;
        }
        self.refresh_suggestions(false);
        if self.suggestions.as_ref().is_none_or(|s| s.items.is_empty()) {
            self.clear_suggestions();
        }
    }

    /// Refresh autocomplete suggestions.
    pub fn refresh_suggestions(&mut self, force: bool) {
        let Some(provider) = &self.provider else {
            self.clear_suggestions();
            return;
        };
        let before = self.text_before_cursor();
        self.suggestions = provider.get_suggestions(&before, force);
        self.suggestion_index = 0;
    }

    /// Select a suggestion by absolute index, clamped into range.
    pub fn select_suggestion(&mut self, index: usize) {
        if let Some(s) = &self.suggestions {
            self.suggestion_index = index.min(s.items.len().saturating_sub(1));
        }
    }

    /// Move the suggestion selection.
    pub fn move_suggestion(&mut self, delta: i32) {
        if let Some(s) = &self.suggestions {
            let n = s.items.len() as i32;
            if n == 0 {
                return;
            }
            self.suggestion_index = ((self.suggestion_index as i32 + delta).rem_euclid(n)) as usize;
        }
    }

    /// Accept the current suggestion.
    ///
    /// The span it replaces is `s.prefix`, measured back from the caret - so the
    /// prefix must still be the text **at** the caret (gh #638). Every mutation
    /// re-derives the popup through [`Editor::refresh_suggestions`]; this check is
    /// the second line: a mutation that ever forgets again can leave a stale popup,
    /// and a stale span would delete characters before the token (measured:
    /// `"check @ma"` → undo → `Tab` → `"chec@src/main.rs"`). Refusing costs the
    /// popup, not the buffer.
    ///
    /// Acceptance honours the completion's verdict (gh #380): a directory
    /// re-queries with the popup still open so `@pkg/tui/` drills deeper; a
    /// file appends a trailing space and closes; a quoted directory parks the
    /// caret inside its closing quote and dedups a quote that was already
    /// after the cursor.
    pub fn accept_suggestion(&mut self) {
        let Some(s) = self.suggestions.clone() else {
            return;
        };
        let Some(item) = s.items.get(self.suggestion_index).cloned() else {
            return;
        };
        if !self.text_before_cursor().ends_with(&s.prefix) {
            self.clear_suggestions();
            return;
        }
        let is_dir = item.label.ends_with('/');
        let quoted_prefix = s.prefix.starts_with('"') || s.prefix.starts_with("@\"");
        let trailing_quote_after_cursor = self.current().chars().nth(self.cursor_col) == Some('"');
        let prefix_chars = s.prefix.chars().count();
        let start_col = self.cursor_col.saturating_sub(prefix_chars);
        let start = self.char_to_byte(start_col);
        let end = self.char_to_byte(self.cursor_col);
        self.current_mut().replace_range(start..end, "");
        self.cursor_col = start_col;
        if quoted_prefix && item.value.ends_with('"') && trailing_quote_after_cursor {
            let byte = self.char_to_byte(self.cursor_col);
            self.current_mut().replace_range(byte..byte + 1, "");
        }
        let append_space = s.file_completion && !is_dir && !item.value.ends_with(' ');
        let value = if append_space {
            format!("{} ", item.value)
        } else {
            item.value.clone()
        };
        self.insert_str(&value);
        if is_dir && item.value.ends_with('"') {
            self.cursor_col = self.cursor_col.saturating_sub(1);
        }
        if is_dir {
            self.refresh_suggestions(false);
            if self.suggestions.as_ref().is_none_or(|s| s.items.is_empty()) {
                self.clear_suggestions();
            }
        } else {
            self.clear_suggestions();
        }
    }

    /// One dedicated history step, up (`direction < 0`) or down.
    ///
    /// Gh #388 gap 3: `tui.editor.historyPrevious`/`historyNext` were declared in the
    /// binding table and matched by **nothing** - the only way into history was the
    /// `cursorUp` boundary, so a user who bound `Ctrl+P` to "previous prompt" got no
    /// history at all. pi has these as *dedicated* actions which "always browse
    /// entries instead of moving the cursor" (`editor.ts:861`). Same navigation as
    /// the boundary branch of [`Self::cursor_up`]/[`Self::cursor_down`], but
    /// unconditional - the caller has already decided the key means history.
    pub fn history_browse(&mut self, direction: i8) {
        if self.history.is_empty() {
            return;
        }
        if direction < 0 {
            if self.history_index.is_none() {
                self.draft = self.text();
                self.history_index = Some(self.history.len());
            }
            if let Some(idx) = self.history_index
                && idx > 0
            {
                self.history_index = Some(idx - 1);
                let entry = &self.history[idx - 1];
                let (text, pastes) = (entry.text.clone(), entry.pastes.clone());
                self.set_text_with_pastes(&text, pastes);
                // Gh #382: history recall puts Up at the entry's start and Down
                // at its end, the same placement the Up/Down boundary arms use.
                self.cursor_line = 0;
                self.cursor_col = 0;
            }
        } else if let Some(idx) = self.history_index {
            if idx + 1 < self.history.len() {
                self.history_index = Some(idx + 1);
                let entry = &self.history[idx + 1];
                let (text, pastes) = (entry.text.clone(), entry.pastes.clone());
                self.set_text_with_pastes(&text, pastes);
            } else {
                self.history_index = None;
                let draft = self.draft.clone();
                self.set_text(&draft);
            }
        }
        self.preferred_col = None;
        self.refresh_or_close_suggestions();
    }
}
