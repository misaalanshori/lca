//! Attachment reachability (gh #311): the GC's mark set and the export's
//! attachment map must be the same walker, and gc must keep every hash a
//! resolved record list references while still sweeping true orphans.
//!
//! Split from `log.rs` for the workspace file ceiling (gate 11).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::{scratch, store, user_record};
use lca_protocol::{FORMAT_VERSION, Record};
use lca_session::ExportOptions;

/// A tool result carrying only image attachment hashes (gh #113/#311):
/// no text spill, so `attachment` is `None` and the record must still be
/// reachable.
fn image_result_record(id: &str, images: &[&str]) -> Record {
    Record::ToolResult {
        v: FORMAT_VERSION,
        ts: lca_session::now_ms(),
        id: id.to_string(),
        parent: None,
        call_id: format!("{id}-call"),
        status: lca_protocol::ToolResultStatus::Ok,
        content: Some("[image attachment]".to_string()),
        attachment: None,
        truncated: false,
        duration_ms: None,
        exit_code: None,
        nested: Vec::new(),
        full_output_path: None,
        images: images.iter().map(|hash| hash.to_string()).collect(),
    }
}

/// A tool result whose oversized text spilled to `attachments/<hash>`.
fn attachment_record(id: &str, hash: &str) -> Record {
    Record::ToolResult {
        v: FORMAT_VERSION,
        ts: lca_session::now_ms(),
        id: id.to_string(),
        parent: None,
        call_id: format!("{id}-call"),
        status: lca_protocol::ToolResultStatus::Ok,
        content: Some("[full output in an attachment]".to_string()),
        attachment: Some(hash.to_string()),
        truncated: true,
        duration_ms: None,
        exit_code: None,
        nested: Vec::new(),
        full_output_path: None,
        images: Vec::new(),
    }
}

fn write_attachment(session: &lca_session::Session, hash: &str, bytes: &str) {
    let dir = session.dir().join("attachments");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join(hash), bytes).expect("write attachment");
}

// Verifies: gh #311 - the GC's mark set must see EVERY hash-bearing record
// shape. A tool result that returned images (gh #113) stores its payload
// in `images` with `attachment` absent, so the old walker never matched it
// at all and gc deleted live images.
#[test]
fn gc_keeps_tool_result_images_and_still_sweeps_orphans() {
    let store = store("gc-tool-images");
    let project = scratch("gc-tool-images-project");
    let session = store.create_session(&project, "test").expect("create");
    let image_a = "1".repeat(64);
    let image_b = "2".repeat(64);
    let spill = "3".repeat(64);
    let user = "4".repeat(64);
    let orphan = "5".repeat(64);
    for (hash, body) in [
        (&image_a, "image a"),
        (&image_b, "image b"),
        (&spill, "text spill"),
        (&user, "user attachment"),
        (&orphan, "nobody references me"),
    ] {
        write_attachment(&session, hash, body);
    }

    // images only (no text spill): the shape the old walker missed.
    store
        .append(&session, image_result_record("r1", &[&image_a, &image_b]))
        .expect("append");
    // a text spill result (`attachment` Some, `images` empty).
    store
        .append(&session, attachment_record("r2", &spill))
        .expect("append");
    // a user message attachment.
    store
        .append(
            &session,
            Record::User {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: "r3".into(),
                parent: None,
                content: "look".into(),
                attachments: vec![user.clone()],
                queue: None,
            },
        )
        .expect("append");

    let deleted = store.gc(&session).expect("gc");
    assert_eq!(
        deleted,
        vec![orphan.clone()],
        "only the truly unreferenced file is swept (gc is not neutered)"
    );
    for (hash, why) in [
        (&image_a, "a tool-result image"),
        (&image_b, "a second tool-result image"),
        (&spill, "a tool-result text spill"),
        (&user, "a user attachment"),
    ] {
        assert!(
            session.dir().join("attachments").join(hash).exists(),
            "{why} referenced by a record must survive gc"
        );
    }
    assert!(
        !session.dir().join("attachments").join(&orphan).exists(),
        "the orphan is gone"
    );
}

// Verifies: gh #311 AC3 - gc's mark set and the export's attachment map are
// the SAME walker, so they cannot drift apart again. One record set through
// both must yield identical hash sets; before the fix gc dropped the
// tool-result images the export kept.
#[test]
fn gc_and_export_reach_the_same_attachment_set() {
    let store = store("gc-export-equivalence");
    let project = scratch("gc-export-equivalence-project");
    let session = store.create_session(&project, "test").expect("create");
    let image = "a1".repeat(32);
    let spill = "b2".repeat(32);
    let user = "c3".repeat(32);
    let orphan = "d4".repeat(32);
    for (hash, body) in [
        (&image, "an image"),
        (&spill, "a text spill"),
        (&user, "a user attachment"),
        (&orphan, "an orphan"),
    ] {
        write_attachment(&session, hash, body);
    }
    store
        .append(&session, image_result_record("r1", &[&image]))
        .expect("append");
    store
        .append(&session, attachment_record("r2", &spill))
        .expect("append");
    store
        .append(
            &session,
            Record::User {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: "r3".into(),
                parent: None,
                content: "look".into(),
                attachments: vec![user.clone()],
                queue: None,
            },
        )
        .expect("append");

    // What the export resolves before gc.
    let export_path = store
        .export(&session, ExportOptions::default())
        .expect("export");
    let exported: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&export_path).expect("read")).expect("json");
    let mut exported_hashes: Vec<String> = exported
        .get("attachments")
        .and_then(|v| v.as_object())
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    exported_hashes.sort();

    // gc then export again: nothing the first export listed may be gone,
    // and the second export must list exactly the same set.
    let deleted = store.gc(&session).expect("gc");
    assert_eq!(deleted, vec![orphan.clone()], "only the orphan is swept");
    assert!(
        !session.dir().join("attachments").join(&orphan).exists(),
        "the orphan is gone"
    );
    for hash in &exported_hashes {
        assert!(
            session.dir().join("attachments").join(hash).exists(),
            "gc kept every hash the export resolved: {hash}"
        );
    }
    let export_path = store
        .export(&session, ExportOptions::default())
        .expect("export again");
    let exported: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&export_path).expect("read")).expect("json");
    let mut after: Vec<String> = exported
        .get("attachments")
        .and_then(|v| v.as_object())
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    after.sort();
    assert_eq!(
        after, exported_hashes,
        "gc and export agree on reachability by construction"
    );
    assert_eq!(after.len(), 3, "image + spill + user, no orphan");
}

/// Snapshot of every path and byte length under `root`, sorted, to prove a
/// refusal deleted nothing.
fn tree(root: &std::path::Path) -> Vec<(std::path::PathBuf, u64)> {
    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        out: &mut Vec<(std::path::PathBuf, u64)>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let entry = entry.expect("entry");
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let len = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
                out.push((path.strip_prefix(root).unwrap_or(&path).to_path_buf(), len));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn append_raw(session: &lca_session::Session, line: &str) {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(session.log_path())
        .expect("open log");
    writeln!(file, "{line}").expect("append raw");
}

// Verifies: gh #721 case 2 - a damaged line or a record from a newer version
// makes gc refuse and delete nothing, instead of treating the rest as unused.
#[test]
fn gc_refuses_a_tree_it_cannot_read_to_the_end() {
    for (name, bad_line) in [
        ("gc-refuse-corrupt", "not a record".to_string()),
        (
            "gc-refuse-unknown",
            "{\"v\":99,\"t\":\"user\",\"id\":\"future\",\"ts\":1,\"content\":\"x\",\"attachments\":[\"HASH\"]}".to_string(),
        ),
    ] {
        let store = store(name);
        let project = scratch(&format!("{name}-project"));
        let parent = store.create_session(&project, "parent").expect("create");
        store
            .append(&parent, user_record("u1", "hello"))
            .expect("append");
        let fork = store.fork(&parent, "u1").expect("fork");
        let hash = if name.ends_with("unknown") {
            "b".repeat(64)
        } else {
            "a".repeat(64)
        };
        write_attachment(&fork, &hash, "orphan unless refused");
        let line = bad_line.replace("HASH", &hash);
        append_raw(&fork, &line);
        if !name.ends_with("unknown") {
            append_raw(
                &fork,
                &serde_json::to_string(&attachment_record("after", &hash)).expect("json"),
            );
        }
        let before = tree(&fork.dir());
        let err = store.gc(&fork).expect_err("gc must refuse").to_string();
        assert!(err.contains(fork.id()), "names the fork: {err}");
        assert!(err.contains("line "), "names the line: {err}");
        assert!(err.contains("Nothing was deleted"), "{err}");
        assert_eq!(tree(&fork.dir()), before, "refusal deletes nothing");
        assert!(
            fork.dir().join("attachments").join(&hash).is_file(),
            "the referenced file stays"
        );
    }
}

// Verifies: gh #721 - a fork whose parent directory is gone refuses the sweep.
#[test]
fn gc_refuses_when_a_fork_parent_is_missing() {
    let store = store("gc-refuse-parent");
    let project = scratch("gc-refuse-parent-project");
    let parent = store.create_session(&project, "parent").expect("create");
    store
        .append(&parent, user_record("u1", "hello"))
        .expect("append");
    let child = store.fork(&parent, "u1").expect("fork");
    let orphan = "c".repeat(64);
    write_attachment(&child, &orphan, "would be deleted");
    std::fs::remove_dir_all(parent.dir()).expect("remove parent");
    let before = tree(&child.dir());
    let err = store.gc(&child).expect_err("gc must refuse").to_string();
    assert!(err.contains(child.id()), "names the child: {err}");
    assert!(err.contains(parent.id()), "names the missing parent: {err}");
    assert!(err.contains("missing"), "{err}");
    assert_eq!(tree(&child.dir()), before);
}

// Verifies: gh #721 - an unreadable meta.json anywhere in the project refuses.
#[test]
fn gc_refuses_when_a_sessions_metadata_is_unreadable() {
    let store = store("gc-refuse-meta");
    let project = scratch("gc-refuse-meta-project");
    let parent = store.create_session(&project, "parent").expect("create");
    store
        .append(&parent, user_record("u1", "hello"))
        .expect("append");
    let fork = store.fork(&parent, "u1").expect("fork");
    std::fs::write(fork.meta_path(), "{").expect("corrupt meta");
    let project_key = parent.dir().parent().expect("project key");
    let before = tree(project_key);
    let err = store.gc(&parent).expect_err("gc must refuse").to_string();
    assert!(
        err.contains(fork.id()),
        "names the unreadable session: {err}"
    );
    assert!(err.contains("meta.json"), "{err}");
    assert_eq!(tree(project_key), before);
}

// Verifies: gh #721 - a stray folder beside the sessions does not stop the sweep.
#[test]
fn a_folder_that_is_not_a_session_does_not_stop_the_sweep() {
    let store = store("gc-stray-folder");
    let project = scratch("gc-stray-folder-project");
    let session = store.create_session(&project, "t").expect("create");
    let orphan = "d".repeat(64);
    write_attachment(&session, &orphan, "orphan");
    let project_key = session.dir().parent().expect("project key");
    std::fs::create_dir_all(project_key.join("x copy")).expect("mkdir");
    let deleted = store.gc(&session).expect("gc must not refuse");
    assert_eq!(deleted, vec![orphan.clone()]);
    assert!(!session.dir().join("attachments").join(&orphan).exists());
}

// Verifies: gh #721 - a dry-run plan is repeatable, writes nothing, and equals
// what the real sweep removes.
#[test]
fn a_dry_run_matches_the_real_run() {
    let store = store("gc-plan-dry");
    let project = scratch("gc-plan-dry-project");
    let session = store.create_session(&project, "t").expect("create");
    let kept = "e".repeat(64);
    let orphan = "f".repeat(64);
    write_attachment(&session, &kept, "kept bytes");
    write_attachment(&session, &orphan, "orphan bytes");
    store
        .append(&session, attachment_record("r1", &kept))
        .expect("append");

    let first = store.gc_plan(&session).expect("plan");
    let before = tree(session.dir());
    let second = store.gc_plan(&session).expect("plan again");
    assert_eq!(first, second, "same plan on an unchanged tree");
    assert_eq!(tree(session.dir()), before, "planning writes nothing");
    let hashes: Vec<String> = first.files.iter().map(|file| file.hash.clone()).collect();
    assert_eq!(hashes, vec![orphan.clone()]);
    assert_eq!(first.bytes(), "orphan bytes".len() as u64);

    let deleted = store.gc(&session).expect("gc");
    assert_eq!(deleted, hashes);
    assert!(session.dir().join("attachments").join(&kept).is_file());
    assert!(!session.dir().join("attachments").join(&orphan).exists());
}
