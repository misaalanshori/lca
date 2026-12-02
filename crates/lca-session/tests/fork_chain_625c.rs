//! The fork chain resolves a record it does not own (gh #625 §3).
//!
//! A `fork-point` names a record in the parent's file. A fork of a fork
//! therefore names a record in a grandparent's file - and `fork` used to read
//! only the parent's own log, so every inherited id answered `ForkPointMissing`.
//! The chain is the resolver's own walk (`ancestors`), nearest first.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::{scratch, store, user_record};
use lca_session::ViewMode;

/// Three sessions in a chain: the root writes two messages, its child forks at
/// the second, and the grandchild forks at the root's **first** message - an id
/// that lives two files up and in neither of the two nearer logs.
///
/// This is the shape the own-log read refused: `fork(child, "root-1")` looked in
/// the child's log, which holds a `session-start` and a `fork-point` and nothing
/// else.
// Verifies: FR-SESS-3 (a fork point resolves through the ancestry it names)
#[test]
fn a_fork_of_a_fork_resolves_a_record_from_its_ancestors() {
    let store = store("fork-chain");
    let project = scratch("fork-chain-project");
    let root = store.create_session(&project, "root").expect("create");
    store
        .append(&root, user_record("root-1", "first"))
        .expect("root-1");
    store
        .append(&root, user_record("root-2", "second"))
        .expect("root-2");

    let child = store.fork(&root, "root-2").expect("fork at the root's tip");
    store
        .append(&child, user_record("child-1", "deeper"))
        .expect("child-1");

    let grandchild = store
        .fork(&child, "root-1")
        .expect("a fork may name a record its parent inherited");

    // The grandchild's display view is the root's ancestry at that record, then
    // the grandchild's own framing - the fork point's target is honoured even
    // though it is two sessions up.
    let shown = store
        .resolved(&grandchild, ViewMode::Display)
        .expect("display");
    let ids: Vec<&str> = shown
        .records
        .iter()
        .filter_map(|record| record.id())
        .collect();
    assert!(
        ids.contains(&"root-1"),
        "the inherited fork point is in the chain: {ids:?}"
    );
    assert!(
        !ids.contains(&"root-2") && !ids.contains(&"child-1"),
        "and nothing from the path it forked away from: {ids:?}"
    );

    // The own log of the grandchild still names its immediate parent: `meta`
    // is the chain edge, and a record two files up is not a parent session.
    let meta = store.meta(&grandchild).expect("meta");
    assert_eq!(meta.parent_session.as_deref(), Some(child.id()));
    assert_eq!(meta.parent_record.as_deref(), Some("root-1"));
}

/// A fork at an id no session in the chain holds reports the chain it searched,
/// so "your log is broken" and "the record lives in a parent that is gone" read
/// differently to the person holding the file.
// Verifies: FR-SESS-3 (the refusal names what it searched)
#[test]
fn a_missing_fork_point_names_the_chain_it_searched() {
    let store = store("fork-chain-miss");
    let project = scratch("fork-chain-miss-project");
    let root = store.create_session(&project, "root").expect("create");
    store
        .append(&root, user_record("root-1", "first"))
        .expect("root-1");
    let child = store.fork(&root, "root-1").expect("fork");

    let err = store
        .fork(&child, "no-such-record")
        .expect_err("a missing fork point is refused");
    let text = err.to_string();
    assert!(text.contains("no-such-record"), "names the record: {text}");
    assert!(
        text.contains(child.id()) && text.contains(root.id()),
        "names the whole chain it searched: {text}"
    );
    assert!(
        text.contains(" <- "),
        "the chain reads as a chain, nearest first: {text}"
    );
}

/// The chain search does not make a record *appear* that the ancestry does not
/// carry: a sibling fork's record is not reachable from this session.
// Verifies: FR-SESS-3 (the search is the ancestry, not the project directory)
#[test]
fn a_siblings_record_is_not_part_of_this_chain() {
    let store = store("fork-chain-sibling");
    let project = scratch("fork-chain-sibling-project");
    let root = store.create_session(&project, "root").expect("create");
    store
        .append(&root, user_record("root-1", "first"))
        .expect("root-1");
    let left = store.fork(&root, "root-1").expect("left");
    store
        .append(&left, user_record("left-1", "left"))
        .expect("left-1");
    let right = store.fork(&root, "root-1").expect("right");

    let err = store
        .fork(&right, "left-1")
        .expect_err("a sibling's record is not in this chain");
    assert!(
        !err.to_string().contains(left.id()),
        "the chain names the parents it walked, not the sibling: {err}"
    );
}
