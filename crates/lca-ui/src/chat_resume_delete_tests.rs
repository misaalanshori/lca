//! Gh #395: `/resume`'s delete is recoverable, native, and honest - the four
//! faces of one rule.
//!
//! The four are here together because they are one question asked four ways:
//! *may this session be deleted, and if so does the answer land where the reader
//! aimed it?* The audit found the native-trash half already true and the other
//! three either missing or narrower than they claimed, so these rows exist to keep
//! them from drifting apart again - a delete that asks by row index, or a guard
//! that only knows the visible tab, is a session lost for a reason nobody chose.

use super::*;
use crate::chat::tests_support::options;
use crate::resume::ResumePicker;
use std::sync::Arc;

/// Entries for a picker, in the order given.
fn entries(rows: &[(&str, &str)]) -> Vec<crate::resume::SessionEntry> {
    rows.iter()
        .map(|(id, title)| crate::resume::SessionEntry {
            id: (*id).to_string(),
            title: (*title).to_string(),
            messages: 1,
            age: "now".to_string(),
            labels: Vec::new(),
            modified_ms: 0,
            parent: None,
            project: None,
        })
        .collect()
}

/// The ids a hook was asked to delete, in order.
type Deleted = Arc<std::sync::Mutex<Vec<String>>>;

/// A chat with `/resume` open over `rows`, a delete hook that records ids and
/// answers `outcome`, and the host's current session as `live`.
fn resume_chat(rows: &[(&str, &str)], live: &str) -> (Chat, Deleted) {
    let deleted: Deleted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = deleted.clone();
    let mut opts = options();
    // Styling on, so the rows that assert a *role* (the confirm's error line) have
    // escapes to read; the plain theme renders none at all (FR-UI-5).
    opts.plain = false;
    let listed = entries(rows);
    opts.hooks.session_list = Some(Arc::new(move |_: crate::resume::ResumeScope| {
        listed.clone()
    }));
    opts.hooks.delete_session = Some(Arc::new(move |id: &str| -> Result<String, String> {
        log.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(id.to_string());
        Ok(format!("trashed '{id}'"))
    }));
    let current = live.to_string();
    opts.hooks.current_session_id = Some(Arc::new(move || current.clone()));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(
        chat.world.overlays.has::<ResumePicker>(),
        "the picker opens"
    );
    (chat, deleted)
}

/// The pending confirm's id, when a delete is armed.
fn confirming(chat: &Chat) -> Option<String> {
    chat.world
        .overlays
        .get::<ResumePicker>()
        .and_then(|picker| picker.confirming.clone())
}

/// The ids the hook was asked to delete so far.
fn asked(deleted: &Deleted) -> Vec<String> {
    deleted
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

// Verifies: gh #395 slice 4 - **a refusal is visible where the reader is looking.**
// The picker covers the transcript, so a notice alone made `Ctrl+D` on the live
// session look like a dead key: the refusal is also the picker's own status line.
#[test]
fn a_refusal_under_the_picker_is_visible_on_the_picker() {
    let (mut chat, deleted) = resume_chat(&[("a", "alpha")], "a");
    chat.handle_key("\x04"); // Ctrl+D on the live session
    let status = chat
        .world
        .overlays
        .get::<crate::resume::ResumePicker>()
        .and_then(|picker| picker.status.clone())
        .unwrap_or_default();
    assert!(
        status.contains("open in a tab"),
        "the sentence is on the picker's status line, not only under it: {status:?}"
    );
    assert!(
        chat.last_notice().is_some(),
        "and it is recorded as a notice"
    );
    assert!(asked(&deleted).is_empty(), "nothing was deleted");
}

// Verifies: gh #395 (issue §4 "safe delete" #4) - **a pending delete consumes
// every key but `enter` and `escape`.**
///
/// The confirm is a destructive question, so a key that arrives while it is up has
/// exactly two meanings and no third: answer it, or step away from it. Anything
/// else - `y`, `n`, another `ctrl+d`, a letter that would have become a search
/// term, a navigation key - must be swallowed rather than becoming a second action,
/// and the id the question was armed with must not move. `enter` then deletes
/// **that** id, not whatever row happens to be highlighted.
#[test]
fn a_pending_delete_consumes_every_key_but_enter_and_escape() {
    let (mut chat, deleted) = resume_chat(&[("a", "alpha"), ("b", "beta")], "b");
    chat.handle_key("\x04"); // Ctrl+D on alpha
    assert_eq!(confirming(&chat).as_deref(), Some("a"), "the row asks");

    for key in [
        "y", "n", "q", "d", "\t", "\u{1b}[A", "\u{1b}[B", "\x7f", " ", "\x04", "ctrl+r",
    ] {
        chat.handle_key(key);
        assert_eq!(
            confirming(&chat).as_deref(),
            Some("a"),
            "`{key}` neither answered nor discharged the confirm"
        );
        assert!(asked(&deleted).is_empty(), "and nothing was deleted");
        assert!(
            chat.world.overlays.has::<ResumePicker>(),
            "the picker stays open"
        );
        assert_eq!(
            chat.world
                .overlays
                .get::<ResumePicker>()
                .map(|picker| picker.query.clone()),
            Some(String::new()),
            "`{key}` did not become a search term"
        );
    }

    chat.handle_key("\r");
    assert_eq!(
        asked(&deleted),
        vec!["a".to_string()],
        "enter deletes the session the question named"
    );
    assert!(confirming(&chat).is_none(), "and the lock is released");
}

// Verifies: gh #395 - **a background refresh cannot retarget the question.** The
// confirm holds a session **id**, so a list rebuilt under it (the streaming
// batches §4.2 will add, or any refresh) leaves it pointing at the same session -
// where a row index would have moved to whichever session now sits there, and the
// reader would delete one they never looked at.
#[test]
fn a_background_refresh_cannot_retarget_a_pending_delete() {
    let (mut chat, deleted) = resume_chat(&[("a", "alpha"), ("b", "beta")], "zzz");
    chat.handle_key("\x04"); // arms on alpha
    assert_eq!(confirming(&chat).as_deref(), Some("a"));

    // A batch lands with the list reordered (newest-first, as a refresh sorts it),
    // so the confirming session is now the *second* row.
    if let Some(picker) = chat.world.overlays.get_mut::<ResumePicker>() {
        picker.entries = entries(&[("b", "beta"), ("a", "alpha")]);
        picker.matches = (0..picker.entries.len()).collect();
    }
    assert_eq!(
        confirming(&chat).as_deref(),
        Some("a"),
        "the confirm still names alpha"
    );

    chat.handle_key("\r");
    assert_eq!(
        asked(&deleted),
        vec!["a".to_string()],
        "and the answer lands on alpha, not on the row that took its place"
    );
}

// Verifies: gh #395 - **the live session is refused, and "live" is the tab list.**
// Every tab holds a live log: the visible one is being written to and a background
// tab's transcript is in memory, so a background tab's session is as undeletable as
// the visible one. The host's current-session cell follows the *visible* tab, which
// is why asking it alone would have let a background session be trashed from under
// its tab. The notice names why and how long the refusal holds.
#[test]
fn deleting_the_live_session_is_refused_and_names_why() {
    let (mut chat, deleted) = resume_chat(&[("a", "alpha"), ("b", "beta")], "a");
    // A second tab holds "b" while "a" is the visible one.
    let tab_id = chat.new_tab_id();
    chat.tabs.push(crate::chat_tabs::SessionTab {
        id: tab_id,
        session_id: "b".to_string(),
        title: "beta".to_string(),
        editor: String::new(),
        scroll: 0,
        running: false,
        unread: false,
        state: None,
        fleet: crate::chat_tabs::new_fleet(),
    });

    // "a" is the active tab's session: refused.
    chat.handle_key("\x04");
    assert_eq!(confirming(&chat), None, "no question is armed");
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("'alpha' is open in a tab here"),
        "the refusal names the session: {notice}"
    );
    assert!(
        notice.contains("until you switch that tab") && notice.contains("close it"),
        "and how long it holds: {notice}"
    );

    // "b" is a *background* tab's session: refused at the tab list, not at the
    // host's cell (which still says "a").
    chat.handle_key("\x1b[B");
    chat.handle_key("\x04");
    assert_eq!(confirming(&chat), None, "a background tab is live too");
    assert!(
        chat.last_notice()
            .unwrap_or_default()
            .contains("'beta' is open in a tab here"),
        "and it is refused for the same reason"
    );
    assert!(asked(&deleted).is_empty(), "nothing was asked to delete");

    // A fork of the live session is **not** live: it is a different session with
    // its own log, so it deletes like any other.
    if let Some(picker) = chat.world.overlays.get_mut::<ResumePicker>() {
        picker.entries = entries(&[("a", "alpha"), ("a-fork", "alpha (fork)")]);
        picker.entries[1].parent = Some("a".to_string());
        picker.matches = (0..picker.entries.len()).collect();
    }
    chat.handle_key("\x1b[B"); // the fork row
    chat.handle_key("\x04");
    assert_eq!(
        confirming(&chat).as_deref(),
        Some("a-fork"),
        "a fork of the live session is deletable"
    );
    chat.handle_key("\r");
    assert_eq!(asked(&deleted), vec!["a-fork".to_string()]);
}

// Verifies: gh #395 (issue §4 #4) - **`Ctrl+Backspace` is search-aware: with an
// empty query it deletes (through the confirm), with a query it word-kills.** A
// delete key that also deletes a session from a filtered list is a trap, and a
// word-kill that armed a delete instead would be the same trap backwards.
#[test]
fn ctrl_backspace_deletes_only_with_an_empty_query() {
    let (mut chat, deleted) = resume_chat(&[("a", "alpha"), ("b", "beta")], "zzz");

    chat.handle_key("\x1b[127;5u"); // Ctrl+Backspace, empty query
    assert_eq!(
        confirming(&chat).as_deref(),
        Some("a"),
        "an empty query means the key is the delete shortcut"
    );
    chat.handle_key("\u{1b}");
    assert_eq!(confirming(&chat), None, "esc steps away");
    assert!(asked(&deleted).is_empty());

    // With a query, the same key is a field edit: no question is armed and the
    // session is untouched.
    for c in "al".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\x1b[127;5u");
    assert_eq!(
        confirming(&chat),
        None,
        "a non-empty query makes it a word kill, not a delete"
    );
    assert!(
        chat.world
            .overlays
            .get::<ResumePicker>()
            .is_some_and(|picker| picker.query.is_empty()),
        "and the word it killed is the query's"
    );
    assert!(asked(&deleted).is_empty(), "nothing was deleted");
}

// Verifies: gh #395 - **a word kill in a non-empty query leaves the session
// alone.** The query is a search box: `Ctrl+Backspace` there is the composer's word
// kill (`word_start_before`, the same boundary the editor uses), it never arms a
// delete, and the list re-filters around what is left.
#[test]
fn a_word_kill_in_a_non_empty_query_leaves_the_session() {
    let (mut chat, deleted) = resume_chat(&[("a", "alpha one"), ("b", "beta two")], "zzz");

    for c in "beta two".chars() {
        chat.handle_key(&c.to_string());
    }
    let query = |chat: &Chat| {
        chat.world
            .overlays
            .get::<ResumePicker>()
            .map(|picker| picker.query.clone())
            .unwrap_or_default()
    };
    assert_eq!(query(&chat), "beta two");

    chat.handle_key("\x1b[127;5u");
    assert_eq!(query(&chat), "beta ", "the word before the caret is gone");
    assert_eq!(confirming(&chat), None, "the delete question was not armed");
    assert!(asked(&deleted).is_empty(), "and nothing was deleted");

    chat.handle_key("\x1b[127;5u");
    assert_eq!(query(&chat), "", "a second kill takes the last word");
    assert_eq!(
        confirming(&chat),
        None,
        "still no delete: the empty query is reached by *editing*, not by the delete key"
    );
}

// Verifies: gh #395 - **`enter` and `escape` are the whole answer.** `enter`
// deletes and releases the lock; `escape` keeps the session, says nothing (the
// reader chose to step away, which is not an event worth a line), and leaves the
// reader on the same row so a second `ctrl+d` asks again rather than acting.
#[test]
fn escape_keeps_the_session_and_the_same_row() {
    let (mut chat, deleted) = resume_chat(&[("a", "alpha"), ("b", "beta")], "zzz");
    chat.handle_key("\x1b[B"); // beta
    chat.handle_key("\x04");
    assert_eq!(confirming(&chat).as_deref(), Some("b"));

    chat.handle_key("\u{1b}");
    assert_eq!(confirming(&chat), None, "the question is gone");
    assert!(asked(&deleted).is_empty(), "and nothing was deleted");
    assert_eq!(
        chat.world
            .overlays
            .get::<ResumePicker>()
            .map(|picker| picker.selected),
        Some(1),
        "the reader is still looking at the row they chose"
    );

    chat.handle_key("\x04");
    assert_eq!(
        confirming(&chat).as_deref(),
        Some("b"),
        "asking again asks about the same session"
    );
}

// Verifies: gh #395 - **the question paints on the row it asks about, in the error
// role.** The lock makes this line the only thing that can tell the reader what
// the next key does, so it has to be unmistakable: one row, the right one, and
// distinguishable without reading (NFR-28's "never colour alone" cuts both ways -
// the words say what it is, the role says it is not an ordinary row).
#[test]
fn the_confirm_paints_on_its_own_row_in_the_error_role() {
    let (mut chat, _deleted) = resume_chat(&[("a", "alpha"), ("b", "beta")], "zzz");
    chat.handle_key("\x1b[B"); // beta
    chat.handle_key("\x04");
    assert_eq!(confirming(&chat).as_deref(), Some("b"));

    let frame = chat.viewport(110, 32, 0);
    let asked: Vec<&String> = frame
        .iter()
        .filter(|row| row.contains("delete 'beta'? (enter/esc)"))
        .collect();
    assert_eq!(
        asked.len(),
        1,
        "exactly one row carries the question: {asked:?}"
    );
    let plain = lca_tui::engine::text::strip_terminal_sequences(asked[0]);
    assert!(
        plain.contains("> delete 'beta'? (enter/esc)"),
        "on the row the cursor is on: {plain}"
    );
    assert!(
        asked[0].contains("38;") || asked[0].contains("31") || asked[0].contains("91"),
        "and painted in a foreground role, not left as body text: {:?}",
        asked[0]
    );
    assert!(
        !frame.iter().any(|row| row.contains("delete 'alpha'?")),
        "no other row asks a question nobody armed"
    );
}

// Verifies: gh #395 - **plain `Backspace` still edits the search**; the new
// `Ctrl+Backspace` arm must not have taken the key away. The two differ by
// granularity (a character, a word) and by what an empty query means (nothing, a
// delete confirm), so losing the character delete would make a typo unfixable
// without erasing a word.
#[test]
fn plain_backspace_still_edits_the_search() {
    let (mut chat, _deleted) = resume_chat(&[("a", "alpha")], "zzz");
    for c in "alp".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\x7f");
    assert_eq!(
        chat.world
            .overlays
            .get::<ResumePicker>()
            .map(|picker| picker.query.clone()),
        Some("al".to_string()),
        "one character, not a word"
    );
    assert_eq!(confirming(&chat), None, "and it is not the delete key");
}
