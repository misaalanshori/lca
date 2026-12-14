//! Gh #395 slice 3: the list arrives while it loads, and a background batch
//! never moves the cursor under the user.
//!
//! Two anchors, and the distinction is the whole feature:
//!
//! - **before the first touch** the top row is the anchor, so a batch that lands
//!   a newer session above it brings its own selection with it;
//! - **after a touch** the session is the anchor, so a batch may reorder the view
//!   but must leave the cursor on the session it was on - and when that session
//!   is gone, on its nearest surviving neighbour, never on the top row.
//!
//! The picker's own rows (tree, sort, flatten) live in `chat_resume_tree_tests.rs`;
//! these drive batches through the real overlay and, where the row is about the
//! loop, through the real poll hook.

use super::*;
use crate::chat::tests_support::options;
use crate::resume::{ResumePicker, SessionBatch, SessionEntry};
use std::sync::Arc;

/// One entry with the fields the tree and the sort read.
fn entry(id: &str, title: &str, modified_ms: u64) -> SessionEntry {
    SessionEntry {
        id: id.to_string(),
        title: title.to_string(),
        messages: 1,
        age: "now".to_string(),
        labels: Vec::new(),
        modified_ms,
        parent: None,
        project: None,
    }
}

/// A batch snapshot.
fn batch(total: usize, processed: usize, entries: Vec<SessionEntry>, done: bool) -> SessionBatch {
    SessionBatch {
        total,
        processed,
        entries,
        done,
        texts: Vec::new(),
        index: false,
    }
}

/// The frame a reader sees, as text.
fn painted(chat: &mut Chat) -> String {
    lca_tui::engine::text::strip_terminal_sequences(&chat.viewport(100, 30, 0).join("\n"))
}

/// A chat whose `/resume` stream answers each poll with one entry's worth of
/// batches (a poll returning several is the burst row's case).
fn stream_chat(polls: Vec<Vec<SessionBatch>>) -> Chat {
    let mut opts = options();
    opts.plain = true;
    opts.hooks.start_session_stream = Some(Arc::new(|_: crate::resume::ResumeScope| {}));
    let queue = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(
        polls,
    )));
    opts.hooks.poll_session_stream = Some(Arc::new(move || {
        queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
            .unwrap_or_default()
    }));
    Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    )
}

/// Open `/resume` on `chat`.
fn open_resume(chat: &mut Chat) {
    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
}

/// The picker, for a read of its state.
fn picker(chat: &Chat) -> &ResumePicker {
    chat.world
        .overlays
        .get::<ResumePicker>()
        .expect("the picker is open")
}

// Verifies: gh #395 slice 3 - **the list appears before the store is finished.**
// `/resume` opens the picker empty (the first frame is the search box and
// `Loading …`), and the rows it has are painted while more are still pending.
#[test]
fn the_list_shows_its_first_rows_before_the_store_is_finished() {
    let mut chat = stream_chat(vec![vec![batch(
        6,
        2,
        vec![
            entry("a", "First session", 300),
            entry("b", "Second session", 200),
        ],
        false,
    )]]);
    open_resume(&mut chat);
    assert!(picker(&chat).entries.is_empty(), "it opens empty");
    assert!(!picker(&chat).done, "the stream is not finished");
    let opening = painted(&mut chat);
    assert!(
        opening.contains("Loading …"),
        "the first frame says the list is arriving:\n{opening}"
    );

    assert!(chat.poll_resume_stream(), "the first batch is a repaint");
    let loaded = painted(&mut chat);
    assert!(
        loaded.contains("First session") && loaded.contains("Second session"),
        "the rows that are ready are painted while more are pending:\n{loaded}"
    );
    assert!(
        !picker(&chat).done,
        "and the stream is still open, so this is not the finished list"
    );
}

// Verifies: gh #395 slice 3 - **the header counts what has loaded**, in sessions
// read rather than rows shown (the listing hides empty sessions), and it goes
// away when the enumeration finishes.
#[test]
fn the_header_counts_what_has_loaded() {
    let mut chat = stream_chat(vec![
        vec![batch(180, 42, vec![entry("a", "One session", 300)], false)],
        vec![batch(180, 180, vec![entry("a", "One session", 300)], true)],
    ]);
    open_resume(&mut chat);
    assert!(chat.poll_resume_stream());
    let loading = painted(&mut chat);
    assert!(
        loading.contains("Loading 42/180"),
        "the header names the count and the total:\n{loading}"
    );
    assert!(chat.poll_resume_stream());
    let done = painted(&mut chat);
    assert!(
        !done.contains("Loading"),
        "a finished list has no loading header:\n{done}"
    );
}

// Verifies: gh #395 slice 3 - **before the first touch, the top row is the
// anchor.** A batch that lands a newer session above it brings its own selection
// with it, instead of the cursor staying on the session that used to be first.
#[test]
fn a_batch_landing_before_the_first_touch_keeps_the_top_row_selected() {
    let mut picker = ResumePicker::streaming();
    picker.apply_batch(batch(
        2,
        2,
        vec![entry("a", "Older", 300), entry("b", "Oldest", 200)],
        false,
    ));
    assert_eq!(
        picker.selected_entry().map(|entry| entry.id.as_str()),
        Some("a")
    );

    // A newer session arrives, so the snapshot's top row changes.
    picker.apply_batch(batch(
        3,
        3,
        vec![
            entry("c", "Newest", 400),
            entry("a", "Older", 300),
            entry("b", "Oldest", 200),
        ],
        false,
    ));
    assert!(!picker.touched);
    assert_eq!(picker.selected, 0, "the top row is the anchor");
    assert_eq!(
        picker.selected_entry().map(|entry| entry.id.as_str()),
        Some("c"),
        "and the new batch brought its own selection"
    );
}

// Verifies: gh #395 slice 3 - **after a touch, the session is the anchor.** A
// batch that inserts above shifts the index and leaves the cursor on the touched
// session; one that inserts below does not move it at all.
#[test]
fn a_batch_landing_after_a_touch_keeps_the_touched_session_selected() {
    let mut picker = ResumePicker::streaming();
    picker.apply_batch(batch(
        3,
        3,
        vec![
            entry("a", "Alpha", 300),
            entry("b", "Bravo", 200),
            entry("c", "Charlie", 100),
        ],
        false,
    ));
    // The user moves to the second row: from here the session is the anchor.
    picker.touched = true;
    picker.selected = 1;
    assert_eq!(
        picker.selected_entry().map(|entry| entry.id.as_str()),
        Some("b")
    );

    // Insert **above**: the index shifts, the session does not.
    picker.apply_batch(batch(
        4,
        4,
        vec![
            entry("d", "Delta", 400),
            entry("a", "Alpha", 300),
            entry("b", "Bravo", 200),
            entry("c", "Charlie", 100),
        ],
        false,
    ));
    assert_eq!(
        picker.selected_entry().map(|entry| entry.id.as_str()),
        Some("b"),
        "the touched session is still the selection"
    );
    assert_eq!(
        picker.selected, 2,
        "and the index followed it down the list"
    );

    // Insert **below**: nothing about the selection changes.
    picker.apply_batch(batch(
        5,
        5,
        vec![
            entry("d", "Delta", 400),
            entry("a", "Alpha", 300),
            entry("b", "Bravo", 200),
            entry("c", "Charlie", 100),
            entry("e", "Echo", 50),
        ],
        false,
    ));
    assert_eq!(
        picker.selected_entry().map(|entry| entry.id.as_str()),
        Some("b")
    );
    assert_eq!(picker.selected, 2);
}

// Verifies: gh #395 slice 3 - **a batch that removes the anchored row lands on
// its nearest surviving neighbour**, not on the top. This is the session deleted
// in another tab: the row the reader was on is gone, and the row beside it is the
// nearest thing to "where I was".
#[test]
fn a_batch_that_removes_the_anchored_row_selects_its_neighbour() {
    let mut picker = ResumePicker::streaming();
    picker.apply_batch(batch(
        3,
        3,
        vec![
            entry("a", "Alpha", 300),
            entry("b", "Bravo", 200),
            entry("c", "Charlie", 100),
        ],
        true,
    ));
    picker.touched = true;
    picker.selected = 1;
    assert_eq!(
        picker.selected_entry().map(|entry| entry.id.as_str()),
        Some("b")
    );

    // The anchored session is gone from the snapshot.
    picker.apply_batch(batch(
        2,
        2,
        vec![entry("a", "Alpha", 300), entry("c", "Charlie", 100)],
        true,
    ));
    assert_eq!(
        picker.selected_entry().map(|entry| entry.id.as_str()),
        Some("c"),
        "the neighbour at the old row, not the top of the list"
    );
    assert_eq!(picker.selected, 1);
}

// Verifies: gh #395 slice 3 - **a burst of batches is one repaint.** The poll
// drains every batch that arrived between frames, the picker ends on the last
// snapshot, and the loop is asked to repaint exactly once.
#[test]
fn a_burst_of_batches_produces_one_repaint() {
    let first = batch(9, 3, vec![entry("a", "Alpha", 300)], false);
    let second = batch(
        9,
        6,
        vec![entry("a", "Alpha", 300), entry("b", "Bravo", 200)],
        false,
    );
    let third = batch(
        9,
        9,
        vec![
            entry("a", "Alpha", 300),
            entry("b", "Bravo", 200),
            entry("c", "Charlie", 100),
        ],
        true,
    );
    let mut chat = stream_chat(vec![vec![first, second, third]]);
    open_resume(&mut chat);

    assert!(
        chat.poll_resume_stream(),
        "the burst is one repaint request"
    );
    let picker = picker(&chat);
    assert!(picker.done, "the picker ends on the last snapshot");
    assert_eq!(
        picker
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b", "c"],
        "every batch in the burst was applied, in order"
    );
    assert_eq!(
        picker.processed, 9,
        "and the header's count is the last one"
    );
    assert!(
        !chat.poll_resume_stream(),
        "with nothing left there is no second repaint"
    );
}

// Verifies: gh #395 slice 3's removal rule on the path a reader actually takes:
// deleting the highlighted session lands the cursor on its neighbour. The old
// reload assigned the list and clamped, and the id anchor then fell back to row 0
// because the anchored id no longer existed - so the cursor jumped to the top.
#[test]
fn deleting_the_selected_session_lands_on_its_neighbour() {
    let listed = Arc::new(std::sync::Mutex::new(vec![
        entry("a", "Alpha", 300),
        entry("b", "Bravo", 200),
        entry("c", "Charlie", 100),
    ]));
    let mut opts = options();
    opts.plain = true;
    let rows = listed.clone();
    opts.hooks.session_list = Some(Arc::new(move |_: crate::resume::ResumeScope| {
        rows.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }));
    let rows = listed.clone();
    opts.hooks.delete_session = Some(Arc::new(move |id: &str| -> Result<String, String> {
        rows.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|entry| entry.id != id);
        Ok(format!("trashed '{id}'"))
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    open_resume(&mut chat);
    // Move to the second row (a touch), then delete it.
    chat.handle_key("\x1b[B");
    assert_eq!(
        picker(&chat)
            .selected_entry()
            .map(|entry| entry.id.as_str()),
        Some("b")
    );
    chat.handle_key("\x04"); // Ctrl+D arms the confirm
    chat.handle_key("\r"); // Enter deletes
    assert_eq!(
        picker(&chat)
            .selected_entry()
            .map(|entry| entry.id.as_str()),
        Some("c"),
        "the neighbour, not the top row"
    );
}

// Verifies: gh #395 slice 3 - the removal rule on a **streaming-only** host: no
// synchronous list hook exists, so the delete is the picker's own `remove`, and
// the cursor still lands on the deleted row's neighbour rather than the top.
#[test]
fn deleting_with_no_list_hook_still_lands_on_its_neighbour() {
    let mut opts = options();
    opts.plain = true;
    opts.hooks.start_session_stream = Some(Arc::new(|_: crate::resume::ResumeScope| {}));
    let queue = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(
        vec![vec![batch(
            3,
            3,
            vec![
                entry("a", "Alpha", 300),
                entry("b", "Bravo", 200),
                entry("c", "Charlie", 100),
            ],
            true,
        )]],
    )));
    opts.hooks.poll_session_stream = Some(Arc::new(move || {
        queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
            .unwrap_or_default()
    }));
    opts.hooks.delete_session = Some(Arc::new(|_id: &str| -> Result<String, String> {
        Ok("trashed".to_string())
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    open_resume(&mut chat);
    assert!(chat.poll_resume_stream());
    chat.handle_key("\x1b[B");
    assert_eq!(
        picker(&chat)
            .selected_entry()
            .map(|entry| entry.id.as_str()),
        Some("b")
    );
    chat.handle_key("\x04");
    chat.handle_key("\r");
    assert_eq!(
        picker(&chat)
            .selected_entry()
            .map(|entry| entry.id.as_str()),
        Some("c"),
        "the picker's own removal keeps the cursor on the neighbour"
    );
}
