//! Rows for the branch-scoped UI-state record (gh #407 §4.7).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use super::{UI_STATE_RECORD, branch_state, record_data, valid_key};
use crate::record::Record;

/// One `custom` record as the store writes it.
fn ui_state(id: &str, extension: &str, key: &str, value: Option<&str>) -> Record {
    Record::Custom {
        v: 1,
        ts: 1,
        id: id.to_string(),
        parent: None,
        custom_type: UI_STATE_RECORD.to_string(),
        data: record_data(extension, key, value),
    }
}

// Verifies: gh #407 §4.7 - the fold is latest-wins per (extension, key), a
// tombstone clears an earlier value, and another extension's record with the
// same key is not this one's state.
#[test]
fn the_newest_write_on_the_branch_wins_and_a_tombstone_clears() {
    let records = vec![
        ui_state("r1", "todo", "todos", Some("one")),
        ui_state("r2", "other", "todos", Some("not yours")),
        ui_state("r3", "todo", "todos", Some("two")),
    ];
    assert_eq!(
        branch_state(&records, "todo", "todos").as_deref(),
        Some("two")
    );
    assert_eq!(
        branch_state(&records, "other", "todos").as_deref(),
        Some("not yours")
    );

    let cleared = vec![
        ui_state("r1", "todo", "todos", Some("two")),
        ui_state("r2", "todo", "todos", None),
    ];
    assert_eq!(
        branch_state(&cleared, "todo", "todos"),
        None,
        "a tombstone reads as absent, not as an empty value"
    );
}

// Verifies: gh #407 §4.7 - a widget with no record starts empty, not failed: an
// empty chain, a chain with no ui-state record, and a key that was never written
// all fold to `none` rather than an error.
#[test]
fn a_widget_with_no_record_starts_empty_not_failed() {
    assert_eq!(branch_state(&[], "todo", "todos"), None);
    let unrelated = vec![ui_state("r1", "todo", "other-key", Some("x"))];
    assert_eq!(branch_state(&unrelated, "todo", "todos"), None);
    assert_eq!(branch_state(&unrelated, "someone-else", "other-key"), None);
}

// Verifies: gh #407 §4.7 - the key rule is one definition: the state bag's
// identifier shape, so a key can never be a path or an empty string.
#[test]
fn a_key_is_an_identifier_like_the_state_bags() {
    for good in ["todos", "plan.mode", "a-b_c9", "x"] {
        assert!(valid_key(good), "{good} is a legal key");
    }
    for bad in ["", ".hidden", "has space", "sla/sh", &"k".repeat(201)] {
        assert!(!valid_key(bad), "{bad:?} is not a legal key");
    }
}
