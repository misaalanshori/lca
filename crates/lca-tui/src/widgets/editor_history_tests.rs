//! Gh #382 AC5: history recall cursor placement, the 100-entry cap, and
//! consecutive-duplicate skipping.

use super::*;

// Verifies: gh #382 AC5 - **Up recall lands at the entry's start and Down
// recall at its end**, including multi-line entries, on both the boundary
// Up/Down path and the dedicated history binding.
#[test]
fn history_recall_puts_the_cursor_at_entry_start_on_up_and_entry_end_on_down() {
    let mut e = Editor::new();
    e.set_text("older line one\nolder line two");
    e.submit();
    e.set_text("newer");
    e.submit();

    // Up from the empty buffer: newest first (single line), then the older
    // two-line entry, which must land at its first line/column zero.
    e.cursor_up();
    assert_eq!(e.text(), "newer");
    e.cursor_up();
    assert_eq!(e.text(), "older line one\nolder line two");
    assert_eq!(
        (e.cursor_line, e.cursor_col),
        (0, 0),
        "Up recall places the caret at the entry's start"
    );

    // Down through that entry reaches its last visual row, then Down recalls
    // the newer entry at its end.
    e.cursor_down();
    assert_eq!(
        (e.cursor_line, e.cursor_col),
        (1, 0),
        "Down first walks inside the recalled multi-line entry"
    );
    e.cursor_down();
    assert_eq!(e.text(), "newer");
    assert_eq!(
        (e.cursor_line, e.cursor_col),
        (0, 5),
        "Down recall places the caret at the entry's end"
    );

    // The dedicated history-binding path uses the same placement.
    e.history_browse(-1);
    assert_eq!(e.text(), "older line one\nolder line two");
    assert_eq!(
        (e.cursor_line, e.cursor_col),
        (0, 0),
        "historyPrevious lands at the entry's start"
    );
    e.history_browse(1);
    assert_eq!(e.text(), "newer");
    assert_eq!(
        (e.cursor_line, e.cursor_col),
        (0, 5),
        "historyNext lands at the entry's end"
    );
}

// Verifies: gh #382 AC5 - history is capped at 100 entries (oldest evicted)
// and a consecutive duplicate submission does not add another entry.
#[test]
fn history_is_capped_at_100_and_consecutive_duplicates_are_skipped() {
    let mut e = Editor::new();
    e.set_text("same");
    e.submit();
    e.set_text("same");
    e.submit();
    assert_eq!(e.history.len(), 1, "consecutive duplicate is skipped");

    e.set_text("other");
    e.submit();
    e.set_text("same");
    e.submit();
    assert_eq!(
        e.history.len(),
        3,
        "only consecutive duplicates are skipped; a later repeat is its own entry"
    );

    for n in 0..=100 {
        e.set_text(&format!("prompt {n:03}"));
        e.submit();
    }
    assert_eq!(e.history.len(), HISTORY_MAX, "history stops at 100 entries");
    assert_eq!(e.history.len(), 100);
    assert_eq!(
        e.history[0].text, "prompt 001",
        "the oldest entry was evicted"
    );
    assert_eq!(e.history[99].text, "prompt 100", "the newest entry is kept");
}
