//! Label bookmark tests (gh #37 phase 1, ADR-0046): bookmarks name
//! records, persist as `label` records, resolve latest-wins, and ride
//! the export.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::{scratch, store, user_record};
use lca_protocol::Record;
use lca_session::ExportOptions;

// Verifies: FR-SESS-10 (naming a bookmark persists a `label` record)
#[test]
fn setting_a_label_persists_a_label_record() {
    let store = store("label-set");
    let project = scratch("label-set-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("r1", "first"))
        .expect("append");
    store
        .set_label(&session, "r1", Some("checkpoint"))
        .expect("label");

    let outcome = store.read(&session).expect("read");
    let labeled = outcome
        .records
        .iter()
        .filter_map(|record| match record {
            Record::Label {
                target_id, label, ..
            } => Some((target_id.clone(), label.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        labeled,
        vec![("r1".to_string(), Some("checkpoint".to_string()))],
        "one label record naming the target"
    );
}

// Verifies: FR-SESS-10 (the latest label per record wins; absent clears)
#[test]
fn labels_resolve_latest_wins_and_clear() {
    let store = store("label-wins");
    let project = scratch("label-wins-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("r1", "first"))
        .expect("append");
    store.set_label(&session, "r1", Some("a")).expect("a");
    store.set_label(&session, "r1", Some("b")).expect("b");
    assert_eq!(
        store.labels(&session).expect("labels").get("r1"),
        Some(&"b".to_string()),
        "latest wins"
    );
    store.set_label(&session, "r1", None).expect("clear");
    assert!(
        !store.labels(&session).expect("relist").contains_key("r1"),
        "absent clears the bookmark"
    );
}

// Verifies: FR-SESS-10 (a bookmark on nothing fails loudly)
#[test]
fn labeling_a_missing_record_fails() {
    let store = store("label-missing");
    let project = scratch("label-missing-project");
    let session = store.create_session(&project, "test").expect("create");
    let err = store
        .set_label(&session, "nope", Some("x"))
        .expect_err("missing target must fail");
    assert!(
        err.to_string().contains("nope"),
        "the error names the missing record: {err}"
    );
}

// Verifies: FR-SESS-10 (a label name resolves to its record)
#[test]
fn resolve_label_finds_the_target_by_name() {
    let store = store("label-resolve");
    let project = scratch("label-resolve-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("r1", "first"))
        .expect("append1");
    store
        .append(&session, user_record("r2", "second"))
        .expect("append2");
    store
        .set_label(&session, "r2", Some("here"))
        .expect("label");
    assert_eq!(
        store.resolve_label(&session, "here").expect("resolve"),
        Some("r2".to_string())
    );
    assert_eq!(
        store.resolve_label(&session, "missing").expect("resolve"),
        None
    );
}

// Verifies: FR-SESS-10 (the label is readable in the session export)
#[test]
fn labels_ride_the_export() {
    let store = store("label-export");
    let project = scratch("label-export-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("r1", "first"))
        .expect("append");
    store
        .set_label(&session, "r1", Some("keep"))
        .expect("label");
    let path = store
        .export(&session, ExportOptions::default())
        .expect("export");
    let text = std::fs::read_to_string(&path).expect("read export");
    assert!(
        text.contains("\"keep\"") && text.contains("\"r1\""),
        "the export carries the bookmark:\n{text}"
    );
}

// Verifies: FR-SESS-10 is labels; renames ride session-info (gh #37
// phase 3, pi's SessionInfoEntry on this vocabulary): the rename
// appends the entry and the title still resolves.
#[test]
fn rename_appends_a_session_info_entry() {
    let store = store("rename-entry");
    let project = scratch("rename-entry-project");
    let session = store.create_session(&project, "test").expect("create");
    store.rename(&session, "Refactor auth").expect("rename");

    let outcome = store.read(&session).expect("read");
    let named = outcome
        .records
        .iter()
        .filter_map(|record| match record {
            Record::SessionInfo { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(named, vec!["Refactor auth".to_string()]);

    let meta = store.meta(&session).expect("meta");
    assert_eq!(meta.title, "Refactor auth");
    assert_eq!(
        store.session_name(&session).expect("name"),
        Some("Refactor auth".to_string())
    );
}

/// Moving a name moves it: `wip` on `r1`, then `wip` on `r2`, leaves one holder.
///
/// Two maps disagreed here. `labels()` (the row marks) inserted by *target*, so
/// both rows kept `wip`; `resolve_label` (and so `/jump`) inserted by *name*, so
/// the name went to `r2`. The tree therefore marked a record `/jump wip` would
/// not go to.
// Verifies: FR-SESS-10 (`/jump` and the row marks read one map)
#[test]
fn a_moved_label_points_at_its_last_target() {
    let store = store("label-move");
    let project = scratch("label-move-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("r1", "first"))
        .expect("r1");
    store
        .append(&session, user_record("r2", "second"))
        .expect("r2");
    store.set_label(&session, "r1", Some("wip")).expect("on r1");
    store.set_label(&session, "r2", Some("wip")).expect("on r2");

    let marks = store.labels(&session).expect("marks");
    assert_eq!(
        marks.get("r2").map(String::as_str),
        Some("wip"),
        "the name is on its new record: {marks:?}"
    );
    assert!(
        !marks.contains_key("r1"),
        "and no longer on the old one: {marks:?}"
    );
    assert_eq!(
        store.resolve_label(&session, "wip").expect("resolve"),
        Some("r2".to_string()),
        "/jump lands on the same record the tree marks"
    );
    let listed: Vec<(String, String)> = store
        .label_targets(&session)
        .expect("targets")
        .into_iter()
        .collect();
    assert_eq!(
        listed,
        vec![("wip".to_string(), "r2".to_string())],
        "the listing carries the name once"
    );
}

/// Clearing the record a name moved to removes the name, not just one holder.
///
/// The issue's exact asymmetry: `wip` on `r1`, then `wip` on `r2`, then clear
/// `r2` left `labels()` still saying `r1` carries `wip` while `/jump wip`
/// answered "no such bookmark" - the stale entry came from the first record and
/// was never revisited by the clear.
// Verifies: FR-SESS-10 (a cleared name is gone from every surface)
#[test]
fn a_cleared_label_disappears_from_both() {
    let store = store("label-clear-moved");
    let project = scratch("label-clear-moved-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("r1", "first"))
        .expect("r1");
    store
        .append(&session, user_record("r2", "second"))
        .expect("r2");
    store.set_label(&session, "r1", Some("wip")).expect("on r1");
    store.set_label(&session, "r2", Some("wip")).expect("on r2");
    store.set_label(&session, "r2", None).expect("clear r2");

    assert!(
        store.labels(&session).expect("marks").is_empty(),
        "no record carries the name: {:?}",
        store.labels(&session).expect("marks")
    );
    assert_eq!(
        store.resolve_label(&session, "wip").expect("resolve"),
        None,
        "/jump agrees: there is no such bookmark"
    );
}

/// A record holds one name: renaming the same record replaces its earlier one.
// Verifies: FR-SESS-10 (the latest label per record wins)
#[test]
fn renaming_a_record_replaces_its_earlier_name() {
    let store = store("label-rename");
    let project = scratch("label-rename-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("r1", "first"))
        .expect("r1");
    store.set_label(&session, "r1", Some("keep")).expect("keep");
    store.set_label(&session, "r1", Some("wip")).expect("wip");

    let marks = store.labels(&session).expect("marks");
    assert_eq!(
        marks.get("r1").map(String::as_str),
        Some("wip"),
        "the later name wins on that record: {marks:?}"
    );
    assert_eq!(store.resolve_label(&session, "keep").expect("old"), None);
    assert_eq!(
        store.resolve_label(&session, "wip").expect("new"),
        Some("r1".to_string())
    );
}

/// A fork reads its ancestors' bookmarks and a parent does not read its child's
/// (FR-SESS-10's "a fork sees its ancestors' marks"): the chain is one-directional
/// even though the map is one shared rule.
// Verifies: FR-SESS-10 (bookmarks resolve through the fork chain)
#[test]
fn a_fork_sees_its_ancestors_labels_and_never_the_reverse() {
    let store = store("label-fork");
    let project = scratch("label-fork-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("r1", "first"))
        .expect("r1");
    // The bookmark is written before the record the child forks at, so it is
    // part of the chain the child inherits - a record after the fork point is
    // not, which is what forking means.
    store.set_label(&session, "r1", Some("here")).expect("here");
    store
        .append(&session, user_record("later", "fork at me"))
        .expect("later");
    let child = store.fork(&session, "later").expect("fork");
    store
        .append(&child, user_record("r2", "child"))
        .expect("r2");
    store.set_label(&child, "r2", Some("there")).expect("there");

    let inherited = store.labels(&child).expect("child marks");
    assert_eq!(inherited.get("r1").map(String::as_str), Some("here"));
    assert_eq!(inherited.get("r2").map(String::as_str), Some("there"));
    assert_eq!(
        store.resolve_label(&child, "here").expect("resolve"),
        Some("r1".to_string()),
        "the child jumps to a record it inherited"
    );

    assert!(
        !store
            .labels(&session)
            .expect("parent marks")
            .contains_key("r2"),
        "the parent cannot see a bookmark written after the fork"
    );
    assert_eq!(
        store.resolve_label(&session, "there").expect("resolve"),
        None
    );
}

/// A bookmark naming a record on a path the user left still resolves, and both
/// surfaces agree about it.
///
/// This is the deliberate half of gh #625 §3: the *records* a bookmark marks are
/// not path-filtered (a name is metadata about a record, and `/tree` shows every
/// branch, so `/jump` is how a user returns), while the name-to-record map is
/// single so the mark and the jump cannot disagree. Filtering the read to the
/// live path would drop a bookmark the moment the user navigated away - the
/// `/label` then `/tree` flow the feature exists for.
// Verifies: FR-SESS-10 (a bookmark on an abandoned path still resolves, once)
#[test]
fn a_label_naming_an_abandoned_records_still_appears_and_points_there() {
    let store = store("label-abandoned");
    let project = scratch("label-abandoned-project");
    let session = store.create_session(&project, "test").expect("create");
    for id in ["r1", "r2", "r3"] {
        store.append(&session, user_record(id, id)).expect("append");
    }
    store
        .set_label(&session, "r3", Some("detour"))
        .expect("label");
    store.branch_at(&session, "r1").expect("branch");
    store
        .append(&session, user_record("r4", "on the new path"))
        .expect("r4");

    let marks = store.labels(&session).expect("marks");
    assert_eq!(
        marks.get("r3").map(String::as_str),
        Some("detour"),
        "the row on the abandoned branch is still marked: {marks:?}"
    );
    assert_eq!(
        store.resolve_label(&session, "detour").expect("resolve"),
        Some("r3".to_string()),
        "and /jump lands exactly where the mark shows"
    );
}
