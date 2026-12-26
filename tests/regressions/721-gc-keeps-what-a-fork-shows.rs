//! Gh #721: `lca session gc` keeps an attachment a fork still shows after its
//! parent compacts, and deletes it once every member hides it.
//!
//! Verifies: gh #721.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use lca_protocol::{FORMAT_VERSION, Record};
use lca_session::SessionStore;

fn user_with_attachment(id: &str, hash: &str) -> Record {
    Record::User {
        v: FORMAT_VERSION,
        ts: lca_session::now_ms(),
        id: id.to_string(),
        parent: None,
        content: "look".into(),
        attachments: vec![hash.to_string()],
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
        summary: "compacted".into(),
        strategy: "test".into(),
        usage: None,
    }
}

// Verifies: gh #721 case 1 - a parent's compaction hides the record from the
// parent but not from its fork or fork of a fork; gc keeps the file until both
// forks also compact past it.
#[test]
fn a_fork_keeps_its_attachment_after_the_parent_compacts() {
    let root = lca_testkit::scratch_path("reg721-gc-fork");
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let store = SessionStore::new(root.join("data"));
    let parent = store.create_session(&project, "parent").unwrap();
    let hash = "a".repeat(64);
    let dir = parent.dir().join("attachments");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(&hash), b"the attachment").unwrap();
    store
        .append(&parent, user_with_attachment("u1", &hash))
        .unwrap();

    let child = store.fork(&parent, "u1").unwrap();
    let grandchild = store.fork(&child, "u1").unwrap();

    store.append(&parent, compaction("c1", "u1", "u1")).unwrap();
    let deleted = store.gc(&parent).unwrap();
    assert!(
        deleted.is_empty(),
        "a fork still shows the attachment; gc must keep it: {deleted:?}"
    );
    assert!(parent.dir().join("attachments").join(&hash).is_file());
    assert_eq!(
        store.attachment_path(&child, &hash),
        Some(parent.dir().join("attachments").join(&hash))
    );
    assert_eq!(
        store.attachment_path(&grandchild, &hash),
        Some(parent.dir().join("attachments").join(&hash))
    );

    store.append(&child, compaction("c2", "u1", "u1")).unwrap();
    store
        .append(&grandchild, compaction("c3", "u1", "u1"))
        .unwrap();
    let deleted = store.gc(&parent).unwrap();
    assert_eq!(deleted, vec![hash.clone()]);
    assert!(!parent.dir().join("attachments").join(&hash).exists());
}
