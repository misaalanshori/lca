//! The composer's rendered rows (gh #407 §4.4): the app editor, or the
//! declared `editor-component` override's rows when one is installed.
//!
//! The seam is pull-shaped and **render-only**: the host keeps the app
//! `Editor` as the owner of the draft, undo/kill history, every key, the
//! autocomplete popup, the paste tiers, the focus baton and the IME caret
//! marker. A guest is asked for body rows from a [`Composer`] snapshot, its
//! first valid arena replaces the app editor's visible rows for that frame,
//! and a refusal/invalid tree/trap leaves the app editor in place for that
//! frame only. Because the app editor is never swapped or rebuilt, switching
//! the override (or `/reload` disabling it) cannot lose what was typed.

use lca_protocol::Composer;
use lca_tui::engine::core::CURSOR_MARKER;
use lca_tui::engine::text::{extract_ansi_code, truncate_to_width, visible_width};

use crate::chat::Chat;
use crate::widget_lines;

/// Insert the zero-width IME caret marker at `col` cells into `row`, keeping
/// SGR codes in place; past the row's end it appends at the end.
fn insert_cursor_marker(row: &str, col: usize) -> String {
    if col == 0 {
        return format!("{CURSOR_MARKER}{row}");
    }
    let mut out = String::new();
    let mut current = 0usize;
    let mut i = 0usize;
    while i < row.len() {
        if let Some((_, len)) = extract_ansi_code(row, i) {
            out.push_str(&row[i..i + len]);
            i += len;
            continue;
        }
        let Some(ch) = row[i..].chars().next() else {
            break;
        };
        if current >= col {
            out.push_str(CURSOR_MARKER);
            out.push_str(&row[i..]);
            return out;
        }
        out.push(ch);
        current += visible_width(&ch.to_string());
        i += ch.len_utf8();
    }
    out.push_str(CURSOR_MARKER);
    out
}

impl Chat {
    /// The composer's row cap (gh #388 gap 1, pi's `editor.ts` rule): 30% of
    /// the terminal's rows, never fewer than five. The app editor clamps its
    /// own content to it; a declared override may fill it too.
    pub(crate) fn editor_row_budget(&self) -> usize {
        let rows = self.world.size.1 as usize;
        (rows * 3 / 10).max(5)
    }

    /// The composer body rows the last painted frame drew at `width`, or
    /// `fallback` before any frame painted at that width (gh #407 §4.4).
    /// One height rule for `editor_rect`, `popup_rect` and `composer_height`,
    /// so an override's rows and the app editor's cannot disagree with the
    /// frame about where the composer starts.
    pub(crate) fn painted_composer_rows(&self, width: u16, fallback: usize) -> usize {
        match self.composer_painted.get() {
            Some((painted_width, rows)) if painted_width == width => rows,
            _ => fallback,
        }
    }

    /// One frame's composer body rows at `width` (already the inner editor
    /// width), `visible` rows from `hidden_above`, and whether the composer
    /// owns the keyboard. `app_rows` is the app editor's rendered rows for
    /// this width; it is both the fallback and the caret/cursor source.
    pub(crate) fn composer_rows(
        &self,
        width: usize,
        visible: usize,
        hidden_above: usize,
        composer_owns: bool,
        app_rows: &[String],
    ) -> Vec<String> {
        let fallback: Vec<String> = app_rows
            .iter()
            .skip(hidden_above)
            .take(visible)
            .map(|row| {
                if !composer_owns {
                    row.replace(CURSOR_MARKER, "")
                } else {
                    row.clone()
                }
            })
            .collect();
        let Some(render) = &self.world.options.editor_component else {
            return fallback;
        };
        let budget = self.editor_row_budget();
        let target = budget.max(1);

        // The snapshot: the app editor's text and the caret's position inside
        // the visible window. The guest displays them; it cannot edit them.
        let (abs_row, cursor_col) = app_rows
            .iter()
            .enumerate()
            .find_map(|(index, row)| {
                row.find(CURSOR_MARKER)
                    .map(|at| (index, visible_width(&row[..at])))
            })
            .unwrap_or((hidden_above, 0));
        let composer = Composer {
            text: self.editor.text(),
            cursor_row: u32::try_from(abs_row.saturating_sub(hidden_above)).unwrap_or(u32::MAX),
            cursor_col: u32::try_from(cursor_col).unwrap_or(u32::MAX),
            width: u32::try_from(width).unwrap_or(u32::MAX),
            max_rows: u32::try_from(budget).unwrap_or(u32::MAX),
            focused: composer_owns,
        };

        // The first valid arena wins; a refusal or an invalid tree is a
        // per-call fallback to the app editor (the extension stays enabled).
        let mut chosen = None;
        for (_extension, answer) in render(&composer) {
            let Ok(tree) = answer else {
                continue;
            };
            if tree.validate().is_ok() {
                chosen = Some(tree);
                break;
            }
        }
        let Some(tree) = chosen else {
            return fallback;
        };

        let offsets = std::collections::HashMap::new();
        let ctx = crate::ext_widgets::widget_ctx(&self.theme, "composer", width, &offsets);
        let mut rows: Vec<String> = widget_lines(&tree.nodes, &ctx)
            .into_iter()
            .take(target)
            .map(|row| {
                let row = row.replace(CURSOR_MARKER, "");
                truncate_to_width(&row, width, "…", false)
            })
            .collect();
        if rows.is_empty() {
            // A valid-but-empty layout is the same fallback as a refusal.
            return fallback;
        }
        if composer_owns {
            let row = (composer.cursor_row as usize).min(rows.len().saturating_sub(1));
            if let Some(line) = rows.get_mut(row) {
                *line = insert_cursor_marker(line, composer.cursor_col as usize);
            }
        }
        rows
    }
}
