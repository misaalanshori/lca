//! Gh #395 slice 5: search reaches the conversation, and the index never starves
//! the keys.
//!
//! The haystack used to be a row's metadata - title, id, labels, project - so a
//! session whose title said nothing and whose messages said everything was
//! unfindable. These rows pin four things, and each is a way a lazy full-text
//! search goes wrong:
//!
//! 1. a query matches **inside a session's messages**, and the row shows the line
//!    that matched (a hit the reader cannot see is a hit that feels random);
//! 2. the query is answered **before** the index finishes and keeps answering as
//!    chunks land, rather than blocking on the store;
//! 3. a frame of index chunks costs **one** rebuild, so typing stays responsive
//!    while a large store is read;
//! 4. the index is invalidated by the **listing's stamp** - a session that grew is
//!    re-read on the next query - and a log that cannot be read is skipped, not
//!    fatal.

use super::*;
use crate::chat::tests_support::options;
use crate::resume::{ResumePicker, ResumeScope, SessionBatch, SessionEntry, SessionText};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// The ids each index pass was asked for, in order.
type Requests = Arc<Mutex<Vec<Vec<String>>>>;
/// The batches a fake producer has queued for the poll.
type Queue = Arc<Mutex<VecDeque<SessionBatch>>>;

/// One listing row.
fn entry(id: &str, title: &str) -> SessionEntry {
    SessionEntry {
        id: id.to_string(),
        title: title.to_string(),
        messages: 1,
        age: "now".to_string(),
        labels: Vec::new(),
        modified_ms: 100,
        parent: None,
        project: None,
    }
}

/// A finished listing snapshot.
fn listing(entries: Vec<SessionEntry>) -> SessionBatch {
    let total = entries.len();
    SessionBatch {
        total,
        processed: total,
        entries,
        done: true,
        texts: Vec::new(),
        index: false,
    }
}

/// One index chunk.
fn chunk(id: &str, text: &str, processed: usize, total: usize) -> SessionBatch {
    SessionBatch {
        total,
        processed,
        entries: Vec::new(),
        done: processed == total,
        texts: vec![SessionText {
            id: id.to_string(),
            text: text.to_string(),
        }],
        index: true,
    }
}

/// A chat whose `/resume` list is `entries` and whose index pass answers from
/// `texts`, one chunk per session, recorded and queued the way the real producer
/// sends them.
fn search_chat(
    entries: Vec<SessionEntry>,
    texts: &'static [(&'static str, &'static str)],
) -> (Chat, Requests, Queue) {
    let requests: Requests = Default::default();
    let queue: Queue = Default::default();
    let listed = entries.clone();
    let mut opts = options();
    opts.plain = true;
    opts.hooks.session_list = Some(Arc::new(move |_: ResumeScope| listed.clone()));
    opts.hooks.current_session_id = Some(Arc::new(|| "live".to_string()));
    let seen = requests.clone();
    let out = queue.clone();
    opts.hooks.session_index = Some(Arc::new(move |ids: Vec<String>| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(ids.clone());
        let queued = queue_batches(&ids, texts);
        out.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend(queued);
    }));
    let inbox = queue.clone();
    // **One batch per poll**, like a producer that is still reading: the rows that
    // arrive chunk by chunk are the point of these tests, and a fake that hands the
    // whole pass over at once would hide the "answered before it finishes" rule.
    opts.hooks.poll_session_stream = Some(Arc::new(move || {
        let mut queue = inbox
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.pop_front().into_iter().collect()
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    (chat, requests, queue)
}

/// The chunks a producer would send for `ids`, one per session plus the opening
/// count.
fn queue_batches(ids: &[String], texts: &[(&str, &str)]) -> Vec<SessionBatch> {
    let total = ids.len();
    let mut out = vec![SessionBatch {
        total,
        processed: 0,
        entries: Vec::new(),
        done: total == 0,
        texts: Vec::new(),
        index: true,
    }];
    for (index, id) in ids.iter().enumerate() {
        let text = texts
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, text)| *text)
            .unwrap_or("");
        out.push(chunk(id, text, index + 1, total));
    }
    out
}

/// The picker's frame, as text.
fn painted(chat: &mut Chat) -> String {
    lca_tui::engine::text::strip_terminal_sequences(&chat.viewport(120, 30, 0).join("\n"))
}

/// A chat's picker.
fn picker(chat: &Chat) -> &ResumePicker {
    chat.world
        .overlays
        .get::<ResumePicker>()
        .expect("the picker is open")
}

// Verifies: gh #395 slice 5 - **a query matches text inside a session's
// messages**, and the row says where: the painted row carries the message line
// around the hit, not the title that matched nothing. Before the text arrives the
// row is not listed at all, so the match came from the conversation.
#[test]
fn a_query_matches_text_inside_a_sessions_messages() {
    let (mut chat, requests, _queue) = search_chat(
        vec![
            entry("a", "Untitled session"),
            entry("b", "Another untitled one"),
        ],
        &[
            (
                "a",
                "We should plan the migration of the session store carefully.",
            ),
            ("b", "Nothing relevant in this conversation."),
        ],
    );

    // Before the first keystroke the picker has asked for nothing: the index is
    // lazy, and an empty query does not need it.
    assert!(
        requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty(),
        "opening the picker indexes nothing"
    );

    for c in "migration".chars() {
        chat.handle_key(&c.to_string());
    }
    // The first keystroke starts exactly one pass, and further typing does not
    // restart it (the pass is still running).
    assert_eq!(
        requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        1,
        "one pass for the whole typed query"
    );
    assert!(
        picker(&chat).matches.is_empty(),
        "no text has arrived yet, and neither title contains the term"
    );

    // The count chunk, then the two texts: each is a frame.
    assert!(chat.poll_resume_stream(), "the pass's count is a repaint");
    assert!(chat.poll_resume_stream(), "so is its first text");
    assert!(chat.poll_resume_stream(), "and its second");
    assert_eq!(
        picker(&chat)
            .selected_entry()
            .map(|entry| entry.id.as_str()),
        Some("a"),
        "the session whose messages carry the term is listed"
    );
    let frame = painted(&mut chat);
    assert!(
        frame.contains("plan the migration of the session store"),
        "the row shows the line that matched, with the hit in context:\n{frame}"
    );
    assert!(
        !frame.contains("Untitled session"),
        "and it replaces the title that matched nothing:\n{frame}"
    );
}

// Verifies: gh #395 slice 5 - **the query is answered before the index finishes**,
// and the answer grows as chunks land. A metadata match is on screen from the first
// keystroke; a text match appears with its chunk; the header counts the pass so the
// growth is explained rather than mysterious.
#[test]
fn a_query_is_answered_before_the_index_finishes_and_narrows_as_it_fills() {
    let (mut chat, _requests, _queue) = search_chat(
        vec![
            entry("title-hit", "migration notes"),
            entry("text-hit", "Untitled session"),
            entry("miss", "Another session"),
        ],
        &[
            ("text-hit", "the migration plan lives in this message"),
            ("miss", "nothing to see"),
            ("title-hit", "unrelated text"),
        ],
    );
    for c in "migration".chars() {
        chat.handle_key(&c.to_string());
    }
    let frame = painted(&mut chat);
    assert!(
        frame.contains("migration notes"),
        "the metadata match is answered on the keystroke:\n{frame}"
    );
    assert!(
        frame.contains("Indexing 0/3"),
        "and the header says the conversation is still being read:\n{frame}"
    );

    // One chunk at a time: the text match appears with its chunk, and the header
    // counts what has landed.
    assert!(chat.poll_resume_stream(), "the pass's count");
    while picker(&chat).matches.len() < 2 {
        assert!(
            chat.poll_resume_stream(),
            "a chunk, not the end of the queue"
        );
    }
    assert_eq!(
        picker(&chat)
            .matches
            .iter()
            .map(|index| picker(&chat).entries[*index].id.as_str())
            .collect::<Vec<_>>(),
        vec!["title-hit", "text-hit"],
        "the text match joined the list; the miss stayed out"
    );
    let frame = painted(&mut chat);
    assert!(
        frame.contains("plan lives in this message"),
        "with the line that matched:\n{frame}"
    );

    // The pass finishes: the progress line goes away and the answer stands.
    while picker(&chat).index_running() {
        assert!(chat.poll_resume_stream(), "the pass's last chunk");
    }
    let frame = painted(&mut chat);
    assert!(
        !frame.contains("Indexing"),
        "a finished pass hides its line:\n{frame}"
    );
    assert_eq!(picker(&chat).matches.len(), 2, "and the answer stands");
}

// Verifies: gh #395 slice 5 - **a frame of index chunks costs one rebuild.** A
// burst of 32 chunks (each a whole session's conversation) is one absorb pass and
// one re-filter, so the frame's cost scales with the store, not with the burst.
// Without that, the same burst re-filters every row 32 times.
#[test]
fn one_frame_of_index_chunks_costs_one_rebuild() {
    // 200 sessions, 8 KiB of conversation each - a large store by this list's
    // standards, and small enough that the bound below is about the algorithm
    // rather than the machine. (The pane row is the user-facing proof.)
    let entries: Vec<SessionEntry> = (0..200)
        .map(|n| entry(&format!("s{n}"), &format!("session {n}")))
        .collect();
    let mut picker = ResumePicker::new(entries);
    picker.query = "migration".to_string();
    picker.refilter();
    let wanted = picker.missing_index();
    picker.mark_index_requested(&wanted);

    let text = format!(
        "{} migration {}",
        "filler ".repeat(1000),
        "tail ".repeat(1000)
    );
    let batches: Vec<SessionBatch> = wanted
        .iter()
        .enumerate()
        .map(|(index, (id, _))| chunk(id, &text, index + 1, wanted.len()))
        .collect();

    let started = std::time::Instant::now();
    picker.apply_batches(batches);
    let burst = started.elapsed();

    // 32 rebuilds of 200 rows x 8 KiB would be ~1.5 s in a debug build; one is a
    // hundred milliseconds at worst. The ceiling is generous on purpose (CI runs
    // debug builds on shared runners) and still an order of magnitude under the
    // per-batch shape.
    assert!(
        burst < std::time::Duration::from_millis(400),
        "a burst of 200 index chunks took {burst:?}, which is per-chunk work: one \
         absorb pass and one rebuild should be far under 400 ms"
    );
    assert_eq!(
        picker.matches.len(),
        200,
        "every session's text was indexed by the burst"
    );

    // And a keystroke over that index stays in typing territory.
    let started = std::time::Instant::now();
    for c in "migrati".chars() {
        picker.query.push(c);
        picker.refilter();
    }
    let typed = started.elapsed();
    assert!(
        typed < std::time::Duration::from_millis(400),
        "seven keystrokes over 200 indexed sessions took {typed:?}"
    );
}

// Verifies: gh #395 slice 5 - **a session that grew since it was indexed is
// re-indexed on the next query.** The stamp is the listing's `modified_ms`, not a
// file timestamp: a new snapshot with a newer stamp makes the cached text stale, and
// the picker asks again instead of answering from a conversation that no longer
// exists.
#[test]
fn a_session_that_grew_since_it_was_indexed_is_re_indexed() {
    let mut picker = ResumePicker::new(vec![entry("a", "Untitled session")]);
    picker.query = "migration".to_string();
    picker.refilter();
    let wanted = picker.missing_index();
    assert_eq!(wanted.len(), 1, "an unindexed session is wanted");
    picker.mark_index_requested(&wanted);
    picker.apply_batches(vec![chunk("a", "an old conversation", 1, 1)]);
    assert!(
        picker.missing_index().is_empty(),
        "indexed for this stamp: nothing more to read"
    );

    // The session grew (another turn, another process): the listing's next
    // snapshot carries a newer stamp.
    let mut grown = entry("a", "Untitled session");
    grown.modified_ms = 200;
    picker.apply_batch(listing(vec![grown]));
    assert_eq!(
        picker.missing_index().len(),
        1,
        "the cached text is older than the session, so it is stale"
    );

    picker.mark_index_requested(&picker.missing_index());
    picker.apply_batches(vec![chunk("a", "the new migration plan", 1, 1)]);
    let frame = lca_tui::engine::text::strip_terminal_sequences(&picker.paint_rows(100).join("\n"));
    assert!(
        frame.contains("migration plan"),
        "the answer comes from the conversation as it is now:\n{frame}"
    );
}

// Verifies: gh #395 slice 5 - **an unreadable log is skipped and the query still
// answers.** The producer sends an empty text for a session it cannot read; the
// picker records it as indexed-for-this-stamp (so it is not retried until the
// session changes) and the other rows answer normally.
#[test]
fn an_unreadable_log_is_skipped_and_the_query_still_answers() {
    let mut picker = ResumePicker::new(vec![
        entry("bad", "Corrupt log"),
        entry("good", "Untitled session"),
    ]);
    picker.query = "migration".to_string();
    picker.refilter();
    let wanted = picker.missing_index();
    picker.mark_index_requested(&wanted);
    picker.apply_batches(vec![
        chunk("bad", "", 1, 2),
        chunk("good", "the migration plan", 2, 2),
    ]);

    assert_eq!(
        picker
            .matches
            .iter()
            .map(|index| picker.entries[*index].id.as_str())
            .collect::<Vec<_>>(),
        vec!["good"],
        "the readable session answers; the unreadable one simply has no text"
    );
    assert!(
        picker.missing_index().is_empty(),
        "the skipped session is not asked for again at this stamp"
    );
}

// Verifies: gh #395 slice 5 - **an unclosed quote still falls back to fuzzy** (the
// shipped rule, re-pinned through the full-text path): a half-typed `"migra` searches
// for `"migra` and finds the message rather than matching nothing.
#[test]
fn an_unclosed_quote_falls_back_to_fuzzy() {
    let mut picker = ResumePicker::new(vec![entry("a", "Untitled session")]);
    // The term carries the quote, exactly as the shipped fallback tokenizes it.
    picker.query = "\"migra".to_string();
    picker.refilter();
    assert!(picker.matches.is_empty(), "no metadata field holds it");

    let wanted = picker.missing_index();
    picker.mark_index_requested(&wanted);
    picker.apply_batches(vec![chunk("a", "the \"migration\" plan", 1, 1)]);
    assert_eq!(
        picker
            .matches
            .iter()
            .map(|index| picker.entries[*index].id.as_str())
            .collect::<Vec<_>>(),
        vec!["a"],
        "an unclosed quote is a term, not an error"
    );
}

// Verifies: gh #395 slice 5 - **the index is keyed by session id and pruned with the
// listing.** A snapshot that no longer carries a session drops its text (a deleted
// session must not keep a megabyte alive), and a rename keeps it (the id did not
// change).
#[test]
fn a_listing_snapshot_prunes_the_index_it_replaces() {
    let mut picker = ResumePicker::new(vec![entry("a", "Untitled a"), entry("b", "Untitled b")]);
    picker.query = "migration".to_string();
    picker.refilter();
    let wanted = picker.missing_index();
    picker.mark_index_requested(&wanted);
    picker.apply_batches(vec![
        chunk("a", "the migration plan of a", 1, 2),
        chunk("b", "the migration plan of b", 2, 2),
    ]);
    assert_eq!(picker.matches.len(), 2);

    // `b` is gone from the store: the next finished snapshot carries only `a`.
    picker.apply_batch(listing(vec![entry("a", "Untitled a")]));
    assert_eq!(
        picker
            .matches
            .iter()
            .map(|index| picker.entries[*index].id.as_str())
            .collect::<Vec<_>>(),
        vec!["a"],
        "the deleted session's text is not searched"
    );
}

// Verifies: gh #395 slice 5 - **an empty query asks for nothing**, and the index's
// progress line is hidden once the query is cleared: the tree view needs no
// conversation text, so a pass that is still running must not paint `Indexing` over
// it.
#[test]
fn an_empty_query_neither_indexes_nor_shows_progress() {
    let (mut chat, requests, _queue) = search_chat(
        vec![entry("a", "Untitled session")],
        &[("a", "the migration plan")],
    );
    for c in "migration".chars() {
        chat.handle_key(&c.to_string());
    }
    assert_eq!(
        requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        1
    );
    for _ in 0.."migration".len() {
        chat.handle_key("\x7f"); // backspace
    }
    assert!(picker(&chat).query.is_empty(), "the query is cleared");
    let frame = painted(&mut chat);
    assert!(
        !frame.contains("Indexing"),
        "the tree view carries no index line:\n{frame}"
    );
}

// Verifies: gh #395 slice 5 - **a listing refresh reopens the index pass.** The
// listing and the index share one channel, so a new listing snapshot means the
// index pass that was running on it is dead; its remaining ids must go back to
// "missing" (asked for again when the listing finishes) instead of leaving the
// picker thinking a pass is still in flight forever.
#[test]
fn a_listing_refresh_reopens_the_index_pass() {
    let mut picker = ResumePicker::new(vec![entry("a", "Untitled a"), entry("b", "Untitled b")]);
    picker.query = "migration".to_string();
    picker.refilter();
    let wanted = picker.missing_index();
    assert_eq!(wanted.len(), 2);
    picker.mark_index_requested(&wanted);
    assert!(picker.index_running(), "a pass was asked for");
    // One chunk lands, the rest never will: a listing refresh restarted the channel.
    picker.apply_batches(vec![chunk("a", "the migration plan of a", 1, 2)]);

    picker.apply_batch(listing(vec![
        entry("a", "Untitled a"),
        entry("b", "Untitled b"),
    ]));
    assert!(
        !picker.index_running(),
        "the dead pass is not still 'running'"
    );
    assert_eq!(
        picker
            .missing_index()
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        vec!["b"],
        "the session that never arrived is asked for again; the indexed one is kept"
    );
}
