//! Gh #638: **a non-typing mutation must not leave the popup describing text that
//! is no longer there.**
//!
//! # The defect
//!
//! `accept_suggestion` replaces `s.prefix`, counted back from the caret. `undo()`
//! restored the buffer and the caret but never re-derived the popup, so after
//! `"check @ma"` (prefix `@ma`, three characters) an undo left `"check @"` on
//! screen and `prefix` still saying `@ma` - and the next `Tab` computed
//! `start_col = 7 - 3 = 4`, deleting `"k @"` and producing
//! `"chec@src/main.rs"`.
//!
//! # The rule, in two parts
//!
//! 1. **Every mutation ends in `refresh_suggestions`** - the one place that keeps
//!    the prefix in step with the text at the caret. Typing, backspace,
//!    delete-forward and undo all go through it.
//! 2. **`accept_suggestion` refuses a span that no longer matches** the text at
//!    the caret. That is the second line of defence: a future mutation that
//!    forgets again can leave a stale popup, but it cannot delete characters
//!    before the token - the popup closes instead.

use super::*;
use crate::widgets::autocomplete::{AutocompleteItem, AutocompleteProvider, Origin, Suggestions};

/// A provider that names the trailing `@word` as its prefix and offers one file:
/// the shape the real file completer has for the row below, and small enough to
/// read.
struct AtFiles;

impl AutocompleteProvider for AtFiles {
    fn get_suggestions(&self, before: &str, _force: bool) -> Option<Suggestions> {
        let prefix = before.rsplit(char::is_whitespace).next().unwrap_or("");
        if !prefix.starts_with('@') {
            return None;
        }
        Some(Suggestions {
            items: vec![AutocompleteItem {
                value: "src/main.rs".into(),
                label: "src/main.rs".into(),
                description: None,
                origin: Origin::Builtin,
                dim: false,
            }],
            prefix: prefix.to_string(),
            file_completion: false,
        })
    }
}

/// An editor holding `text`, typed one keystroke at a time so the undo stack is
/// the one a user would have.
fn typed(text: &str) -> Editor {
    let mut editor = Editor::new();
    editor.set_autocomplete(Arc::new(AtFiles));
    for ch in text.chars() {
        editor.handle_key(&ch.to_string());
    }
    editor
}

// Verifies: gh #638 - **the popup's prefix describes the text at the caret after
// an undo**, which it did not: `undo()` skipped the refresh, so the popup went on
// describing `@ma` over a buffer that now said `@`.
#[test]
fn undo_closes_or_refreshes_the_suggestion_popup() {
    let mut editor = typed("check @ma");
    let before = editor
        .suggestions()
        .cloned()
        .expect("the @word opened the popup");
    assert_eq!(before.prefix, "@ma", "the popup described what was typed");

    editor.undo();
    let text = editor.text();
    let caret_text = &text[..editor.cursor_col.min(text.chars().count())];
    if let Some(open) = editor.suggestions() {
        assert_ne!(
            open.prefix, "@ma",
            "the popup cannot still describe the undone text: {open:?}"
        );
        assert!(
            caret_text.ends_with(&open.prefix),
            "an open popup's prefix is the text at the caret: {:?} vs {caret_text:?}",
            open.prefix
        );
    }
    // Either answer is legal - refreshed to `@`, or closed - but a popup that
    // still claims the old span is the defect.
}

// Verifies: gh #638 - **`Tab` after an undo cannot delete the wrong text.** The
// sequence is the issue's own: `"check @ma"`, undo, `Tab`. Whatever the popup
// decided, every character before the `@` survives and the accepted value lands
// where the `@word` was.
#[test]
fn tab_after_an_undo_does_not_delete_the_wrong_text() {
    let mut editor = typed("check @ma");
    editor.undo();
    let before_tab = editor.text();
    let at = before_tab
        .rfind('@')
        .expect("the `@` survives the undo, in every trace of the defect");
    let head = before_tab[..at].to_string();

    editor.handle_key("\t");
    let after = editor.text();
    assert!(
        after.starts_with(&head),
        "nothing before the token is deleted: {after:?} (head {head:?})"
    );
    assert_ne!(
        after, "chec@src/main.rs",
        "the shipped defect's exact output"
    );
    if after != before_tab {
        assert!(
            after.contains("src/main.rs"),
            "when the popup applied, it applied its value: {after:?}"
        );
    }
}

// Verifies: gh #638 - the second line: **a span that no longer matches the text at
// the caret is refused, not applied**. The popup is forced open with a prefix the
// buffer does not end in - the state any future mutation that forgets the refresh
// would leave - and `Tab` must close the popup rather than delete characters.
#[test]
fn a_stale_prefix_is_refused_rather_than_deleting_text() {
    let mut editor = typed("check @ma");
    // Undo *without* letting the refresh run: rebuild the stale state the shipped
    // `undo()` left behind.
    editor.undo();
    editor.set_suggestions(Suggestions {
        items: vec![AutocompleteItem {
            value: "src/main.rs".into(),
            label: "src/main.rs".into(),
            description: None,
            origin: Origin::Builtin,
            dim: false,
        }],
        prefix: "@ma".into(),
        file_completion: false,
    });
    let before = editor.text();
    editor.accept_suggestion();
    assert_eq!(
        editor.text(),
        before,
        "a stale span deletes nothing at all: {:?}",
        editor.text()
    );
    assert!(
        editor.suggestions().is_none(),
        "and the popup that was wrong is closed"
    );
}
