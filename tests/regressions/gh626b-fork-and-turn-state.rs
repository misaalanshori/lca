//! GitHub issue #626 slice 2: state that outlived the thing it described.
//!
//! Four defects, all about lifetime:
//!
//! 1. `--fork <parent> --session-id <existing>` cloned the fork directory and
//!    *then* failed to re-identify it, leaving a whole copied session on disk
//!    that nothing referenced;
//! 2. the headless sink's `last_error_class` leaked from turn 1 into turn 2;
//! 3. a fork of a truncated session did not record that its parent was, so the
//!    provenance disappeared once the parent changed;
//! 4. switching sessions in the interface left the previous session's temp
//!    directory behind.
//!
//! Rows 1-3 drive the real store. Row 2 drives the documented exit-code map with
//! each turn's own outcome (the class now lives on the outcome, so the headless
//! sink has no latch to leak). Row 4 is in `lca-cli`'s own tests because the
//! owner (`SessionTemp`) is crate-private - the one place this guard could live.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

use lca_protocol::{FORMAT_VERSION, Record};
use lca_session::SessionStore;

fn scratch(name: &str) -> PathBuf {
    lca_testkit::scratch_path(&format!("regression-gh626b-{name}"))
}

fn make_project(name: &str) -> PathBuf {
    let project = scratch(name).join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    project
}

fn user(id: &str, text: &str) -> Record {
    Record::User {
        v: FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        content: text.to_string(),
        attachments: Vec::new(),
        queue: None,
    }
}

/// The project's directory names, sorted: what "the tree is unchanged" means on
/// disk.
fn listing(project: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(project)
        .expect("read project")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// The project's **directory** names, sorted: the session directories, without
/// the index cache's temp files.
fn dirs(project: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(project)
        .expect("read project")
        .filter_map(|entry| {
            let entry = entry.expect("entry");
            entry
                .file_type()
                .expect("type")
                .is_dir()
                .then(|| entry.file_name().to_string_lossy().into_owned())
        })
        .collect();
    names.sort();
    names
}

/// A parent with one record, for the fork rows.
fn parent_with_record(store: &SessionStore, project: &Path) -> lca_session::Session {
    let parent = store.create_session(project, "parent").expect("create");
    store
        .append(&parent, user("r1", "one"))
        .expect("append parent");
    parent
}

// Verifies: gh #626 item 1 - a fork whose requested id is already taken is
// refused **before** anything is cloned, so the parent's directory, the taken
// session, and the project root are unchanged.
//
// Before the fix the clone ran first and `reid` failed afterwards, leaving a
// generated fork directory with no id the flags named.
#[test]
fn a_fork_with_a_taken_session_id_leaves_no_directory() {
    let store = SessionStore::new(scratch("taken-id-store"));
    let project = make_project("taken-id");
    let parent = parent_with_record(&store, &project);
    let taken = store
        .create_session(&project, "taken")
        .expect("create taken");
    store
        .append(&taken, user("t1", "taken's record"))
        .expect("append taken");

    // Fork directories live beside the parent under the project's session
    // root, not in the working directory.
    let sessions_dir = parent.dir().parent().expect("session root").to_path_buf();
    let before = listing(&sessions_dir);
    let err = store
        .clone_session_as(&parent, Some("Fork of parent"), Some(taken.id()))
        .expect_err("a taken id is refused");
    assert!(
        matches!(err, lca_session::Error::IdTaken { .. }),
        "the refusal names the taken id: {err}"
    );
    assert_eq!(
        listing(&sessions_dir),
        before,
        "no fork directory was created for a refused id"
    );
    assert!(
        parent.log_path().is_file(),
        "and the parent's own directory is untouched"
    );
}

// Verifies: gh #626 item 1 - a clone that fails **after** it created its
// directory removes the partial copy instead of orphaning it.
//
// The failure is injected where it is deterministic: the project's
// `index.json` becomes a directory, so the clone's final index rebuild fails
// after the fork records are already written.
#[test]
fn a_fork_that_fails_midway_leaves_no_partial_directory() {
    let store = SessionStore::new(scratch("midway-store"));
    let project = make_project("midway");
    let parent = parent_with_record(&store, &project);
    // The blocker is created after the parent's own creation/append, so only
    // the clone's rebuild hits it. Fork directories live under the project's
    // session root, beside the parent.
    let sessions_dir = parent.dir().parent().expect("session root").to_path_buf();
    let index = sessions_dir.join("index.json");
    let _ = std::fs::remove_file(&index);
    std::fs::create_dir_all(&index).expect("block the index");

    let before = dirs(&sessions_dir);
    let err = store
        .clone_session(&parent, Some("Fork of parent"))
        .expect_err("the index rebuild cannot land");
    assert!(
        matches!(err, lca_session::Error::Io(_)),
        "the failure is the injected one: {err}"
    );
    assert_eq!(
        dirs(&sessions_dir),
        before,
        "the partial fork directory was removed"
    );
}

// Verifies: gh #626 item 3 - a fork records that the history it inherited was
// truncated, and a clean parent records the opposite.
//
// The marker lands in the fork's own `meta.json`, so the provenance survives a
// parent that is later repaired, moved, or deleted. `read` reports it through
// the chain too.
#[test]
fn a_fork_records_that_its_parent_was_truncated() {
    let store = SessionStore::new(scratch("truncated-store"));
    let project = make_project("truncated");
    let parent = parent_with_record(&store, &project);
    // A line the writer cannot have produced: the reader stops there and
    // reports the log truncated.
    {
        use std::io::Write as _;
        let mut log = std::fs::OpenOptions::new()
            .append(true)
            .open(parent.log_path())
            .expect("open parent log");
        log.write_all(b"this is not a record\n").expect("corrupt");
    }

    let child = store
        .clone_session(&parent, Some("truncated fork"))
        .expect("clone a truncated parent");
    assert!(
        store.meta(&child).expect("child meta").truncated_session,
        "the fork's own meta records the inherited truncation"
    );
    assert!(
        store
            .read_with(&child, lca_session::ViewMode::Display)
            .expect("read fork")
            .truncated,
        "and the resolved read still reports it"
    );

    // The inverse keeps the flag honest: a clean parent makes a clean fork.
    let store = SessionStore::new(scratch("clean-store"));
    let project = make_project("clean");
    let parent = parent_with_record(&store, &project);
    let child = store
        .clone_session(&parent, Some("clean fork"))
        .expect("clone a clean parent");
    assert!(
        !store.meta(&child).expect("child meta").truncated_session,
        "a clean parent is not recorded as truncated"
    );
}
