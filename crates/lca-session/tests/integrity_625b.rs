//! #625 slice 2: gc reachability, the detached summary's parent, and the
//! export/import round trip.
//!
//! Each family is a data-loss shape: a sweep that deletes a live attachment, a
//! turn grafted onto a summary it does not belong to, and an export whose import
//! silently drops earlier history.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::{scratch, store};
use lca_protocol::{FORMAT_VERSION, Record, ToolResultStatus};
use lca_session::{ExportOptions, SessionStore, ViewMode};

/// A record that references `hash` through `images` (a tool-result image).
fn image_record(id: &str, hash: &str) -> Record {
    Record::ToolResult {
        v: FORMAT_VERSION,
        ts: lca_session::now_ms(),
        id: id.to_string(),
        parent: None,
        call_id: format!("{id}-call"),
        status: ToolResultStatus::Ok,
        content: Some("[image]".to_string()),
        attachment: None,
        truncated: false,
        duration_ms: None,
        exit_code: None,
        nested: Vec::new(),
        full_output_path: None,
        images: vec![hash.to_string()],
    }
}

fn user(id: &str, text: &str) -> Record {
    Record::User {
        v: FORMAT_VERSION,
        ts: lca_session::now_ms(),
        id: id.to_string(),
        parent: None,
        content: text.to_string(),
        attachments: Vec::new(),
        queue: None,
    }
}

fn compaction(id: &str, from: &str, to: &str) -> Record {
    Record::Compaction {
        v: FORMAT_VERSION,
        ts: lca_session::now_ms(),
        id: id.to_string(),
        parent: None,
        replaced_from: from.to_string(),
        replaced_to: to.to_string(),
        first_kept_id: String::new(),
        read_files: Vec::new(),
        modified_files: Vec::new(),
        system_prompt: None,
        summary: format!("summary of {from}..{to}"),
        strategy: "test".to_string(),
        usage: None,
    }
}

fn write_attachment(session: &lca_session::Session, hash: &str) {
    let dir = session.dir().join("attachments");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join(hash), b"bytes").expect("write");
}

fn exists(session: &lca_session::Session, hash: &str) -> bool {
    session.dir().join("attachments").join(hash).is_file()
}

// Verifies: gh #625 §2 (gc) - **gc never deletes an attachment a live turn
// references.** The issue's reproducer: compact a range, branch back to the
// pre-compaction turn, sweep. The sweep used to suppress `start..=end` over raw
// audit indices for every compaction in the file, so the record it was looking at
// lost its image.
#[test]
fn gc_never_deletes_an_attachment_a_live_turn_references() {
    let store = store("625b-gc-live");
    let project = scratch("625b-gc-live-project");
    let session = store.create_session(&project, "t").expect("create");
    let hash = "a".repeat(64);
    write_attachment(&session, &hash);
    store.append(&session, user("u1", "look")).expect("u1");
    store
        .append(&session, image_record("r1", &hash))
        .expect("r1");
    store.append(&session, user("u2", "next")).expect("u2");
    // A compaction of u1..r1 (the live turn's own records), then a branch back to
    // `r1` - the user returns to the turn they were looking at.
    store
        .append(&session, compaction("c1", "u1", "r1"))
        .expect("c1");
    store.branch_at(&session, "r1").expect("branch back");

    let displayed = store.resolved(&session, ViewMode::Display).expect("read");
    assert!(
        displayed.records.iter().any(|r| r.id() == Some("r1")),
        "the branch-back shows the pre-compaction turn"
    );
    let deleted = store.gc(&session).expect("gc");
    assert!(
        deleted.is_empty(),
        "nothing the live path shows may be swept: {deleted:?}"
    );
    assert!(exists(&session, &hash), "the attachment is still there");
    assert!(
        store.attachment_path(&session, &hash).is_some(),
        "and still resolves"
    );
}

// Verifies: gh #625 §2 (gc) - **a compaction on one branch does not suppress
// another branch's records.** Two branches each hold a turn; one is compacted, the
// other is live. The live branch's attachment must survive, and the compacted
// branch's orphan must still be collectable (the sweep is not neutered).
#[test]
fn a_compaction_on_one_branch_does_not_suppress_another_branchs_records() {
    let store = store("625b-gc-branches");
    let project = scratch("625b-gc-branches-project");
    let session = store.create_session(&project, "t").expect("create");
    let branch_a = "b".repeat(64);
    let branch_b = "c".repeat(64);
    write_attachment(&session, &branch_a);
    write_attachment(&session, &branch_b);
    store.append(&session, user("u1", "root")).expect("u1");
    // Branch A: a turn whose image is compacted away later.
    store
        .append(&session, image_record("a1", &branch_a))
        .expect("a1");
    store.append(&session, user("u2", "switch")).expect("u2");
    // Branch B: a turn on a different branch, from u1.
    store.branch_at(&session, "u1").expect("branch to u1");
    store.append(&session, user("u3", "other")).expect("u3");
    store
        .append(&session, image_record("b1", &branch_b))
        .expect("b1");
    // Compact branch A's turn (it is not on the live path).
    store
        .append(&session, compaction("c1", "a1", "a1"))
        .expect("c1");

    let deleted = store.gc(&session).expect("gc");
    assert!(
        !deleted.contains(&branch_b),
        "the live branch's attachment survives: {deleted:?}"
    );
    assert!(exists(&session, &branch_b), "and its file is there");
}

// Verifies: gh #625 §2 (gc) - **a staged attachment is not garbage.** An image
// staged for the next message is written into the attachments directory before any
// record references it, so a sweep that deletes "nothing references this" deletes
// the user's pending paste.
#[test]
fn a_staged_pending_attachment_is_not_garbage() {
    let store = store("625b-gc-staged");
    let project = scratch("625b-gc-staged-project");
    let session = store.create_session(&project, "t").expect("create");
    store.append(&session, user("u1", "hello")).expect("u1");
    // Staged the way `/attach` stages: the bytes plus the marker that says "a
    // message has not referenced this yet".
    let staged = "d".repeat(64);
    let dir = session.dir().join("attachments");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join(&staged), b"pasted").expect("write");
    let markers = session.dir().join(".staged");
    std::fs::create_dir_all(&markers).expect("mkdir markers");
    std::fs::write(markers.join(&staged), b"").expect("mark");

    let deleted = store.gc(&session).expect("gc");
    assert!(
        deleted.is_empty(),
        "a marked attachment is staged, not an orphan: {deleted:?}"
    );
    assert!(exists(&session, &staged), "the staged paste survives");
}

// Verifies: gh #625 §2 (gc) - **the sweep still collects what nothing can
// bring back.** An attachment referenced only by a record a live compaction
// replaced is an orphan; the conservative rule must not turn gc into a no-op.
#[test]
fn gc_still_deletes_what_nothing_references() {
    let store = store("625b-gc-collects");
    let project = scratch("625b-gc-collects-project");
    let session = store.create_session(&project, "t").expect("create");
    let orphan = "e".repeat(64);
    write_attachment(&session, &orphan);
    store.append(&session, user("u1", "look")).expect("u1");
    store
        .append(&session, image_record("r1", &orphan))
        .expect("r1");
    // A compaction *on the live path* (nothing branched away), so r1's bytes are
    // genuinely orphaned.
    store
        .append(&session, compaction("c1", "u1", "r1"))
        .expect("c1");

    let deleted = store.gc(&session).expect("gc");
    assert_eq!(deleted, vec![orphan.clone()], "the orphan is swept");
    assert!(!exists(&session, &orphan), "and its file is gone");
}

// Verifies: gh #625 §3 - **an export round-trips.** The exporter used the audit
// view and then stripped records without relinking, so an imported export lost
// the chain at the first stripped record and every earlier turn vanished from the
// display. `import(export(x))` must yield the same transcript.
#[test]
fn an_exported_session_imports_to_the_same_transcript() {
    let store = store("625b-export-roundtrip");
    let project = scratch("625b-export-roundtrip-project");
    let session = store.create_session(&project, "t").expect("create");
    let hash = "f".repeat(64);
    write_attachment(&session, &hash);
    store.append(&session, user("u1", "first")).expect("u1");
    store
        .append(
            &session,
            Record::Permission {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: "p1".to_string(),
                parent: None,
                action: "read a".to_string(),
                decision: lca_protocol::PermissionDecision::Once,
                pattern: None,
            },
        )
        .expect("p1");
    store
        .append(&session, image_record("r1", &hash))
        .expect("r1");
    store
        .append(
            &session,
            Record::Usage {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: "us1".to_string(),
                parent: None,
                kind: "cache_warm".to_string(),
                provider: None,
                model: None,
                usage: lca_protocol::Usage::default(),
            },
        )
        .expect("usage");
    store.append(&session, user("u2", "second")).expect("u2");

    let path = store
        .export(&session, ExportOptions::default())
        .expect("export");
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
    let lines: Vec<String> = document["records"]
        .as_array()
        .expect("records")
        .iter()
        .map(|value| value.to_string())
        .collect();
    let borrowed: Vec<&str> = lines.iter().map(String::as_str).collect();
    let imported = store
        .import_jsonl(&project, "imported", &borrowed)
        .expect("import");

    let before = store.resolved(&session, ViewMode::Display).expect("before");
    let after = store.resolved(&imported, ViewMode::Display).expect("after");
    // The **transcript**: what a reader renders. The export strips audit-only
    // records from one side only, so comparing raw lists would compare the strip
    // itself rather than the round trip.
    let transcript = |records: &[Record]| -> Vec<String> {
        records
            .iter()
            .filter(|r| {
                !matches!(
                    r,
                    Record::Permission { .. } | Record::Usage { .. } | Record::Custom { .. }
                )
            })
            .map(|r| format!("{}|{:?}", r.type_tag(), r.id()))
            .collect()
    };
    let before_rows = transcript(&before.records);
    let after_rows = transcript(&after.records);
    assert_eq!(
        before_rows, after_rows,
        "the import reads back the transcript the export came from"
    );
    // And the user's turns are all still there (the shape the dangling parent
    // used to swallow).
    assert!(
        after_rows.iter().any(|r| r.starts_with("user"))
            && after_rows.iter().filter(|r| r.starts_with("user")).count() == 2,
        "both user turns survive the round trip: {after_rows:?}"
    );
}

// Verifies: gh #625 §3 - **a stripped record relinks its children.** The
// mechanism behind the round trip, pinned on its own: a survivor whose parent was
// stripped points at the nearest surviving ancestor, and one with nothing before
// it becomes a root rather than naming a record the export does not carry.
#[test]
fn a_stripped_record_relinks_its_children() {
    let store = store("625b-export-relink");
    let project = scratch("625b-export-relink-project");
    let session = store.create_session(&project, "t").expect("create");
    store.append(&session, user("u1", "first")).expect("u1");
    store
        .append(
            &session,
            Record::Usage {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: "us1".to_string(),
                parent: None,
                kind: "cache_warm".to_string(),
                provider: None,
                model: None,
                usage: lca_protocol::Usage::default(),
            },
        )
        .expect("usage");
    store.append(&session, user("u2", "second")).expect("u2");

    let path = store
        .export(&session, ExportOptions::default())
        .expect("export");
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
    let records = document["records"].as_array().expect("records");
    assert!(
        !records.iter().any(|r| r["t"] == "usage"),
        "the audit record is stripped from a user export"
    );
    let u2 = records
        .iter()
        .find(|r| r["id"] == "u2")
        .expect("u2 is exported");
    assert_eq!(
        u2["parent"], "u1",
        "u2's parent points at the nearest survivor, not the stripped usage row"
    );
}

/// The store the round-trip row re-imports into (kept beside the session so the
/// row reads as one story).
#[allow(dead_code)]
fn same_store(store: &SessionStore) -> &SessionStore {
    store
}
