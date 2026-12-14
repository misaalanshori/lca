//! The picker's rows and the names they carry (gh #395 slice 4): the row budget,
//! the `all` scope's project column, the scope header, and the one session-name
//! rule the picker and `/rename` share.
//!
//! Split out of `resume.rs` at gate 11; every public name is re-exported, so
//! `crate::resume::session_name` and `crate::resume::search_row_with` are the paths
//! they always were.

use lca_tui::engine::text::{truncate_to_width, visible_width};

use super::SessionEntry;
use super::tree::connector_capped;

/// The longest session name the interface accepts, in characters (gh #395
/// slice 4).
///
/// A name is painted in a row, a tab title, a notice and an exported page, so it
/// is bounded rather than trusted: 120 characters is far more than a title a
/// reader scans and far less than what would make those surfaces useless. The
/// limit is a **character** count, not bytes, so a name of non-ASCII text is not
/// refused early.
pub const MAX_SESSION_NAME: usize = 120;

/// Validate a session name: trimmed, non-empty, bounded, control characters
/// escaped (gh #395 slice 4).
///
/// **One function for the picker's `Ctrl+R` and the `/rename` command**, because
/// two rules for one field is how the inline input and the command drift apart
/// (the gh #456 rule). Names are deliberately **not unique**: a session's id is
/// its identity, two sessions may honestly share a title, and refusing a
/// duplicate would make a fork's inherited name un-editable.
///
/// The error copy says what to do, not what the subsystem called the failure.
pub fn session_name(input: &str) -> Result<String, String> {
    let name = crate::state::sanitize_block(input.trim());
    if name.is_empty() {
        return Err(
            "a session name cannot be empty - type a name, or esc to keep the old one".to_string(),
        );
    }
    let chars = name.chars().count();
    if chars > MAX_SESSION_NAME {
        return Err(format!(
            "a session name is at most {MAX_SESSION_NAME} characters - this one is {chars}"
        ));
    }
    Ok(name)
}

/// The widest the project column may get in the `all` scope (gh #395 slice 4).
///
/// A project path is one of the row's right-hand fields, and they never
/// truncate (see the module doc's budget), so an unbounded path would eat the
/// title entirely on a narrow pane. The column keeps the deepest components -
/// the ones that tell two checkouts apart - and marks the cut with `…`.
const PROJECT_CELLS: usize = 24;

/// Shorten a project path to `max` cells, keeping its **tail**.
///
/// The head of a path (`/home/debian/projects/`) is the same for every row and
/// says nothing; the last component is what distinguishes `lca` from `pi`. A
/// path that fits is returned unchanged so the common case carries no marker.
pub(super) fn shorten_project(project: &str, max: usize) -> String {
    if visible_width(project) <= max {
        return project.to_string();
    }
    let mut kept = String::new();
    for c in project.chars().rev() {
        // Two cells are reserved for `…/`, and the path's own tail is what
        // distinguishes two checkouts (`…/projects/lca`).
        let mut candidate = String::with_capacity(1 + c.len_utf8() + kept.len());
        candidate.push(c);
        candidate.push_str(&kept);
        if visible_width(&candidate) + 2 > max {
            break;
        }
        kept = candidate;
    }
    // Cut on a **separator** where one is in reach: `…ome/debian/projects/lca`
    // reads like a typo, and a path's components are its units.
    match kept.find('/') {
        Some(at) => format!("…/{}", &kept[at + 1..]),
        None => format!("…{kept}"),
    }
}

/// The row's fixed left furniture: `" > "` or `"   "` (cursor cell + pads).
const CURSOR_CELLS: usize = 3;
/// The title's floor before the indent and the fields have taken their share
/// (pi's own floor, `session-selector.ts`: `Math.max(10, availableForMsg)`).
const TITLE_FLOOR: usize = 10;

/// One painted row's tree furniture (gh #395 slice 2): the entry, its depth,
/// the ancestor columns, and whether it is its parent's last child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RowShape {
    /// Index into the picker's `entries`.
    pub(super) entry: usize,
    /// Nesting depth (0 for a root, and for every row of a flat search).
    pub(super) depth: usize,
    /// One flag per ancestor below the root: `true` where that ancestor was the
    /// last of its siblings (its column is blank, not `│`).
    pub(super) columns: Vec<bool>,
    /// Whether this row is its parent's last child (`└─` rather than `├─`).
    pub(super) last: bool,
}

/// Compose one row: cursor, capped indent, title (the only part that truncates),
/// bookmark marks, and the right-hand fields (gh #395 slice 2).
///
/// The budget order is the module doc's: fields first, then the indent's third,
/// then the title. `inner` is the frame's inner width (the picker passes
/// [`crate::render::picker_inner_width`]), so a row is never painted wider than
/// the box that holds it and the painter never has to cut the fields away.
///
/// `snippet` is the row's label when the conversation is the **only** reason the
/// row is here (gh #395 slice 5): showing the title would leave the reader with no
/// visible match and no way to tell a hit from a coincidence. It takes the title's
/// cells and gives way exactly like one - the fields never truncate, and this label
/// truncates with the same `…`.
pub(super) fn compose_row(
    shape: &RowShape,
    entry: &SessionEntry,
    selected: bool,
    inner: usize,
    snippet: Option<&str>,
) -> String {
    let cursor = if selected { '>' } else { ' ' };
    // The `all` scope's project column rides the right-hand fields (gh #395
    // slice 4) so two sessions with the same name are distinguishable at a
    // glance. It is capped, because the fields never truncate and a whole path
    // would leave the title nothing on a narrow pane.
    let right = match entry.project.as_deref() {
        Some(project) => format!(
            "{} ({} messages, {})",
            shorten_project(project, PROJECT_CELLS),
            entry.messages,
            entry.age
        ),
        None => format!("({} messages, {})", entry.messages, entry.age),
    };
    let marks = if entry.labels.is_empty() {
        String::new()
    } else {
        format!(" [{}]", entry.labels.join(", "))
    };
    let right_cells = visible_width(&right) + 1; // the separating space
    let fixed = CURSOR_CELLS + right_cells + visible_width(&marks);
    // The indent may take at most a third of the row, and never so much that the
    // title loses its floor.
    let indent_budget = (inner / 3).min(inner.saturating_sub(fixed + TITLE_FLOOR));
    let prefix = if shape.depth == 0 {
        String::new()
    } else {
        connector_capped(&shape.columns, shape.last, indent_budget)
    };
    let title_room = inner.saturating_sub(fixed + visible_width(&prefix));
    let title = truncate_to_width(snippet.unwrap_or(&entry.title), title_room, "…", false);
    format!(" {cursor} {prefix}{title}{marks} {right}")
}

/// The picker's search row with the scope right-aligned (gh #395 slice 4).
///
/// `left` is the painter's caret-composed search field - the painter owns the IME
/// marker, so this function only places the padding and the label. The scope is
/// state, not text the reader typed: it must be on screen on every frame, because
/// the two scopes show different sessions and the rows alone cannot say which one
/// is up. The query is what gives way if the row is short (its last cells hold the
/// caret, so cutting it would move the caret); the label is cut instead, and a
/// truncated `scope: all proj…` still names itself.
pub fn search_row_with(left: &str, label: &str, inner: usize) -> String {
    let left_width = visible_width(left);
    let room = inner.saturating_sub(left_width);
    if room <= 1 {
        return left.to_string();
    }
    let label = truncate_to_width(label, room - 1, "…", false);
    let gap = inner.saturating_sub(left_width + visible_width(&label));
    format!("{left}{}{label}", " ".repeat(gap))
}
