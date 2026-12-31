//! The prompt editor, ported from pi's
//! `packages/tui/src/components/editor.ts`
//! (`pi-tui-re/src_re/tui-widgets/editor.md`).
//!
//! The prize of the port: multi-line editing with readline-style motion,
//! a kill ring, undo, history with drafts, bracketed-paste markers, and the
//! autocomplete popup. Owner issue #7 lives here.
//!
//! Not ported (documented skips): the full 7-case sticky-column decision
//! table (the simple preferred-column version below covers the felt
//! behavior, R7) and the async/debounced autocomplete machinery. Jump mode
//! is ported (R7), and the sticky column is a *visual* column since gh #28:
//! vertical movement crosses the rows [`editor_rows`] draws rather than the
//! buffer's logical lines.

use std::cell::Cell;
use std::sync::Arc;

use crate::engine::core::CURSOR_MARKER;
use crate::engine::keybindings::KeybindingsManager;
use crate::engine::text::visible_width;
use crate::widgets::autocomplete::{AutocompleteProvider, Suggestions};
use crate::widgets::editor_rows;
use atomic::UndoEntry;

pub mod popup_layout;

/// The most suggestion rows the popup ever shows (gh #175): pi's
/// `autocompleteMaxVisible` default. The popup is windowed, never
/// clipped, so the dock keeps the editor and footer on screen.
pub const AUTOCOMPLETE_MAX_VISIBLE: usize = 5;

/// How many submitted prompts the editor keeps for Up/Down recall (gh #382).
const HISTORY_MAX: usize = 100;

/// What a key did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorEvent {
    /// Nothing changed.
    None,
    /// The buffer changed.
    Changed,
    /// The editor **consumed** the key to close its own chrome (the autocomplete
    /// popup) and the buffer did not change.
    ///
    /// Gh #388 gap 3: `Changed` was the only answer an editor could give for a
    /// consumed key, and the caller's ladder is "if the editor did not submit or
    /// exit, run the global keys" - so closing the popup with `Escape` also
    /// cancelled the running turn. The caller cannot distinguish "the buffer
    /// changed" from "the chrome closed" without this variant, which is why it is
    /// a variant rather than a second boolean.
    Dismissed,
    /// The user submitted (Enter).
    Submitted(String),
    /// The user asked to exit (Ctrl+C on empty input).
    Exit,
}

/// A multi-line prompt editor.
pub struct Editor {
    lines: Vec<String>,
    cursor_line: usize,
    cursor_col: usize, // in chars
    /// Whether the caret is painted into the row (reverse video). The
    /// plain theme renders no escapes at all (FR-UI-5), so there the
    /// hardware cursor - positioned at the marker - stays the caret.
    paint_caret: bool,
    /// A bare `\r` inserts a newline, not a submit (gh #367: Shift-blind terminal).
    enter_inserts_newline: bool,
    history: Vec<atomic::HistoryEntry>,
    history_index: Option<usize>,
    draft: String,
    /// The prompt most recently submitted (gh #401): the marker-form text
    /// and its paste registry, kept so a submit that never becomes a turn can
    /// restore the exact draft.
    last_submitted: Option<atomic::HistoryEntry>,
    /// Whether that submit actually pushed a new history entry, so a restore
    /// can remove exactly that entry again.
    last_submit_pushed_history: bool,
    undo: Vec<UndoEntry>,
    kill_ring: Vec<String>,
    pastes: Vec<String>,
    keybindings: Arc<KeybindingsManager>,
    provider: Option<Arc<dyn AutocompleteProvider>>,
    suggestions: Option<Suggestions>,
    suggestion_index: usize,
    /// The column a vertical move wants to land on, kept across shorter
    /// The previous key was a word-character insert, so the next one (if
    /// also a word character) continues the same undo unit (pi's fish-style
    /// coalescing, `editor.md` §1). Reset by every other key.
    coalesce_undo: bool,
    /// The previous key was a kill, so this one appends (kill forward) or
    /// prepends (kill backward) to the same ring entry instead of pushing a
    /// new one (pi's `accumulate`, `editor.md` §5).
    last_kill: bool,
    /// One-shot input to the kill helpers: whether this key continues a
    /// kill run (captured before `last_kill` is cleared for the next key).
    kill_run: bool,
    /// Whether the previous key was a yank (gh #383 gap 2): `Alt+Y` only means
    /// "pop" when it follows one, which is the state `last_kill` already carries
    /// for kills. Captured at the top of `handle_key` and cleared there, so a
    /// direct `yank_pop()` call (a test, an embedder) can still consult it.
    last_yank: bool,
    /// How far the last yank inserted, so a pop can remove exactly that block
    /// (`deleteYankedText`'s peeked extents, pi's `editor.ts:2078`). `(line, col)`
    /// at the start of the insertion, plus the inserted line count.
    yank_anchor: Option<(usize, usize)>,
    /// lines (pi's sticky column, `editor.md` §4; R7). It is the column
    /// *within a rendered row*, so a move across a wrap or into a
    /// neighbouring logical line lands on the same screen column (gh #28).
    /// Cleared by any horizontal move or edit.
    preferred_col: Option<usize>,
    /// Jump mode (R7): `Some(forward)` awaits the next printable character
    /// as the jump target (`ctrl+]` / `ctrl+alt+]`).
    jump_pending: Option<bool>,
    /// The width the buffer was last rendered at - the width its visual
    /// rows, and therefore Up/Down, are computed at. `0` until the first
    /// render means "one row per logical line". Interior mutability because
    /// `render(&self)` is what records it, the way pi's editor remembers
    /// `lastWidth` (`editor.md` §4).
    last_width: Cell<u16>,
    /// Autocomplete popup rows (gh #82, pi's `autocompleteMaxVisible`):
    /// the host syncs it from config.
    pub max_visible: usize,
    /// Editor horizontal padding cells, 0-3 (gh #82, pi's
    /// `editorPaddingX`): the host syncs it from config.
    pub padding_x: usize,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new()
    }
}

impl Editor {
    /// A new editor.
    pub fn new() -> Self {
        // Gh #367: the terminal decides what a bare `\r` means (policy in `lca-tui`).
        let enter_inserts_newline = crate::engine::keys::enter_is_ambiguous();
        Self {
            lines: vec![String::new()],
            cursor_line: 0,
            cursor_col: 0,
            paint_caret: true,
            enter_inserts_newline,
            history: Vec::new(),
            history_index: None,
            draft: String::new(),
            last_submitted: None,
            last_submit_pushed_history: false,
            undo: Vec::new(),
            kill_ring: Vec::new(),
            pastes: Vec::new(),
            keybindings: Arc::new(KeybindingsManager::new()),
            provider: None,
            suggestions: None,
            suggestion_index: 0,
            coalesce_undo: false,
            last_kill: false,
            kill_run: false,
            last_yank: false,
            yank_anchor: None,
            preferred_col: None,
            jump_pending: None,
            last_width: Cell::new(0),
            max_visible: AUTOCOMPLETE_MAX_VISIBLE,
            padding_x: 0,
        }
    }

    /// Use a specific keybinding set.
    pub fn set_keybindings(&mut self, kb: Arc<KeybindingsManager>) {
        self.keybindings = kb;
    }

    /// Choose what a bare `\r` means (gh #367); `new` reads the policy.
    pub fn set_enter_inserts_newline(&mut self, on: bool) {
        self.enter_inserts_newline = on;
    }

    /// Choose how the caret is shown: painted into the row (colored
    /// themes) or left to the hardware cursor (the plain theme, which
    /// renders no escapes - FR-UI-5).
    pub fn set_paint_caret(&mut self, on: bool) {
        self.paint_caret = on;
    }

    /// Install an autocomplete provider.
    pub fn set_autocomplete(&mut self, provider: Arc<dyn AutocompleteProvider>) {
        self.provider = Some(provider);
    }

    /// The current buffer lines.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// The buffer as one string.
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    /// Replace the buffer.
    pub fn set_text(&mut self, text: &str) {
        self.preferred_col = None;
        self.lines = text.split('\n').map(|s| s.to_string()).collect();
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.cursor_line = self.lines.len() - 1;
        self.cursor_col = self.lines[self.cursor_line].chars().count();
        // gh #381 gap 3: the registry is **re-derived from the text** rather than
        // blindly cleared. A payload survives exactly when its marker does, which
        // gets both callers right:
        //
        // * **preserve** (tab switch, draft restore: `chat_tabs.rs`) - the restored
        //   text still holds the chips, so their payloads come with it. Clearing
        //   here is what left a restored draft with dead markers.
        // * **clear** (`/clear`, a wholesale replacement: `chat.rs`) - the new text
        //   carries no markers, so nothing survives, and no dead payload lingers to
        //   be inherited by a later paste.
        //
        // A marker whose payload is not in the current registry (hand-typed text, or
        // a marker from another buffer) keeps no payload, which is the safe answer:
        // `expand_paste_markers` leaves an unknown id literal by design.
        self.pastes = atomic::retain_live_payloads(&self.text(), &self.pastes);
        self.clear_suggestions();
    }

    /// The buffer with paste markers expanded (pi's `getExpandedText`):
    /// what the external editor and any other full-text consumer needs.
    pub fn expanded_text(&self) -> String {
        atomic::expand_paste_markers(&self.text(), &self.pastes)
    }

    /// Clear the buffer and push the submitted text to history. Paste
    /// markers expand to their content first (pi's `submitValue`), so the
    /// model receives what the user pasted, not `[paste #1 …]`.
    ///
    /// The **history entry** keeps the marker form and its registry (gh #381 gap 5):
    /// pushing the expanded text meant recalling a prompt with a 25-line chip rebuilt
    /// the editor 25 lines tall, undoing the very thing the chip is for. The model
    /// still receives the expansion - it is `submit`'s return value.
    pub fn submit(&mut self) -> String {
        let text = atomic::expand_paste_markers(&self.text(), &self.pastes);
        // Gh #382: a repeated consecutive prompt is not a second history step,
        // and the list stops at 100 entries so a long session cannot grow it
        // without bound.
        let entry = atomic::HistoryEntry {
            text: self.text(),
            pastes: self.pastes.clone(),
        };
        let duplicate = self
            .history
            .last()
            .is_some_and(|last| last.text == entry.text);
        let pushed = !text.trim().is_empty() && !duplicate;
        if pushed {
            self.history.push(entry.clone());
            if self.history.len() > HISTORY_MAX {
                self.history.remove(0);
            }
        }
        // Gh #401: keep the exact submitted draft (markers + paste registry)
        // so a submit that never becomes a turn can put it back, and remember
        // whether a history entry needs removing on that restore.
        self.last_submitted = Some(entry);
        self.last_submit_pushed_history = pushed;
        self.lines = vec![String::new()];
        self.cursor_line = 0;
        self.cursor_col = 0;
        self.history_index = None;
        self.pastes.clear();
        self.clear_suggestions();
        text
    }

    /// The active suggestions, if any.
    pub fn suggestions(&self) -> Option<&Suggestions> {
        self.suggestions.as_ref()
    }

    /// The selected suggestion index.
    pub fn suggestion_index(&self) -> usize {
        self.suggestion_index
    }

    /// Show `suggestions` directly, without a provider.
    ///
    /// A host that computes its own row list (or a test that needs a known
    /// one) sets it here rather than routing it through
    /// [`AutocompleteProvider`], which would test the provider instead of the
    /// popup.
    pub fn set_suggestions(&mut self, suggestions: Suggestions) {
        self.suggestions = Some(suggestions);
        self.suggestion_index = 0;
    }

    fn clear_suggestions(&mut self) {
        self.suggestions = None;
        self.suggestion_index = 0;
    }

    fn snapshot(&mut self) {
        self.push_undo(None);
    }

    /// Snapshot including the paste registry (gh #381 gap 3).
    ///
    /// Called only where the registry can change - a paste, a chip delete, a
    /// renumber - because a payload may be megabytes and most undo steps are single
    /// keystrokes that cannot affect it. The registry bound is the `undo` cap itself.
    fn snapshot_with_chips(&mut self) {
        self.push_undo(Some(self.pastes.clone()));
    }

    fn push_undo(&mut self, chips: Option<Vec<String>>) {
        self.undo.push(UndoEntry {
            lines: self.lines.clone(),
            cursor_line: self.cursor_line,
            cursor_col: self.cursor_col,
            chips,
        });
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
    }

    fn current(&self) -> &String {
        &self.lines[self.cursor_line]
    }

    fn current_mut(&mut self) -> &mut String {
        &mut self.lines[self.cursor_line]
    }

    /// Insert text atomically: one undo unit, whatever it spans. Paste,
    /// programmatic insertion, and completion all take this path.
    pub fn insert_str(&mut self, text: &str) {
        self.coalesce_undo = false;
        self.snapshot();
        self.insert_at_cursor(text);
    }

    /// Insert without taking a snapshot: the caller already took one that carries
    /// the registry (gh #381 gap 3), and a second plain step would let an undo stop
    /// *between* the marker and its payload.
    fn insert_str_no_snapshot(&mut self, text: &str) {
        self.coalesce_undo = false;
        self.insert_at_cursor(text);
    }

    /// Insert one typed character, coalescing with the previous word
    /// character into a single undo unit (pi's fish-style coalescing).
    fn insert_typed(&mut self, text: &str, continues: bool) {
        let word = is_undo_word_char(text);
        // Gh #383 gap 4: **a space captures the state before itself and then
        // coalesces the word that follows it.** pi's rule is
        // "push-before-space, coalesce=true" (`editor.ts:1210`: a whitespace char
        // always snapshots, and `lastAction` is set to `type-word` afterwards), so
        // `"hello world"` is two undo units - `" world"` and then `"hello"`.
        //
        // Before this, a space merely ended the run (`coalesce_undo = word` with
        // `word == false`), so typing `"hello world"` snapshotted *before the space*
        // and *again before `w`* - one keystroke-shape as two units, with the space
        // landing in the first one. Measured: three undos took the buffer
        // `"hello world"` → `"hello "` → `"hello"` → `""`, where pi takes two.
        //
        // **A second space still snapshots** (`is_undo_word_char(" ")` is false, so
        // `continues` is false when the previous key was a space): that is what keeps
        // `"a  b"` three units rather than one, which is the trap the issue names.
        let space = text == " ";
        // pi's condition is `isWhitespaceChar(char) || lastAction !== "type-word"`:
        // a space **always** snapshots, and then arms the coalescing so the word
        // after it joins that unit. Two spaces therefore snapshot twice - which is
        // what keeps `"a  b"` three units instead of one.
        if space || !(continues && word) {
            self.snapshot();
        }
        self.coalesce_undo = word || space;
        self.insert_at_cursor(text);
    }

    fn insert_at_cursor(&mut self, text: &str) {
        self.preferred_col = None;
        for (i, part) in text.split('\n').enumerate() {
            if i > 0 {
                self.newline_no_snapshot();
            }
            let byte = self.char_to_byte(self.cursor_col);
            self.current_mut().insert_str(byte, part);
            self.cursor_col += part.chars().count();
        }
        self.refresh_suggestions(false);
    }

    fn char_to_byte(&self, col: usize) -> usize {
        self.current()
            .char_indices()
            .nth(col)
            .map(|(b, _)| b)
            .unwrap_or(self.current().len())
    }

    fn newline_no_snapshot(&mut self) {
        let byte = self.char_to_byte(self.cursor_col);
        let rest = self.current()[byte..].to_string();
        self.current_mut().truncate(byte);
        self.lines.insert(self.cursor_line + 1, rest);
        self.cursor_line += 1;
        self.cursor_col = 0;
    }

    /// Whether the character before the cursor is a backslash, the
    /// terminal-without-Shift+Enter workaround's trigger.
    fn cursor_preceded_by_backslash(&self) -> bool {
        self.cursor_col > 0 && self.current().chars().nth(self.cursor_col - 1) == Some('\\')
    }

    /// Insert a newline.
    pub fn newline(&mut self) {
        self.preferred_col = None;
        self.snapshot();
        self.newline_no_snapshot();
        self.clear_suggestions();
    }

    /// Delete the character before the cursor.
    pub fn backspace(&mut self) {
        self.preferred_col = None;
        // A chip delete changes the registry, so the step carries it (gh #381 gap 3);
        // otherwise a plain snapshot - the registry cannot have changed.
        if self.cursor_col > 0 && self.chip_at_cursor() {
            self.snapshot_with_chips();
        } else {
            self.snapshot();
        }
        if self.cursor_col > 0 {
            // A paste chip is deleted whole (gh #381 gap 2): one Backspace on a
            // chip's `]` used to leave `[paste #1 +123 lines`, which no longer
            // matches the marker pattern - so `expand_paste_markers` passed it to
            // the **model** literally. Removing the span makes that unreachable
            // rather than repaired after the fact.
            // The span removed is the **chip** when the caret is on one, not
            // `boundary..cursor`: from *inside* a chip, Backspace must take the whole
            // thing rather than the characters to its left, which is what left
            // `#1 +12 lines]` behind in the first place.
            let line = self.current().clone();
            let boundary = Self::atomic_boundary_left(&line, self.cursor_col);
            let removed_chip = Self::chip_span(&line, self.cursor_col);
            let (from, to) = match removed_chip {
                Some((start, end)) => (start, end),
                None => (boundary, self.cursor_col),
            };
            let end = self.char_to_byte(to);
            let start = self.char_to_byte(from);
            self.current_mut().replace_range(start..end, "");
            self.cursor_col = from;
            if removed_chip.is_some() {
                self.renumber_pastes();
            }
        } else if self.cursor_line > 0 {
            let current = self.lines.remove(self.cursor_line);
            self.cursor_line -= 1;
            self.cursor_col = self.lines[self.cursor_line].chars().count();
            self.current_mut().push_str(&current);
        }
        self.refresh_suggestions(false);
    }

    /// Delete the character after the cursor.
    pub fn delete_forward(&mut self) {
        self.preferred_col = None;
        if self.chip_at_cursor() {
            self.snapshot_with_chips();
        } else {
            self.snapshot();
        }
        let len = self.current().chars().count();
        if self.cursor_col < len {
            // A paste chip is deleted whole (gh #381 gap 2); otherwise the whole
            // cluster (pi's snap).
            // A chip goes whole, including when the caret is inside it (gh #381).
            let line = self.current().clone();
            let boundary = Self::atomic_boundary_right(&line, self.cursor_col);
            let removed_chip = Self::chip_span(&line, self.cursor_col);
            let (from, to) = match removed_chip {
                Some((start, end)) => (start, end),
                None => (self.cursor_col, boundary),
            };
            let start = self.char_to_byte(from);
            let end = self.char_to_byte(to);
            self.current_mut().replace_range(start..end, "");
            self.cursor_col = start.min(self.cursor_col);
            if removed_chip.is_some() {
                self.renumber_pastes();
            }
        } else if self.cursor_line + 1 < self.lines.len() {
            let next = self.lines.remove(self.cursor_line + 1);
            self.current_mut().push_str(&next);
        }
        self.refresh_suggestions(false);
    }

    /// Undo the last change.
    pub fn undo(&mut self) {
        self.preferred_col = None;
        if let Some(entry) = self.undo.pop() {
            self.lines = entry.lines;
            self.cursor_line = entry.cursor_line.min(self.lines.len() - 1);
            self.cursor_col = entry.cursor_col;
            // A step that changed the registry restores it too (gh #381 gap 3).
            // Without this the marker text came back with an empty registry and
            // expanded to nothing - the corruption this gap is about.
            if let Some(pastes) = entry.chips {
                self.pastes = pastes;
            }
        }
        // Gh #638: **an undo is a mutation like any other**, so the popup's span is
        // re-derived from the text at the caret. Skipping this left the popup
        // describing a prefix the buffer no longer had, and the next `Tab`
        // computed its replacement from the stale length - deleting characters
        // *before* the `@` (`"check @ma"` → undo → Tab → `"chec@src/main.rs"`).
        self.refresh_suggestions(false);
    }

    /// Move the cursor left.
    pub fn cursor_left(&mut self) {
        self.preferred_col = None;
        if self.cursor_col > 0 {
            // A paste chip is one unit; otherwise grapheme-snapped (pi).
            let line = self.current().clone();
            self.cursor_col = Self::atomic_boundary_left(&line, self.cursor_col);
        } else if self.cursor_line > 0 {
            self.cursor_line -= 1;
            self.cursor_col = self.current().chars().count();
        }
        self.refresh_or_close_suggestions();
    }

    /// Move the cursor right.
    pub fn cursor_right(&mut self) {
        self.preferred_col = None;
        if self.cursor_col < self.current().chars().count() {
            // A paste chip is one unit; otherwise grapheme-snapped (pi).
            let line = self.current().clone();
            self.cursor_col = Self::atomic_boundary_right(&line, self.cursor_col);
        } else if self.cursor_line + 1 < self.lines.len() {
            self.cursor_line += 1;
            self.cursor_col = 0;
        }
        self.refresh_or_close_suggestions();
    }

    /// Move the cursor up a VISUAL row (gh #28), keeping the sticky visual
    /// column - pi's vertical movement over `buildVisualLineMap`'s rows.
    /// Inside the buffer first, and into history only at the boundary pi
    /// defines (`editor.ts` cursorUp): on the first row when the buffer is
    /// empty, when already browsing history, or with the caret at column 0.
    /// Anywhere else on the first row it jumps to the start of the line
    /// instead (issue #12).
    pub fn cursor_up(&mut self) {
        let rows = self.visual_rows();
        let current = editor_rows::find_visual_row(&rows, self.cursor_line, self.cursor_col);
        if current > 0 {
            let preferred = *self
                .preferred_col
                .get_or_insert(self.cursor_col.saturating_sub(rows[current].start));
            self.move_to_visual_row(&rows, current - 1, preferred);
        } else {
            let empty = self.lines.len() == 1 && self.lines[0].is_empty();
            let at_start = self.cursor_col == 0;
            if (empty || self.history_index.is_some() || at_start) && !self.history.is_empty() {
                if self.history_index.is_none() {
                    self.draft = self.text();
                    self.history_index = Some(self.history.len());
                }
                if let Some(idx) = self.history_index
                    && idx > 0
                {
                    self.history_index = Some(idx - 1);
                    // Gh #381 gap 5: restore the marker form **and** its payloads -
                    // the text alone cannot reconstruct them, so a plain `set_text`
                    // would leave dead markers that expand to nothing.
                    let entry = &self.history[idx - 1];
                    let (text, pastes) = (entry.text.clone(), entry.pastes.clone());
                    self.set_text_with_pastes(&text, pastes);
                    // Gh #382: Up recall lands at the entry's start, so the next
                    // Up keeps travelling history rather than walking the entry's
                    // lines first.
                    self.cursor_line = 0;
                    self.cursor_col = 0;
                }
            } else {
                // pi: top line, not browsing, caret off the start - move to
                // the start of the line, do not jump into history.
                self.cursor_col = 0;
                self.preferred_col = None;
            }
        }
        // Gh #382 gap 2: a move re-derives the popup. pi's `moveCursor` tail covers
        // both axes with one statement (`editor.ts:1946-1956`), so Up/Down refreshing is
        // the same rule as Left/Right rather than a second one.
        self.refresh_or_close_suggestions();
    }

    /// Move the cursor down a VISUAL row (gh #28), keeping the sticky
    /// visual column. Inside the buffer first, then - only while already
    /// browsing - through history (`editor.ts` cursorDown). At the buffer's
    /// last row without a history open, pi jumps to the end of the line.
    pub fn cursor_down(&mut self) {
        let rows = self.visual_rows();
        let current = editor_rows::find_visual_row(&rows, self.cursor_line, self.cursor_col);
        if current + 1 < rows.len() {
            let preferred = *self
                .preferred_col
                .get_or_insert(self.cursor_col.saturating_sub(rows[current].start));
            self.move_to_visual_row(&rows, current + 1, preferred);
        } else if let Some(idx) = self.history_index {
            if idx + 1 < self.history.len() {
                self.history_index = Some(idx + 1);
                let entry = &self.history[idx + 1];
                let (text, pastes) = (entry.text.clone(), entry.pastes.clone());
                self.set_text_with_pastes(&text, pastes);
                // Gh #382: Down recall lands at the entry's end (set_text's
                // placement), which is also how the draft resumes below.
            } else {
                self.history_index = None;
                let draft = self.draft.clone();
                self.set_text(&draft);
            }
        } else {
            // pi: bottom line, no history open - end of the line.
            self.cursor_col = self.current().chars().count();
            self.preferred_col = None;
        }
        self.refresh_or_close_suggestions();
    }

    /// Move the cursor by a page of visual rows (gh #375's
    /// `tui.editor.pageUp`/`pageDown` handlers), clamping at the buffer ends.
    pub fn cursor_page(&mut self, direction: i32) {
        const EDITOR_PAGE_ROWS: usize = 10;
        let rows = self.visual_rows();
        if rows.is_empty() {
            return;
        }
        let current = editor_rows::find_visual_row(&rows, self.cursor_line, self.cursor_col);
        let delta = direction.signum() as isize * EDITOR_PAGE_ROWS as isize;
        let target = current.saturating_add_signed(delta).min(rows.len() - 1);
        let preferred = *self
            .preferred_col
            .get_or_insert(self.cursor_col.saturating_sub(rows[current].start));
        self.move_to_visual_row(&rows, target, preferred);
    }

    /// Move the cursor to the line start.
    pub fn cursor_line_start(&mut self) {
        self.preferred_col = None;
        self.cursor_col = 0;
    }

    /// Move the cursor to the line end.
    pub fn cursor_line_end(&mut self) {
        self.preferred_col = None;
        self.cursor_col = self.current().chars().count();
    }

    /// Move the cursor one word left (gh #383 gap 1).
    ///
    /// One segment: whitespace first, then a run of whatever class follows - a word, or
    /// a punctuation run such as `...` or `()->` which moves as a single unit.
    pub fn cursor_word_left(&mut self) {
        self.preferred_col = None;
        let chars: Vec<char> = self.current().chars().collect();
        self.cursor_col = crate::engine::text::word_start_before(&chars, self.cursor_col);
    }

    /// Move the cursor one word right (gh #383 gap 1): the mirror of
    /// [`Self::cursor_word_left`].
    pub fn cursor_word_right(&mut self) {
        self.preferred_col = None;
        let chars: Vec<char> = self.current().chars().collect();
        self.cursor_col = crate::engine::text::word_end_after(&chars, self.cursor_col);
    }

    fn text_before_cursor(&self) -> String {
        let byte = self.char_to_byte(self.cursor_col);
        self.current()[..byte].to_string()
    }

    /// Place the caret from a mouse click at editor-local `(col, row)`
    /// (gh #165, pi's editor click-to-place): the row walks the visual
    /// rows the last render laid out (wrap-aware, so a click on a
    /// continuation row lands inside the same logical line), and the
    /// column walks character cells past the padding, snapping into a
    /// wide glyph's start and clamping to the row's end. Returns where
    /// the caret landed, or `None` when the click falls outside the
    /// buffer - the caller still focuses the editor then (pi focuses on
    /// clicks above and below the text too).
    pub fn handle_click(&mut self, col: usize, row: usize) -> Option<(usize, usize)> {
        let rows = self.visual_rows();
        let visual = rows.get(row)?;
        let line = self.lines.get(visual.line)?.clone();
        let chars: Vec<char> = line.chars().collect();
        let target = col.saturating_sub(self.padding_x.min(3));
        let mut width = 0usize;
        let mut consumed = 0usize;
        for (index, char) in chars
            .iter()
            .enumerate()
            .skip(visual.start)
            .take(visual.end.saturating_sub(visual.start))
        {
            let cell = visible_width(&char.to_string());
            if target < width + cell {
                break;
            }
            width += cell;
            consumed = index + 1;
        }
        self.cursor_line = visual.line;
        // A click is a horizontal move: the sticky column clears.
        self.preferred_col = None;
        // Gh #382 gap 3: a **non-last** visual row's `end` is the *next* row's start,
        // so a click on this row's last cell used to place the caret at a column that
        // belongs to the following row - one row low, visibly. pi's rule
        // (`editor.ts:688`): `last ? len : len - 1`.
        //
        // The last row keeps `len`, which is what lets a click past the end of the
        // buffer reach the end - applying the clamp unconditionally would pin the caret
        // one character short of it.
        // `is_last_row_of_line` is the same predicate the wrapper and the caret use,
        // so "last" here cannot drift from "last" there.
        let limit = if editor_rows::is_last_row_of_line(&rows, row) {
            visual.end
        } else {
            visual.end.saturating_sub(1)
        };
        let clamped = consumed.min(chars.len()).min(limit);
        // Gh #382: clamping a non-last row to `end - 1` can still land inside a
        // multi-codepoint last grapheme, and a chip is one unit. Snap to the
        // grapheme start (then out of a chip) so the caret is on the row's last
        // grapheme, never inside it or on the next row.
        let snapped = Self::cluster_start_at(&line, clamped);
        self.cursor_col = Self::snap_out_of_chip(&line, snapped);
        // Gh #382 gap 2: click-to-place is a caret move too, so an open popup
        // re-derives at the clicked position or closes when no token is there.
        self.refresh_or_close_suggestions();
        Some((self.cursor_line, self.cursor_col))
    }

    /// Handle a raw key sequence. Returns what happened.
    pub fn handle_key(&mut self, data: &str) -> EditorEvent {
        // Every key ends the previous coalescing run; the typed-insert path
        // re-arms it (pi coalesces consecutive word characters).
        let continues_undo = self.coalesce_undo;
        self.coalesce_undo = false;
        // Gh #383 gap 2: the yank state is captured here and cleared, exactly like
        // `kill_run` below, so a pop knows whether it follows a yank.
        let continues_yank = self.last_yank;
        self.last_yank = false;
        // A kill run is the previous key's state; the kill helpers consume
        // it through `kill_run` and re-arm `last_kill` for the next key.
        self.kill_run = self.last_kill;
        self.last_kill = false;
        let kb = self.keybindings.clone();

        // Bracketed paste (the shared primitive, R1).
        if let Some(content) = crate::widgets::paste::bracketed_paste_content(data) {
            self.insert_paste(content);
            return EditorEvent::Changed;
        }

        // Jump mode (R7): the next printable character is the target.
        if let Some(forward) = self.jump_pending {
            self.jump_pending = None;
            if let Some(ch) = printable_char(data) {
                self.jump_to_char(ch, forward);
            }
            return EditorEvent::Changed;
        }

        // Autocomplete popup navigation takes priority when open (pi's
        // editor.ts): Escape cancels, Tab applies and closes, Enter applies
        // and - for a slash-command prefix - falls through to submit.
        if self.suggestions.is_some() {
            if kb.matches(data, "tui.select.cancel") {
                self.clear_suggestions();
                return EditorEvent::Dismissed;
            }
            if kb.matches(data, "tui.select.up") || kb.matches(data, "tui.editor.cursorUp") {
                self.move_suggestion(-1);
                return EditorEvent::Changed;
            }
            if kb.matches(data, "tui.select.down") || kb.matches(data, "tui.editor.cursorDown") {
                self.move_suggestion(1);
                return EditorEvent::Changed;
            }
            let page = self.max_visible.max(1) as i32;
            if kb.matches(data, "tui.select.pageUp") {
                self.move_suggestion(-page);
                return EditorEvent::Changed;
            }
            if kb.matches(data, "tui.select.pageDown") {
                self.move_suggestion(page);
                return EditorEvent::Changed;
            }
            if kb.matches(data, "tui.input.tab") {
                // The accept verdict decides whether the popup survives: a
                // directory re-queries and stays open for drilling (gh #380).
                self.accept_suggestion();
                return EditorEvent::Changed;
            }
            if kb.matches(data, "tui.select.confirm") {
                let before_text = self.text_before_cursor();
                let trimmed = before_text.trim_start();
                // Only a slash-command *name* submits on Enter. A path or
                // argument menu whose prefix happens to start with `/` closes
                // instead (pi's `isInSlashCommandNameContext`).
                let slash_command = trimmed.starts_with('/') && !trimmed.contains(' ');
                let before = self.text();
                self.accept_suggestion();
                // A slash command falls through to submit (pi's behavior),
                // and so does an accept that changed nothing (the token was
                // already complete): otherwise Enter would appear dead.
                if !slash_command && self.text() != before {
                    return EditorEvent::Changed;
                }
            }
        }

        // Newline, checked BEFORE submit (pi's order, `editor.ts`): a bare
        // LF is Ctrl+J in every dialect, and a terminal that cannot report
        // Shift+Enter still sends one of these spellings. pi's condition
        // set is reproduced literally, including the raw sequences its
        // `matchesKey` layer would otherwise normalize away.
        if kb.matches(data, "tui.input.newLine")
            || (data.starts_with('\n') && data.len() > 1)
            || data == "\x1b\r"
            || data == "\x1b[13;2~"
            || (data.len() > 1 && data.contains('\x1b') && data.contains('\r'))
            || data == "\n"
        {
            self.newline();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.input.submit") {
            // Workaround for terminals without Shift+Enter support: a `\`
            // typed before Enter inserts a newline instead of submitting. Checked
            // **first**, so the gesture keeps its meaning (the backslash is consumed).
            if self.cursor_preceded_by_backslash() {
                self.backspace();
                self.newline();
                return EditorEvent::Changed;
            }
            // Gh #367: on a Shift-blind terminal `\r` is what both keys produce, so
            // prefer the recoverable outcome (a newline). Scoped to the detection.
            // Windows is not in that policy - its console latches `SHIFT_PRESSED`
            // beside the keystroke, so a real `Shift+Enter` is recognised here.
            if self.enter_inserts_newline || crate::engine::sys::shift_was_held_on_enter() {
                self.newline();
                return EditorEvent::Changed;
            }
            // `submit` returns the expanded text (its paste markers become
            // their content) and resets the buffer; use its value rather
            // than reading the buffer first, which would keep a marker.
            let text = self.submit();
            return EditorEvent::Submitted(text);
        }
        if kb.matches(data, "tui.input.tab") {
            self.refresh_suggestions(true);
            // pi applies silently when force+Tab yields exactly one item
            // (`editor.md` §8), so a single candidate needs one Tab, not two.
            if self
                .suggestions
                .as_ref()
                .is_some_and(|s| s.items.len() == 1)
            {
                self.accept_suggestion();
            }
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.deleteCharBackward") {
            self.backspace();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.deleteCharForward") {
            self.delete_forward();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.deleteWordBackward") {
            self.delete_word_backward();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.deleteToLineEnd") {
            self.delete_to_line_end();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.deleteToLineStart") {
            self.delete_to_line_start();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.deleteWordForward") {
            self.delete_word_forward();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.yankPop") {
            // The captured fact is what makes it a pop rather than a second yank.
            self.last_yank = continues_yank;
            self.yank_pop();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.yank") {
            self.yank();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.undo") {
            self.undo();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.pageUp") {
            self.cursor_page(-1);
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.pageDown") {
            self.cursor_page(1);
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.cursorLeft") {
            self.cursor_left();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.cursorRight") {
            self.cursor_right();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.cursorUp") {
            self.cursor_up();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.cursorDown") {
            self.cursor_down();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.cursorLineStart") {
            self.cursor_line_start();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.cursorLineEnd") {
            self.cursor_line_end();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.cursorWordLeft") {
            self.cursor_word_left();
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.cursorWordRight") {
            self.cursor_word_right();
            return EditorEvent::Changed;
        }
        // Gh #383 gap 3: **a re-press already cancels**, and the mechanism is the
        // jump-mode arm above, not this one: with `jump_pending` set, the next key is
        // consumed there, and a non-printable key (the hotkey itself) leaves the mode
        // abandoned (`jump_pending = None` with nothing inserted). So the arms below
        // only ever *arm* the mode; adding a second "cancel" here was dead code
        // (mutant-verified: reverting it left the row green, because the mode arm
        // had already cleared the flag).
        if kb.matches(data, "tui.editor.jumpForward") {
            self.jump_pending = Some(true);
            return EditorEvent::Changed;
        }
        if kb.matches(data, "tui.editor.jumpBackward") {
            self.jump_pending = Some(false);
            return EditorEvent::Changed;
        }

        // Printable insertion (including Kitty CSI-u decoding).
        if let Some(text) = crate::engine::keys::decode_printable_key(data) {
            self.insert_typed(&text, continues_undo);
            return EditorEvent::Changed;
        }
        if let Some(key) = crate::engine::keys::parse_key(data) {
            if key == "space" {
                self.insert_typed(" ", continues_undo);
                return EditorEvent::Changed;
            }
            if key.chars().count() == 1 && !key.starts_with("ctrl+") {
                self.insert_typed(&key, continues_undo);
                return EditorEvent::Changed;
            }
        }
        EditorEvent::None
    }

    /// Render the buffer at a width. The caret is *painted into the row*
    /// (pi's model, `editor.md` §5): the grapheme cluster under it in
    /// reverse video, an end-of-line caret as a reverse-video space, and
    /// the zero-width `CURSOR_MARKER` immediately before either form, so
    /// the engine can still position the (hidden) hardware cursor for IME
    /// candidate windows while the painted caret is what the user sees.
    ///
    /// The cursor is cluster-snapped and row-boundary-snapped exactly as
    /// pi's `layoutText`: on a middle wrapped row the caret sits strictly
    /// inside it (a boundary lands at the start of the next row), and only
    /// the line's last row owns the end-of-line position.
    pub fn render(&self, width: u16) -> Vec<String> {
        // gh #28: the rows drawn here are the rows Up/Down walk, so the
        // geometry is recorded once, here, for both.
        // Gh #82: the padding spends width first (so wraps agree with
        // the walk), then prefixes every row; the marker rides inside,
        // so the hardware cursor follows it.
        let pad = self.padding_x.min(3);
        let inner = width.saturating_sub(pad as u16);
        self.last_width.set(inner);
        let rows = editor_rows::visual_rows(&self.lines, inner as usize);
        let prefix = " ".repeat(pad);
        let mut out: Vec<String> = Vec::with_capacity(rows.len());
        let mut cursor_placed = false;
        for (position, row) in rows.iter().enumerate() {
            let line = &self.lines[row.line];
            let text = row.text(line);
            let mut rendered = text.to_string();
            if row.line == self.cursor_line
                && !cursor_placed
                && self.cursor_col >= row.start
                && (self.cursor_col < row.end
                    || (editor_rows::is_last_row_of_line(&rows, position)
                        && self.cursor_col == row.end))
            {
                rendered = self.paint_caret_into_row(text, row, line);
                cursor_placed = true;
            }
            out.push(format!("{prefix}{rendered}"));
        }
        if !cursor_placed
            && let Some(index) = rows.iter().rposition(|row| row.line == self.cursor_line)
            && let Some(last) = out.get_mut(index)
        {
            // Safety net: the caret has no row of its own (a position the
            // map could not resolve). Park it at its line's end anyway.
            last.push_str(CURSOR_MARKER);
            if self.paint_caret {
                // Gh #371 bug 2: same rule for the parked caret.
                last.push_str("\x1b[7m \x1b[27m");
            }
        }
        out
    }

    /// The buffer's visual rows at the width it was last rendered at (gh
    /// #28's navigation geometry). `0` before the first render: no wrap, so
    /// one row per logical line and movement behaves as it always did.
    fn visual_rows(&self) -> Vec<editor_rows::VisualRow> {
        editor_rows::visual_rows(&self.lines, self.last_width.get() as usize)
    }

    /// Land on a visual row keeping the sticky *visual* column, clamped to
    /// the row's own end (pi's "target too short: target end") - except on
    /// a line's last row, which runs to the line's end.
    fn move_to_visual_row(
        &mut self,
        rows: &[editor_rows::VisualRow],
        target: usize,
        preferred: usize,
    ) {
        let row = rows[target];
        let line = self.lines[row.line].clone();
        let line_chars = line.chars().count();
        let limit = if editor_rows::is_last_row_of_line(rows, target) {
            line_chars
        } else {
            // Gh #382: a non-last row's `end` is the next row's start, so the
            // vertical target clamps to this row's last grapheme, not column 0
            // of the following row.
            row.end.saturating_sub(1)
        };
        self.cursor_line = row.line;
        let landed = (row.start + preferred).min(limit);
        // A chip is one unit vertically too (gh #381 gap 1): landing inside it
        // would put the caret on text the user never typed. Snap to the grapheme
        // start first, then to the chip's start; `preferred_col` still holds the
        // column the user was aiming at, so moving back restores it (pi's
        // `snappedFromCursorCol`).
        let snapped = Self::cluster_start_at(&line, landed);
        self.cursor_col = Self::snap_out_of_chip(&line, snapped);
    }

    /// The visible popup window into the suggestions (gh #175): pi's
    /// `select-list` rolling viewport (`getVisibleRange`) around the
    /// selection, at most [`AUTOCOMPLETE_MAX_VISIBLE`] rows, so the
    /// dock never pushes the editor and footer offscreen. `None` when
    /// the popup is closed or empty.
    pub fn popup_window(&self) -> Option<(usize, usize)> {
        let total = self.suggestions.as_ref()?.items.len();
        if total == 0 {
            return None;
        }
        // Gh #82: the host syncs the cap from config; the floor
        // keeps a zero (or a hostile value) away from the popup.
        let max = self.max_visible.max(1).min(total);
        let start = self
            .suggestion_index
            .saturating_sub(max / 2)
            .min(total.saturating_sub(max));
        Some((start, (start + max).min(total)))
    }

    /// The scroll hint for a truncated popup (gh #175): `None` when
    /// every offer fits the window.
    pub fn popup_hint(&self) -> Option<String> {
        let total = self.suggestions.as_ref()?.items.len();
        let (start, end) = self.popup_window()?;
        if total <= end - start {
            return None;
        }
        Some(match (start, total - end) {
            (0, down) => format!("  ↓ {down} more"),
            (up, 0) => format!("  ↑ {up} more"),
            (up, down) => format!("  ↑ {up} · ↓ {down} more"),
        })
    }

    /// Render the autocomplete popup (to be placed near the editor):
    /// the window rows only (see [`Self::popup_window`]); the caller
    /// highlights the selected row and appends [`Self::popup_hint`].
    pub fn render_popup(&self, width: u16) -> Vec<String> {
        let Some(s) = &self.suggestions else {
            return Vec::new();
        };
        let Some((start, end)) = self.popup_window() else {
            return Vec::new();
        };
        let width = width as usize;
        // Gh #386 gap 1a: one measured column for the whole list (pi's
        // `getPrimaryColumnWidth`), not a per-row `"  " + desc`. See
        // `popup_layout` for the rule and its two thresholds.
        let visible = &s.items[start..end];
        let column = popup_layout::primary_column_width(visible);
        visible
            .iter()
            .enumerate()
            .map(|(k, item)| {
                popup_layout::row(item, start + k == self.suggestion_index, width, column)
            })
            .collect()
    }

    /// Whether the row at `index` renders dimmed (gh #408 rule 5): an
    /// `(unavailable)` row is information, not a choice, so the popup must not
    /// offer it as though it were selectable.
    pub fn suggestion_is_dim(&self, index: usize) -> bool {
        self.suggestions
            .as_ref()
            .and_then(|s| s.items.get(index))
            .is_some_and(|item| item.dim)
    }

    /// The visible width of the widest buffer line.
    pub fn max_width(&self) -> usize {
        self.lines
            .iter()
            .map(|l| visible_width(l))
            .max()
            .unwrap_or(0)
    }
}

/// Whether a typed character continues an undo-coalescing run: pi merges
/// consecutive word characters and treats anything else as a boundary.
fn is_undo_word_char(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The single printable character a key inserts, for jump mode (R7).
fn printable_char(data: &str) -> Option<char> {
    if let Some(text) = crate::engine::keys::decode_printable_key(data) {
        return text.chars().next();
    }
    let key = crate::engine::keys::parse_key(data)?;
    if key == "space" {
        return Some(' ');
    }
    if key.chars().count() == 1 && !key.starts_with("ctrl+") {
        return key.chars().next();
    }
    None
}

#[path = "editor_atomic.rs"]
mod atomic;
#[cfg(test)]
#[path = "editor_atomic_caret_tests.rs"]
mod atomic_caret_tests;
#[cfg(test)]
#[path = "editor_atomic_tests.rs"]
mod atomic_tests;
#[cfg(test)]
#[path = "editor_seams_tests.rs"]
mod seams_tests;
// Gh #383 gaps 2/4: the kill ring and its forward half (gate 11's ceiling).
#[path = "editor_kill.rs"]
mod kill_ring;
// Gh #383 gap 3: jump mode's search (same ceiling, same reason).
#[path = "editor_jump.rs"]
mod jump;
#[path = "editor_suggestions.rs"]
mod suggestions;
#[cfg(test)]
#[path = "editor_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "editor_window_tests.rs"]
mod window_tests;
// Gh #638: a non-typing mutation must not leave the popup describing old text.
#[cfg(test)]
#[path = "editor_history_tests.rs"]
mod history_tests;
#[cfg(test)]
#[path = "editor_undo_suggestions_tests.rs"]
mod undo_suggestions_tests;

#[cfg(test)]
#[path = "popup_column_tests.rs"]
mod popup_column_tests;
