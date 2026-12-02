//! Session integrity (gh #625): the id is a path segment, the tail of the log is
//! repairable, and materialization has one order.
//!
//! The first family is security-shaped: `SessionStore::session` builds a path out
//! of an id a user typed, so an unvalidated id reads across projects and would let
//! `trash` write outside `<root>/trash/`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::{scratch, store, user_record};

// Verifies: gh #625 §1 - **a session id cannot climb out of the store.** The
// refusal names the id rule (`InvalidId`), never "not found", because a hidden
// attempt is worse than a refused one.
#[test]
fn a_session_id_cannot_climb_out_of_the_store() {
    let store = store("625-traversal");
    let project = scratch("625-traversal-project");
    let real = store.create_session(&project, "real").expect("create");
    let other_project = scratch("625-traversal-other");
    let other = store
        .create_session(&other_project, "other")
        .expect("create other");

    // `../<other-project>/<id>`: a sibling project's session, read through this
    // project's handle.
    let sibling = format!(
        "../{}/{}",
        other
            .dir()
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy(),
        other.id()
    );
    // The other-project path, spelled as a traversal from this project's dir.
    let traversal = format!("../{}", other.dir().file_name().unwrap().to_string_lossy());
    for attempt in [
        "..",
        "../",
        "...",
        sibling.as_str(),
        traversal.as_str(),
        "/etc",
        "..\\other",
        "a/b",
        "",
        "x\0y",
    ] {
        let outcome = store.session(&project, attempt);
        match outcome {
            Err(lca_session::Error::InvalidId { id }) => {
                assert_eq!(id, attempt, "the refusal names what was asked for");
            }
            other => panic!("`{attempt}` must be refused as an invalid id, got {other:?}"),
        }
    }
    // The two real sessions are still reachable by their own ids.
    assert_eq!(
        store.session(&project, real.id()).expect("real").id(),
        real.id()
    );
    assert_eq!(
        store
            .session(&other_project, other.id())
            .expect("other")
            .id(),
        other.id()
    );
}

// Verifies: gh #625 §1 - **a trash path cannot escape the root.** The trash name
// is built from the id, so the id rule is what keeps it inside; this row drives
// the store's own trash and asserts where the directory lands.
#[test]
fn a_trash_path_cannot_escape_the_root() {
    let store = store("625-trash");
    let project = scratch("625-trash-project");
    let session = store.create_session(&project, "bye").expect("create");
    let trashed = store.trash(&session).expect("trash");
    let root = scratch_root(&store);
    assert!(
        trashed.starts_with(&root),
        "the trash entry stays under the store root: {} vs {}",
        trashed.display(),
        root.display()
    );
    assert!(!session.dir().exists(), "the session directory moved");
    assert!(trashed.join("log.jsonl").is_file(), "with its log");
}

/// The store's root directory (its parent holds `sessions/` and `trash/`).
fn scratch_root(store: &lca_session::SessionStore) -> std::path::PathBuf {
    store
        .sessions_dir()
        .parent()
        .expect("the root has a parent")
        .to_path_buf()
}

// Verifies: gh #625 §1 - **the fix does not narrow the legal set.** Opening now
// consults the same predicate creation always did, so the set is exactly the set
// `create_session_with_id` accepts - dots, dashes and underscores inside a name
// still work, and an id creation refuses is refused by lookup for the same
// reason (rather than being "narrowed" by a second rule).
#[test]
fn a_legitimate_id_still_works() {
    let store = store("625-legal-ids");
    let project = scratch("625-legal-ids-project");
    for id in ["2026-12-02-a", "a.b", "a_b-c", "X9", "0", "a..b"] {
        assert!(
            lca_session::valid_session_id(id),
            "`{id}` is a legal id by the crate's own predicate"
        );
        let session = store
            .create_session_with_id(&project, id, "t")
            .unwrap_or_else(|err| panic!("`{id}` is a legal id: {err}"));
        store
            .append(&session, user_record("u1", "hi"))
            .expect("append");
        assert_eq!(
            store.session(&project, id).expect("lookup").id(),
            id,
            "`{id}` round-trips through the store"
        );
        assert!(session.log_path().is_file());
    }
    // The two sides agree on what is illegal, which is the property: a name
    // creation refuses cannot be opened by a second, looser rule.
    for id in ["café-1", "..", ".hidden", "trailing-", "with space"] {
        assert!(!lca_session::valid_session_id(id), "`{id}` is illegal");
        assert!(
            store.create_session_with_id(&project, id, "t").is_err(),
            "creation refuses `{id}`"
        );
        assert!(
            matches!(
                store.session(&project, id),
                Err(lca_session::Error::InvalidId { .. })
            ),
            "and so does lookup"
        );
    }
}

// Verifies: gh #625 §1 - **a parent id in `meta.json` cannot reach another
// project.** The fork chain is the one place a *file* supplies an id, and a
// hand-edited `parent_session` is a path segment: `../<other-project>/<id>`
// resolves to a real directory, so the `is_dir` check does not stop it - the
// validating constructor does.
#[test]
fn a_parent_id_from_meta_json_cannot_walk_out_of_the_store() {
    let store = store("625-meta-parent");
    let project = scratch("625-meta-parent-project");
    let child = store
        .create_session(&project, "child")
        .expect("create child");
    let other_project = scratch("625-meta-parent-other");
    let other = store
        .create_session(&other_project, "other")
        .expect("create other");
    let other_key = other
        .dir()
        .parent()
        .and_then(|dir| dir.file_name())
        .expect("the other project's key")
        .to_string_lossy()
        .into_owned();
    assert_ne!(
        other_key, "625-meta-parent-project",
        "two different projects"
    );

    let meta = store.meta(&child).expect("meta");
    let mut value = serde_json::to_value(&meta).expect("serialize");
    // `../<other key>/<id>`: a real directory, one level up and across.
    value["parent_session"] = serde_json::json!(format!("../{other_key}/{}", other.id()));
    value["parent_record"] = serde_json::json!("r1");
    std::fs::write(
        child.meta_path(),
        serde_json::to_vec_pretty(&value).expect("bytes"),
    )
    .expect("write the tampered meta");

    let err = store
        .read_with(&child, ViewMode::Display)
        .expect_err("a cross-project parent is refused");
    let text = err.to_string();
    assert!(
        text.contains("invalid session id"),
        "the refusal names the id rule: {text}"
    );
    assert!(text.contains(&other_key), "and what was asked for: {text}");
}

// ---- gh #625 §2: the append ----

use lca_session::ViewMode;

// Verifies: gh #625 §2 - **a torn tail costs the torn record and nothing after
// it.** A crash mid-write leaves a partial line; the next append repairs the
// tail (and says so in the log) instead of gluing a record onto it, so every
// record written before the crash - and the new one - still reads.
#[test]
fn a_torn_tail_costs_the_torn_record_and_nothing_after_it() {
    let store = store("625-torn-tail");
    let project = scratch("625-torn-tail-project");
    let session = store.create_session(&project, "t").expect("create");
    store
        .append(&session, user_record("u1", "first"))
        .expect("append");
    store
        .append(&session, user_record("u2", "second"))
        .expect("append");

    // A crash mid-record: half a line, no newline. The classic shape is a
    // truncated `assistant` record, because that is the big one.
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(session.log_path())
        .expect("open");
    use std::io::Write;
    file.write_all(br#"{"v":1,"t":"assistant","id":"a-half","content":[{"ty"#)
        .expect("write the torn tail");
    file.flush().expect("flush");
    drop(file);

    // The session reads as truncated: the reader stops at the torn line.
    let before = store.read(&session).expect("read");
    assert!(before.truncated, "the reader reports the torn tail");
    assert_eq!(before.records.len(), 3, "start + two turns");

    // The next append repairs, records the repair, and lands cleanly.
    store
        .append(&session, user_record("u3", "third"))
        .expect("append onto a torn tail");
    let after = store.read(&session).expect("read after repair");
    assert!(
        !after.truncated,
        "the log is whole again: {:?}",
        after.warnings
    );
    let ids: Vec<&str> = after.records.iter().filter_map(|r| r.id()).collect();
    assert!(
        ids.contains(&"u1") && ids.contains(&"u2") && ids.contains(&"u3"),
        "every turn before and after the crash is present: {ids:?}"
    );
    assert!(
        !ids.contains(&"a-half"),
        "the torn record is the one that was lost: {ids:?}"
    );
    let repaired: Vec<&str> = after
        .records
        .iter()
        .filter_map(|r| match r {
            lca_protocol::Record::ExtensionEvent { event, detail, .. } => {
                Some(if event == "log-tail-repaired" {
                    detail.as_str()
                } else {
                    ""
                })
            }
            _ => None,
        })
        .collect();
    assert_eq!(repaired.len(), 1, "one repair, in the log's own vocabulary");
    assert!(
        repaired[0].contains("torn record"),
        "and it names what happened: {:?}",
        repaired[0]
    );
    // The dropped bytes survive beside the log, not in it.
    let backups = session.dir().join("backups");
    let kept = std::fs::read_dir(&backups)
        .expect("a backups directory")
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("truncated-")
        })
        .count();
    assert_eq!(kept, 1, "the torn bytes are kept for inspection");
}

// Verifies: gh #625 §2 - **a complete record whose newline was lost is kept.**
// The repair is additive when the tail parses: the record was never torn, only
// its terminator was lost, so dropping it would lose a record that survived.
#[test]
fn a_complete_record_without_its_newline_is_kept() {
    let store = store("625-missing-newline");
    let project = scratch("625-missing-newline-project");
    let session = store.create_session(&project, "t").expect("create");
    store
        .append(&session, user_record("u1", "first"))
        .expect("append");
    // Strip the newline: a write that landed, a terminator that did not.
    let text = std::fs::read_to_string(session.log_path()).expect("read");
    std::fs::write(session.log_path(), text.trim_end_matches('\n')).expect("rewrite");

    store
        .append(&session, user_record("u2", "second"))
        .expect("append after a lost newline");
    let outcome = store.read(&session).expect("read");
    let ids: Vec<&str> = outcome.records.iter().filter_map(|r| r.id()).collect();
    assert!(
        ids.contains(&"u1") && ids.contains(&"u2"),
        "both records survive: {ids:?}"
    );
    assert!(
        !outcome
            .records
            .iter()
            .any(|r| matches!(r, lca_protocol::Record::ExtensionEvent { event, .. } if event == "log-tail-repaired")),
        "nothing was dropped, so there is no repair to announce"
    );
}

// Verifies: gh #625 §2 - **an append is one write.** Two `write_all`s leave a
// window in which a record is half on disk, which is the window the crash rows
// above have to repair afterwards. The shape is the contract here, so the row
// reads it: `append` builds the whole line - plus any repair marker - into one
// buffer and issues exactly one write, after the tail has been made safe.
#[test]
fn an_append_does_not_split_a_record_across_two_writes() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/store/write.rs"),
    )
    .expect("read store/write.rs");
    let append = source
        .split("pub fn append(")
        .nth(1)
        .expect("`append` is declared")
        .split("fn heal_tail(")
        .next()
        .expect("the body ends before `heal_tail`");
    assert_eq!(
        append.matches("write_all(").count(),
        1,
        "one write_all for one record: {append}"
    );
    let write = append.find("write_all(").expect("the write");
    let flush = append.find(".flush()").expect("the flush");
    assert!(write < flush, "the write comes before the flush");
    // The tail is healed *before* the write, so the record never lands on a
    // partial line; and the buffer is assembled first, so the repair marker and
    // the record are one write too.
    let heal = append.find("heal_tail(").expect("the tail check");
    assert!(heal < write, "the tail is checked first");
    assert!(
        append.contains("buffer.extend_from_slice(line.as_bytes())"),
        "the record joins the buffer rather than a second write: {append}"
    );
    assert!(
        source.contains("truncating.set_len(offset)"),
        "the repair truncates the torn tail"
    );
}

// Verifies: gh #625 §2 - **a corrupt line in the middle of a log is reported,
// not silently skipped.** Nothing can repair it (the writer never produced it),
// so the reader stops there - but the report names the line and the reason, which
// is what tells a user the file is foreign rather than empty.
#[test]
fn a_corrupt_middle_line_is_reported_not_silently_dropped() {
    let store = store("625-corrupt-middle");
    let project = scratch("625-corrupt-middle-project");
    let session = store.create_session(&project, "t").expect("create");
    store
        .append(&session, user_record("u1", "first"))
        .expect("append");
    store
        .append(&session, user_record("u2", "second"))
        .expect("append");
    // Splice a garbage line between the two records.
    let mut text = std::fs::read_to_string(session.log_path()).expect("read");
    let splice = text.find("\"u2\"").expect("the second record");
    let line_start = text[..splice].rfind('\n').expect("a line before it") + 1;
    text.insert_str(line_start, "{\"not\":\"a record\"}\n");
    std::fs::write(session.log_path(), text).expect("write");

    let outcome = store.read(&session).expect("read");
    assert!(outcome.truncated, "the reader reports corruption");
    assert_eq!(
        outcome.records.len(),
        2,
        "it stops at the corrupt line: start + u1"
    );
    let warning = outcome
        .warnings
        .iter()
        .find(|warning| warning.contains("unparseable") || warning.contains("version"))
        .unwrap_or_else(|| panic!("a warning names the line: {:?}", outcome.warnings));
    assert!(warning.contains("line 3"), "and it names where: {warning}");
    let _ = ViewMode::Display;
}

// ---- gh #625 §3: the migration ----

/// A session whose log holds a record this reader does not understand (`v:2`,
/// unknown tag) between two linkable records - the issue's exact shape.
fn session_with_a_future_record(name: &str) -> (lca_session::SessionStore, lca_session::Session) {
    let store = store(name);
    let project = scratch(&format!("{name}-project"));
    let session = store.create_session(&project, "migrate").expect("create");
    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .open(session.log_path())
        .expect("open");
    use std::io::Write as _;
    // Two parentless records an older release would have written, with a future
    // record between them.
    writeln!(
        log,
        r#"{{"v":1,"t":"user","ts":1,"id":"u1","content":"one","attachments":[]}}"#
    )
    .expect("u1");
    writeln!(
        log,
        r#"{{"v":2,"t":"future-thing","ts":2,"id":"f1","payload":{{}}}}"#
    )
    .expect("f1");
    writeln!(
        log,
        r#"{{"v":1,"t":"user","ts":3,"id":"u2","content":"two","attachments":[]}}"#
    )
    .expect("u2");
    (store, session)
}

// Verifies: gh #625 §3 - **a record the reader cannot understand is not a link
// target.** `stamp_log` used to advance its predecessor over a `v:2` line, so the
// next record was stamped with a parent the reader skips: the chain dangles, the
// display view changes, and the migration failed *after* it had rewritten the log.
#[test]
fn a_future_record_never_becomes_a_parent() {
    let (store, session) = session_with_a_future_record("625-future-stamp");
    let before = std::fs::read(session.log_path()).expect("read");
    let report = store.migrate(&session).expect("the migration verifies");
    assert!(!report.already_current, "there was work to do");
    let text = std::fs::read_to_string(session.log_path()).expect("read");
    let u2 = text
        .lines()
        .find(|line| line.contains(r#""id":"u2""#))
        .expect("u2");
    assert!(
        !u2.contains(r#""parent":"f1""#),
        "u2 is not linked to a record the reader skips: {u2}"
    );
    assert!(
        u2.contains(r#""parent":"u1""#),
        "it links to the last record the reader understands: {u2}"
    );
    assert_ne!(
        before,
        std::fs::read(session.log_path()).expect("read"),
        "the log was rewritten"
    );
    assert!(report.backup.is_some(), "with a backup");
}

// Verifies: gh #625 §3 - **a corrupt `meta.json` refuses the migration.** The
// version check read the metadata through `.ok()`, so a file nobody could parse
// mapped to `mismatched: false` - "the metadata agrees" - and the migration ran
// against a version it never checked.
#[test]
fn a_corrupt_meta_json_refuses_the_migration() {
    let (store, session) = session_with_a_future_record("625-corrupt-meta");
    std::fs::write(session.meta_path(), b"{ not json").expect("corrupt the meta");
    let before = std::fs::read(session.log_path()).expect("read");
    let err = store.migrate(&session).expect_err("a corrupt meta refuses");
    let text = err.to_string();
    assert!(
        text.contains("meta.json"),
        "the copy names the file: {text}"
    );
    assert_eq!(
        std::fs::read(session.log_path()).expect("read"),
        before,
        "and the log is untouched"
    );
}

// The rollback row lives in `migrate.rs`'s own unit tests: with the stamp rule
// above, a well-formed log cannot fail verification - which is the point of the
// fix - so the branch is driven directly there, beside the function it guards.

// ---- gh #625 §4: materialization ----

/// The two calls `/attach` makes, in order: materialize, then write the bytes
/// into `attachments/<hash>` (the CLI's `command_attach` sequence; `lca-session`
/// cannot call `lca_core::store_image_bytes`, so the row performs its shape).
fn attach(store: &lca_session::SessionStore, session: &lca_session::Session) -> String {
    store
        .ensure_materialized(session)
        .expect("materialize before staging content");
    let hash = "0123456789abcdef".to_string();
    let dir = session.dir().join("attachments");
    std::fs::create_dir_all(&dir).expect("attachments dir");
    std::fs::write(dir.join(&hash), b"image bytes").expect("write attachment");
    hash
}

// Verifies: gh #625 §4 - **an attachment on a fresh session materializes it
// first.** `/attach` used to create `<session>/attachments/<hash>` on a pending
// session, which left `(pending, dir, no meta, no log)`: every reader then
// treated the directory as a session and got `ENOENT` on `meta.json`, and no exit
// path could clean it up.
#[test]
fn an_attachment_on_a_fresh_session_materializes_it_first() {
    let store = store("625-attach-materializes");
    let project = scratch("625-attach-materializes-project");
    let session = store.new_pending(&project, "fresh");
    assert!(!session.dir().exists(), "nothing on disk yet");

    let staged = attach(&store, &session);

    // The session is real now: meta, header, and the bytes.
    assert!(session.meta_path().is_file(), "meta.json landed");
    assert!(session.log_path().is_file(), "the log landed");
    let outcome = store.read(&session).expect("the session reads");
    assert!(
        matches!(
            outcome.records.first(),
            Some(lca_protocol::Record::SessionStart { .. })
        ),
        "and the log begins with its header: {:?}",
        outcome.records.first()
    );
    assert!(
        session.dir().join("attachments").join(&staged).is_file(),
        "the attachment is in the real session directory"
    );
}

// Verifies: gh #625 §4 - **a retry after a failed materialize does not write a
// headerless record.** The pending entry was removed before the header was
// written, so a failure between the two left a directory no retry could
// materialize: the retry saw no spec and appended at line 1. The entry is now
// held until the header exists, and the belt repairs the "meta but no log" shape.
#[test]
fn a_retry_after_a_failed_materialize_does_not_write_a_headerless_record() {
    let store = store("625-retry-materialize");
    let project = scratch("625-retry-materialize-project");
    let session = store.new_pending(&project, "retry");
    // The state a crashed materialize leaves: the directory and `meta.json`
    // exist, the log does not.
    std::fs::create_dir_all(session.dir()).expect("mkdir");
    let meta = store.meta(&session).expect_err("no meta yet").to_string();
    assert!(
        meta.contains("No such file") || meta.contains("cannot find"),
        "{meta}"
    );
    // The meta a crashed materialize leaves: the store's own shape, built by
    // materializing a *different* pending session and copying its file.
    let other_store = common::store("625-retry-materialize-meta");
    let other_project = scratch("625-retry-materialize-meta-project");
    let other = other_store.new_pending(&other_project, "retry");
    other_store
        .append(&other, user_record("u0", "seed"))
        .expect("materialize the template");
    std::fs::copy(other.meta_path(), session.meta_path()).expect("copy the meta");

    store
        .append(&session, user_record("u1", "after the crash"))
        .expect("append onto the half-materialized session");
    let outcome = store.read(&session).expect("read");
    match outcome.records.first() {
        Some(lca_protocol::Record::SessionStart { .. }) => {}
        other => panic!("the log must begin with its header, got {other:?}"),
    }
    assert!(
        outcome.records.iter().any(|r| r.id() == Some("u1")),
        "and the record that triggered the repair is there"
    );
    assert_eq!(outcome.records.len(), 2, "one header, one record");
}

// Verifies: gh #625 §4 - **a directory without `meta.json` is not a session.** It
// is not reachable by path, it is not listed, and the chain's own guard for a
// directory that loses its meta mid-read is pinned by the source row below (no
// public call produces that state any more - which is why it is a belt).
#[test]
fn a_directory_without_meta_json_is_not_a_session() {
    let store = store("625-zombie-dir");
    let project = scratch("625-zombie-dir-project");
    let session = store.create_session(&project, "real").expect("create");
    store
        .append(&session, user_record("u1", "hi"))
        .expect("append");
    // The zombie an older `/attach` could leave: a session directory with no
    // meta.json (and no log).
    let zombie = session
        .dir()
        .parent()
        .expect("project dir")
        .join("2026-01-01-zombie");
    std::fs::create_dir_all(zombie.join("attachments")).expect("mkdir");

    let refused = store
        .session_ref(&project, &zombie.to_string_lossy())
        .expect_err("a directory with no meta.json is not a session by path either");
    assert!(
        refused.to_string().contains("2026-01-01-zombie"),
        "the refusal names the directory: {refused}"
    );
    let listed = store.list_sessions(&project).expect("list");
    assert!(
        listed
            .iter()
            .all(|summary| summary.id != "2026-01-01-zombie"),
        "a directory with no meta.json is not listed: {listed:?}"
    );
    // (Opening the same id through `new_pending_with_id` *is* a claim on it - the
    // store then writes the meta and header it was missing, which is the repair
    // rather than a violation. The belt that refuses to write into a directory it
    // never created has no public producer left, so it stays unpinned by a row.)
}

// Verifies: gh #625 §4 - **the chain's belt for a directory that is not a
// session.** `view::chain` consults `meta.json` before reading it, so a
// directory an older build left behind makes the reader skip it with a named
// warning instead of raising `ENOENT` on every read. The state has no public
// producer any more (`/attach` materializes first, and `session_ref` refuses), so
// the guard is pinned where it lives.
#[test]
fn the_chain_consults_meta_before_reading_it() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/view.rs"),
    )
    .expect("read src/view.rs");
    let chain = source
        .split("fn chain(")
        .nth(1)
        .expect("`chain` is declared");
    let guard = chain
        .find("if !handle.meta_path().is_file()")
        .expect("the chain checks for meta.json");
    let read = chain.find("self.meta(&handle)?").expect("then reads it");
    assert!(guard < read, "the guard comes first ({guard} < {read})");
    assert!(
        chain.contains("no meta.json; skipping it"),
        "and skips with a named warning"
    );
}

// Verifies: gh #625 §4 - **a quit with nothing submitted leaves nothing
// behind.** `close` skips a session that never materialized, and a rename is the
// one thing that *is* content (the log carries it), so the rule is stated exactly
// as the format states it: nothing submitted, nothing on disk.
#[test]
fn an_empty_session_leaves_nothing_behind() {
    let store = store("625-empty-session");
    let project = scratch("625-empty-session-project");
    let session = store.new_pending(&project, "untitled");
    store.close(&session).expect("close");
    assert!(
        !session.dir().exists(),
        "a session with no records leaves no directory"
    );
    assert!(
        store.list_sessions(&project).expect("list").is_empty(),
        "and nothing is listed"
    );

    // A rename is content, and content is a session: the log opens with its
    // header and carries the entry - the property the durability row in
    // `e2e_hangup` relies on.
    let renamed = store.new_pending(&project, "untitled");
    store.rename(&renamed, "named").expect("rename");
    let log = std::fs::read_to_string(renamed.log_path()).expect("the log exists");
    assert!(
        log.lines().count() >= 2,
        "the header and the rename entry: {log}"
    );
    assert!(log.contains("named"), "{log}");
}

// Verifies: gh #625 §4 - **the pending entry is released after the header.** The
// behavioural row above cannot see the order (the header belt repairs the
// difference), which is exactly what a belt is for - so the order itself is
// pinned where it lives: `materialize` writes `meta.json` and the header, and
// only then takes the entry out of the map.
#[test]
fn the_pending_entry_is_released_after_the_header() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lazy.rs"),
    )
    .expect("read src/lazy.rs");
    let materialize = source
        .split("pub(crate) fn materialize(")
        .nth(1)
        .expect("`materialize` is declared")
        .split("fn ensure_header(")
        .next()
        .expect("its body ends before `ensure_header`");
    let meta_write = materialize
        .find("write_atomic(&session.meta_path()")
        .expect("meta.json is written");
    let header = materialize
        .find("self.append_line(")
        .expect("the header is written");
    // The *last* removal in the function is the release (the early branches take
    // an entry that needs no work).
    let release = materialize
        .rfind("pending.remove(")
        .expect("the entry is released");
    assert!(
        meta_write < header && header < release,
        "meta.json, then the header, then the release (found at {meta_write}, {header}, {release})"
    );
    // Exactly two removals: the "a present meta wins" branch (which has nothing
    // to write) and the release. A third is a release before the writes.
    assert_eq!(
        materialize.matches("pending.remove(").count(),
        2,
        "one removal per branch: {materialize}"
    );
}
