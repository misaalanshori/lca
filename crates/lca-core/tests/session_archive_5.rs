//! The session archive's rules (gh #5), row by row, over the **real store**:
//! same-project scope, newest-first listing, current-session exclusion, the
//! display-view read projection (ancestry, reasoning exclusion, context edits),
//! bounded search hits and snippets, and the scan/hit/bytes budgets.
//!
//! Every row drives [`lca_core::StoreSessionArchive`] - the source the host
//! installs on every extension handle - through `SessionArchiveSource`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_protocol::{ContentBlock, FORMAT_VERSION, MessageRole, Record};
use lca_session::{Session, SessionStore};
use lca_tools::{
    MAX_ARCHIVE_HITS, MAX_ARCHIVE_SCAN_SESSIONS, MAX_ARCHIVE_SESSION_TEXT_BYTES,
    MAX_ARCHIVE_SNIPPET_CHARS, MAX_ARCHIVE_TITLE_CHARS, SessionArchiveSource,
};

struct Sandbox {
    store: Arc<SessionStore>,
    project: std::path::PathBuf,
    current: Arc<Mutex<Session>>,
}

fn sandbox(tag: &str) -> Sandbox {
    let root = lca_testkit::scratch_path(&format!("lca-archive-5-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    let store = Arc::new(SessionStore::new(root.join("data")));
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let current = store.create_session(&project, "current").expect("create");
    Sandbox {
        store,
        project,
        current: Arc::new(Mutex::new(current)),
    }
}

fn user(id: &str, ts: u64, content: &str) -> Record {
    Record::User {
        v: FORMAT_VERSION,
        ts,
        id: id.to_string(),
        parent: None,
        content: content.to_string(),
        attachments: Vec::new(),
        queue: None,
    }
}

fn assistant(id: &str, ts: u64, content: &str, reasoning: Option<&str>) -> Record {
    Record::Assistant {
        v: FORMAT_VERSION,
        ts,
        id: id.to_string(),
        parent: None,
        content: vec![ContentBlock::Text {
            text: content.to_string(),
        }],
        reasoning: reasoning.map(str::to_string),
        reasoning_signature: reasoning.map(|_| "sig-should-not-travel".to_string()),
        provider_thinking_level: None,
        model: Some("test-model".to_string()),
        provider: Some("test".to_string()),
        usage: None,
    }
}

/// Create a session with a chosen id (ordering under the test's control: ids
/// sort lexicographically, newest first) and append its records.
fn seed(sb: &Sandbox, id: &str, title: &str, records: Vec<Record>) -> Session {
    let session = sb
        .store
        .create_session_with_id(&sb.project, id, title)
        .expect("create session");
    for record in records {
        sb.store.append(&session, record).expect("append");
    }
    session
}

fn source(sb: &Sandbox) -> lca_core::StoreSessionArchive {
    lca_core::StoreSessionArchive::new(sb.store.clone(), sb.project.clone(), sb.current.clone())
}

fn shown(turns: &[Vec<lca_tools::TurnMessage>]) -> Vec<String> {
    turns
        .iter()
        .flatten()
        .map(|message| format!("{}={}", message.role.as_str(), message.text))
        .collect()
}

// Verifies: gh #5 row 1 - listing answers the project's prior sessions newest
// first, excludes the current session, and bounds/sanitises the title preview.
#[test]
fn the_session_archive_lists_prior_sessions_newest_first_with_bounded_previews() {
    let sb = sandbox("list");
    seed(
        &sb,
        "100-old",
        "the older session",
        vec![user("a", 10, "first question")],
    );
    seed(
        &sb,
        "200-mid",
        &format!("mid\nwith\ttabs\x1b[31m {}", "x".repeat(200)),
        vec![user("b", 20, "second question")],
    );
    seed(
        &sb,
        "300-new",
        "the newest session",
        vec![user("c", 30, "third question")],
    );
    // The current session holds a loud marker: it must not appear in the list.
    let current = sb.current.lock().unwrap().clone();
    sb.store
        .append(&current, user("cur", 40, "CURRENT-SESSION-MARKER"))
        .expect("append current");

    let src = source(&sb);
    let rows = src.list(10);
    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, vec!["300-new", "200-mid", "100-old"]);
    assert!(
        !rows.iter().any(|row| row.id == current.id()),
        "the current session is excluded"
    );
    assert_eq!(rows[0].messages, 1, "message count");
    assert_eq!(
        rows[0].updated_ms, 30,
        "updated timestamp is the last activity"
    );
    let preview = &rows[1].title;
    assert!(
        preview.chars().count() <= MAX_ARCHIVE_TITLE_CHARS,
        "preview is bounded: {} chars: {preview:?}",
        preview.chars().count()
    );
    assert!(
        !preview.contains('\n') && !preview.contains('\t') && !preview.contains('\x1b'),
        "preview is single-line and control-free: {preview:?}"
    );
    assert!(rows[1].title.contains("mid"), "{preview:?}");
    // A limit below the row count caps the answer.
    assert_eq!(src.list(2).len(), 2);
    assert!(src.list(0).is_empty(), "zero asks for nothing");
}

// Verifies: gh #5 row 2 - reading a prior session returns the stripped display
// turns: roles and text, no reasoning blocks, fork ancestry followed, context
// edits applied, and the tail cap honoured.
#[test]
fn reading_a_previous_session_returns_the_stripped_display_turns() {
    let sb = sandbox("read");
    let parent = seed(
        &sb,
        "100-parent",
        "parent",
        vec![
            user("u1", 10, "parent question"),
            assistant("a1", 11, "parent answer", Some("SECRET-REASONING")),
        ],
    );
    let child = sb.store.fork(&parent, "a1").expect("fork");
    sb.store
        .append(&child, user("u2", 20, "child question"))
        .expect("append child");
    sb.store
        .append(&child, assistant("a2", 21, "child answer", None))
        .expect("append child answer");
    // A context edit omits the parent's first user message on this branch.
    sb.store
        .append(
            &child,
            Record::ContextEdit {
                v: FORMAT_VERSION,
                ts: 22,
                id: "e1".to_string(),
                parent: None,
                target_id: "u1".to_string(),
                replacement: None,
            },
        )
        .expect("edit");
    // A second prior session with two turns, to prove the turn cap slices.
    seed(
        &sb,
        "200-second",
        "second",
        vec![
            user("s1", 30, "second question"),
            assistant("s2", 31, "second answer", None),
            user("s3", 32, "final question"),
            assistant("s4", 33, "final answer", None),
        ],
    );

    let src = source(&sb);
    let messages = src.read_turns(child.id(), 200).expect("read fork");
    let lines = shown(&messages);
    assert!(
        lines.contains(&"user=child question".to_string()),
        "the child's own turn travels: {lines:?}"
    );
    assert!(
        lines.contains(&"assistant=child answer".to_string()),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"assistant=parent answer".to_string()),
        "the fork's inherited history is followed: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("SECRET-REASONING")),
        "reasoning never travels: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("parent question")),
        "the context edit omits the target: {lines:?}"
    );
    assert!(
        messages
            .iter()
            .flatten()
            .all(|m| m.role != MessageRole::System),
        "no system instructions"
    );

    let one = src.read_turns("200-second", 1).expect("read tail");
    let tail = shown(&one);
    assert_eq!(
        tail,
        vec!["user=final question", "assistant=final answer"],
        "the turn cap keeps the newest turn"
    );
}

// Verifies: gh #5 row 3 - searching returns bounded hits naming the session,
// role, turn index and a snippet around the match, newest session/turn first.
#[test]
fn searching_sessions_returns_bounded_hits_with_session_and_snippet() {
    let sb = sandbox("search");
    seed(
        &sb,
        "100-old",
        "old",
        vec![user("o1", 10, "please FIND the migration plan")],
    );
    seed(
        &sb,
        "200-new",
        "new",
        vec![
            user("n1", 20, "first turn without it"),
            assistant(
                "n2",
                21,
                &format!(
                    "a long answer: {} find it {}",
                    "x".repeat(400),
                    "y".repeat(400)
                ),
                Some("hidden-reasoning"),
            ),
        ],
    );
    let current = sb.current.lock().unwrap().clone();
    sb.store
        .append(&current, user("cur", 30, "current session also has find"))
        .expect("append current");

    let src = source(&sb);
    let hits = src.search("find", 10).expect("search");
    assert!(hits.len() >= 2, "both prior sessions matched: {hits:?}");
    assert!(
        hits.iter().all(|hit| hit.session_id != current.id()),
        "the current session is excluded: {hits:?}"
    );
    // Newest session/turn first: the assistant hit in 200-new leads the older
    // session's hit.
    assert_eq!(hits[0].session_id, "200-new");
    assert_eq!(hits[0].role, MessageRole::Assistant);
    assert_eq!(hits[0].turn, 1, "the assistant answer belongs to turn 1");
    assert!(
        hits[0].snippet.to_lowercase().contains("find"),
        "the snippet contains the match: {:?}",
        hits[0].snippet
    );
    assert!(
        hits[0].snippet.chars().count() <= MAX_ARCHIVE_SNIPPET_CHARS,
        "snippet bounded: {} chars",
        hits[0].snippet.chars().count()
    );
    assert!(
        !hits
            .iter()
            .any(|hit| hit.snippet.contains("hidden-reasoning")),
        "reasoning is not searched"
    );
    let old = hits
        .iter()
        .find(|hit| hit.session_id == "100-old")
        .expect("old session hit");
    assert_eq!(old.role, MessageRole::User);
    assert_eq!(old.turn, 1);
    assert!(
        old.snippet.contains("FIND") && old.snippet.to_lowercase().contains("find"),
        "case-insensitive match keeps the original casing: {:?}",
        old.snippet
    );
    assert!(
        hits.len() <= MAX_ARCHIVE_HITS as usize,
        "hits capped at {MAX_ARCHIVE_HITS}"
    );
}

// Verifies: gh #5 row 4 - an unknown or malformed session id is refused by name.
#[test]
fn an_unknown_or_malformed_session_id_is_refused_by_name() {
    let sb = sandbox("unknown");
    seed(&sb, "100-real", "real", vec![user("a", 10, "hello")]);
    let src = source(&sb);

    let malformed = src.read_turns("../escape", 10).expect_err("malformed");
    let text = malformed.to_string();
    assert!(
        text.contains("invalid session id") && text.contains("../escape"),
        "malformed id named: {text}"
    );
    let empty = src.read_turns("", 10).expect_err("empty");
    assert!(empty.to_string().contains("invalid session id"), "{empty}");
    let unknown = src.read_turns("999-missing", 10).expect_err("unknown");
    let text = unknown.to_string();
    assert!(
        text.contains("unknown session") && text.contains("999-missing"),
        "unknown id named: {text}"
    );
    // A session in another project is not in this project's archive either.
    let other_project = std::path::PathBuf::from(&sb.project).with_file_name("other");
    std::fs::create_dir_all(&other_project).expect("mkdir");
    sb.store
        .create_session_with_id(&other_project, "100-elsewhere", "elsewhere")
        .expect("create");
    assert!(
        src.read_turns("100-elsewhere", 10).is_err(),
        "another project's session is unknown here"
    );
}

// Verifies: gh #5 row 5 - the search budgets cap sessions scanned, hits
// returned, and message-text bytes examined per session.
#[test]
fn the_search_budgets_cap_sessions_hits_and_bytes() {
    let sb = sandbox("budgets");
    // Ten matching turns in one session: hits clamp at MAX_ARCHIVE_HITS.
    let many: Vec<Record> = (0..30)
        .map(|i| user(&format!("h{i}"), 100 + i, "needle"))
        .collect();
    seed(&sb, "900-many", "many", many);
    let src = source(&sb);
    let hits = src.search("needle", 1000).expect("search many");
    assert_eq!(hits.len(), MAX_ARCHIVE_HITS as usize, "hit cap");

    // A matching session older than the scan window is never reached; one
    // inside the window is.
    for i in 0..(MAX_ARCHIVE_SCAN_SESSIONS + 2) {
        seed(
            &sb,
            &format!("{:04}-filler", 1000 + i),
            "filler",
            vec![user("f", 10, "nothing to see")],
        );
    }
    seed(
        &sb,
        "0001-ancient",
        "ancient",
        vec![user("a", 10, "farquote")],
    );
    let ancient = src.search("farquote", 10).expect("search ancient");
    assert!(
        ancient.is_empty(),
        "an older session beyond the scan window is not reached: {ancient:?}"
    );
    seed(
        &sb,
        "9999-window",
        "window",
        vec![user("w", 10, "farquote")],
    );
    let in_window = src.search("farquote", 10).expect("search window");
    assert_eq!(in_window.len(), 1, "a session inside the window is found");
    assert_eq!(in_window[0].session_id, "9999-window");

    // Per-session text budget: the newest turn spends the whole budget on
    // filler, so an older message's needle is not examined; a needle inside
    // the newest message's examined prefix is.
    let filler = "z".repeat(MAX_ARCHIVE_SESSION_TEXT_BYTES + 1024);
    seed(
        &sb,
        "9500-budget",
        "budget",
        vec![
            user("old", 10, "OLD-NEEDLE"),
            user("new", 20, &format!("NEW-NEEDLE {filler}")),
        ],
    );
    let old_hits = src.search("OLD-NEEDLE", 10).expect("search old");
    assert!(
        old_hits.is_empty(),
        "text past the per-session budget is not examined: {old_hits:?}"
    );
    let new_hits = src.search("new-needle", 10).expect("search new");
    assert!(
        new_hits.iter().any(|hit| hit.session_id == "9500-budget"),
        "text inside the budget is found: {new_hits:?}"
    );
}
