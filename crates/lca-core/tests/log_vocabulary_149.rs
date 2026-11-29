//! Gh #149's migration receipt: **a log written before the change reads, assembles
//! and re-serialises identically** on the build that types the vocabularies.
//!
//! The change touches no record type - `tool-result.status` is still the four wire
//! strings and `t` is still the same tag - so this is a receipt rather than a
//! migration, and the row states the whole claim by writing it down: the fixture
//! in `tests/data/session-log-pre-149/` claims the previous line, the reader
//! accepts it, the assembled conversation is what the log says, and putting every
//! record back through the serialiser produces the file's own bytes.
//!
//! What it would catch: a `#[serde(rename)]` on a vocabulary, a newtype wrapper
//! around a status, a field renamed or reordered in a record, or a default that
//! silently dropped one. None of those may ride a change that promises the wire is
//! unchanged.
//!
//! Verifies: gh #149 acceptance 3, FR-SESS-1, NFR-19.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_core::assemble;
use lca_protocol::{MessageRole, Record, ToolResultStatus};
use lca_session::ViewMode;

/// The committed pre-change log: hand-written to `docs/session-log-format.md`, with
/// the header of the line that preceded this change.
fn fixture() -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data/session-log-pre-149/log.jsonl");
    std::fs::read_to_string(&path).expect("the committed fixture")
}

/// A store whose session log is the fixture, byte for byte, the way a resumed
/// session finds it.
fn resumed(name: &str) -> (lca_session::SessionStore, lca_session::Session) {
    let root = lca_testkit::scratch_path(&format!("lca-149-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("project")).expect("project dir");
    let store = lca_session::SessionStore::new(root.join("data"));
    let session = store
        .create_session(&root.join("project"), "pre-149")
        .expect("create");
    std::fs::write(session.log_path(), fixture()).expect("write the fixture over the fresh log");
    (store, session)
}

// Verifies: gh #149 acceptance 3 - the pre-change log reads, and the **assembled**
// conversation carries the vocabulary the change is about: four tool results, one
// per status, and an assistant turn either side.
#[test]
fn a_log_written_before_the_change_assembles_into_the_same_conversation() {
    let (store, session) = resumed("vocab-149-assemble");
    let read = store.read_with(&session, ViewMode::Display).expect("read");
    assert!(!read.truncated, "nothing in the fixture is corrupt");

    let tags: Vec<&str> = read.records.iter().map(Record::type_tag).collect();
    assert_eq!(
        tags,
        [
            "session-start",
            "user",
            "assistant",
            "tool-call",
            "tool-result",
            "tool-call",
            "tool-result",
            "tool-call",
            "tool-result",
            "tool-call",
            "tool-result",
            "assistant",
            "session-end",
        ],
        "every `t` tag in the fixture is one the reader knows"
    );

    let statuses: Vec<ToolResultStatus> = read
        .records
        .iter()
        .filter_map(|record| match record {
            Record::ToolResult { status, .. } => Some(*status),
            _ => None,
        })
        .collect();
    assert_eq!(
        statuses,
        [
            ToolResultStatus::Ok,
            ToolResultStatus::Denied,
            ToolResultStatus::Timeout,
            ToolResultStatus::Error,
        ],
        "the four documented spellings still parse, one each"
    );

    let messages = assemble(&read.records, "").messages;
    let roles: Vec<MessageRole> = messages.iter().map(|message| message.role).collect();
    assert_eq!(
        roles,
        [
            // The leading empty system prompt, then the conversation: a user
            // turn, an assistant turn, one `tool` message per result (four of
            // them, one per status), and the closing assistant turn.
            MessageRole::System,
            MessageRole::User,
            MessageRole::Assistant,
            MessageRole::Tool,
            MessageRole::Tool,
            MessageRole::Tool,
            MessageRole::Tool,
            MessageRole::Assistant,
        ],
        "roles resolve from `t`, not from a per-record role field"
    );
}

// Verifies: gh #149 acceptance 3 - **the bytes do not move.** Each record
// re-serialises to the line it came from, so a change to a vocabulary's spelling
// (a `rename_all`, a newtype, a reordered field) reddens here rather than in a
// user's next resumed session.
#[test]
fn every_record_reserialises_to_the_line_it_was_read_from() {
    let fixture = fixture();
    for (index, line) in fixture.lines().enumerate() {
        let record: Record =
            serde_json::from_str(line).expect("every fixture line parses as a record");
        let back = serde_json::to_string(&record).expect("serialise");
        assert_eq!(
            back,
            line,
            "line {} changed shape on the round trip",
            index + 1
        );
        // And the tag, which is the reader's dispatch key, is stable on its own.
        let value: serde_json::Value = serde_json::from_str(line).expect("json");
        assert_eq!(
            value["t"].as_str(),
            Some(record.type_tag()),
            "line {} has one tag",
            index + 1
        );
    }
}
