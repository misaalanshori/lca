//! Branch-scoped extension UI state (gh #407 §4.7): the record an extension's
//! widget state persists as, and the fold that reads it back for the **active
//! branch**.
//!
//! # Why a session-log record
//!
//! An extension's `lca:host/state` bag is per extension and per machine; it
//! survives a restart, and it is the wrong place for anything that belongs to
//! *this conversation* - a todo list, a badge, a chosen mode. pi keeps that in
//! the session log (`pi.appendEntry("todo-state", ...)`) and re-reads the active
//! branch's entries on `session_switch`/`session_tree`, so the widget
//! **time-travels with the branch** instead of resetting to empty or showing
//! another branch's state.
//!
//! LCA writes the same thing as one `custom` record per state write:
//!
//! ```json
//! {"t":"custom","custom_type":"ui-state","data":{"extension":"todo","key":"todos","value":"[...]"}}
//! ```
//!
//! and `"value": null` is a **tombstone**: writing `none` clears the key, so a
//! cleared widget reads as absent rather than as a value that happens to be
//! empty.
//!
//! # Why the fold is over the branch, unsuppressed
//!
//! The records it folds are the ones on the **active branch** (`lca-session`'s
//! `branch_records`): the ancestry walk from the tip with forks and `/tree`
//! jumps followed, and **without** compaction suppression - a compaction
//! replaces conversation, and a widget's saved state is not conversation, so a
//! compacted session must not silently forget it. The fold is latest-wins per
//! `(extension, key)`, which is what makes a state write on a branch visible
//! after jumping to it and a sibling branch's write invisible.
//!
//! The transcript does not render `custom` records, so a widget's state stays
//! out of the reader's transcript and out of a default export (the exporter
//! strips `custom` unless `--audit`); the log still keeps it, append-only.

use crate::record::Record;

/// The `custom_type` a UI-state record carries.
pub const UI_STATE_RECORD: &str = "ui-state";

/// The longest key, in bytes - the `lca:host/state` bag's rule, for the same
/// reason: a key is an identifier, not a document.
pub const UI_STATE_KEY_MAX: usize = 200;

/// The largest value, in bytes. Generous for a widget (todos, a badge, a
/// selected mode) and small against a session log that is append-only, so one
/// extension cannot spend a session's disk with a loop that writes per frame.
pub const UI_STATE_VALUE_MAX: usize = 64 * 1024;

/// Whether `key` is a legal UI-state key: 1 to [`UI_STATE_KEY_MAX`] ASCII
/// letters, digits, `.`, `_` or `-`, and not starting with `.`.
///
/// The same rule the `lca:host/state` bag applies, kept here so the ABI's
/// refusal and the record writer agree on one definition.
#[must_use]
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= UI_STATE_KEY_MAX
        && !key.starts_with('.')
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// The `data` of one `ui-state` record. `value: None` writes a tombstone that
/// clears the key.
#[must_use]
pub fn record_data(extension: &str, key: &str, value: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "extension": extension,
        "key": key,
        "value": value,
    })
}

/// The active branch's value for `key`, folded latest-wins over `records`.
///
/// `records` must be the **active branch's** chain (the order the display view
/// walks, oldest first) - [`crate::ui_state`] cannot resolve branches itself.
/// Returns `None` when this extension never wrote the key on this branch, or
/// when its newest write was a tombstone: a widget with no record starts empty,
/// not failed.
#[must_use]
pub fn branch_state(records: &[Record], extension: &str, key: &str) -> Option<String> {
    let mut state = None;
    for record in records {
        let Record::Custom {
            custom_type, data, ..
        } = record
        else {
            continue;
        };
        if custom_type != UI_STATE_RECORD {
            continue;
        }
        let (Some(owner), Some(entry_key)) = (
            data.get("extension").and_then(serde_json::Value::as_str),
            data.get("key").and_then(serde_json::Value::as_str),
        ) else {
            continue;
        };
        if owner != extension || entry_key != key {
            continue;
        }
        // A missing `value` is read as a tombstone, like a JSON null: a record
        // this crate wrote always carries the field, and a hand-edited one that
        // dropped it says nothing rather than resurrecting the old value.
        state = data
            .get("value")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
    }
    state
}

#[cfg(test)]
#[path = "ui_state_tests.rs"]
mod ui_state_tests;
