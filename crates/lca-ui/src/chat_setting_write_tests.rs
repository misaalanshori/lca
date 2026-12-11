//! Gh #397 §4.3: a settings change **renders on the next frame and persists
//! behind it**, and a write that fails says so instead of leaving the optimistic
//! value standing as a lie.
//!
//! # Why the ordering is asserted, not assumed
//!
//! The obvious implementation - write, re-read the rows, paint - couples the
//! display to the disk. Measured on a pane with the config's temp path blocked,
//! `Enter` on a settings row showed the old value and froze the interface. So the
//! rows below assert the *order*: after the keypress the picked value is on
//! screen **while `has_pending_settings()` is true and the writer has not been
//! called**.

use crate::Chat;
use crate::chat::tests_support::chat;
use crate::chat_pickers::{RawIdx, SettingsPicker};
use std::sync::Arc;

/// What the host's writer was asked: `(key, value)`, `None` = removal.
type Writes = Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;

fn row(key: &str, value: &str, source: &str, values: &[&str]) -> crate::state::SettingRow {
    crate::state::SettingRow {
        section: String::new(),
        key: key.to_string(),
        label: key.to_string(),
        description: String::new(),
        value: value.to_string(),
        source: source.to_string(),
        masked: false,
        values: values.iter().map(|v| v.to_string()).collect(),
        project: None,
    }
}

/// A chat with `/settings` open on `rows`, a writer that records what it was
/// asked and answers `outcome`, and a rows hook that re-reads **from the file the
/// writer models** - so "the row agrees with the disk" is a real property here
/// rather than a fixture that always agrees.
fn setting_chat(
    rows: Vec<crate::state::SettingRow>,
    outcome: Result<(), String>,
) -> (Chat, Writes) {
    let writes: Writes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut chat = chat();
    chat.screen_mode = true;
    let file = Arc::new(std::sync::Mutex::new(rows.clone()));
    chat.world.overlays.set(SettingsPicker {
        prior_selection: None,
        rows,
        selected: RawIdx(0),
        editing: None,
        query: String::new(),
        remembered: std::collections::BTreeMap::new(),
    });
    let log = writes.clone();
    let disk = file.clone();
    chat.world.options.hooks.persist_setting =
        Some(Arc::new(move |key: &str, value: Option<String>| {
            log.lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push((key.to_string(), value.clone()));
            if outcome.is_err() {
                return outcome.clone();
            }
            // A successful write is what the next read sees.
            if let Some(row) = disk
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .iter_mut()
                .find(|row| row.key == key)
            {
                match &value {
                    Some(value) => {
                        row.value = value.clone();
                        row.source = "user file".to_string();
                    }
                    None => {
                        row.value = "auto".to_string();
                        row.source = "default".to_string();
                    }
                }
            }
            Ok(())
        }));
    let rows_source = file.clone();
    chat.world.options.hooks.settings_rows = Some(Arc::new(move || {
        rows_source
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }));
    (chat, writes)
}

/// The row for `key`, as the picker holds it.
fn picked(chat: &Chat, key: &str) -> Option<(String, String)> {
    chat.world
        .overlays
        .get::<SettingsPicker>()
        .and_then(|picker| picker.rows.iter().find(|row| row.key == key))
        .map(|row| (row.value.clone(), row.source.clone()))
}

/// The `/settings` box's own row for `label`, as the frame paints it.
///
/// The side rule (`│`) is the point: a change's notice also carries
/// `key = value`, so a search that accepted any row containing the label would
/// pass on the transcript line while the picker row still showed the old value -
/// which is exactly the defect these rows exist to catch.
fn painted_row(chat: &mut Chat, label: &str) -> String {
    let frame = chat.viewport(110, 32, 0);
    frame
        .iter()
        .map(|row| lca_tui::engine::text::strip_terminal_sequences(row))
        .find(|row| row.contains('│') && row.contains(label))
        .unwrap_or_default()
}

// Verifies: gh #397 §4.3 - **the displayed value does not wait for the write.**
// The row shows the choice while the write is still queued and the writer has not
// been called at all. This is the ordering the brief asks for: painted first,
// written after, so a slow disk cannot lag the reader's own keypress.
#[test]
fn a_changed_value_renders_before_the_write_lands() {
    let (mut chat, writes) = setting_chat(
        vec![row(
            "ui.fullscreen_wheel_lines",
            "auto",
            "default",
            &["1", "2", "3"],
        )],
        Ok(()),
    );

    chat.handle_key("\r");
    let frame = painted_row(&mut chat, "ui.fullscreen_wheel_lines");
    assert!(
        frame.contains("= 1"),
        "the choice is on the frame it was made on: {frame}"
    );
    assert_eq!(
        picked(&chat, "ui.fullscreen_wheel_lines").map(|(value, _)| value),
        Some("1".to_string()),
        "and the picker's own row carries it, not just the notice"
    );
    assert!(
        chat.has_pending_settings(),
        "and the write it belongs to is still queued"
    );
    assert!(
        writes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty(),
        "nothing has been written yet"
    );

    // The flush is the frame after: the file is written and the source column
    // catches up with it.
    assert!(chat.flush_pending_settings(), "the flush moved the frame");
    assert_eq!(
        writes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_slice(),
        &[(
            "ui.fullscreen_wheel_lines".to_string(),
            Some("1".to_string())
        )],
        "one write, of the value the reader chose"
    );
    assert!(!chat.has_pending_settings(), "the queue is drained");
    assert_eq!(
        picked(&chat, "ui.fullscreen_wheel_lines"),
        Some(("1".to_string(), "user file".to_string())),
        "and the row now says where the value came from"
    );
}

// Verifies: gh #397 §4.3 - **a failed write is not hidden by the optimistic
// value.** The row goes back to what the file holds, and the reader is told, in
// the two places they can be: a toast while the box is open, and the transcript
// for afterwards.
#[test]
fn a_failed_write_is_not_hidden_by_the_optimistic_value() {
    let (mut chat, writes) = setting_chat(
        vec![row("ui.color", "auto", "default", &["auto", "never"])],
        Err("permission denied".to_string()),
    );

    chat.handle_key("\r");
    assert!(
        painted_row(&mut chat, "ui.color").contains("= never"),
        "the frame was optimistic"
    );

    assert!(
        chat.flush_pending_settings(),
        "the failure moved the frame back"
    );
    assert_eq!(
        writes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len(),
        1,
        "the writer was asked once"
    );
    assert_eq!(
        picked(&chat, "ui.color"),
        Some(("auto".to_string(), "default".to_string())),
        "the row shows the file's truth again, not the optimistic value"
    );
    assert!(
        painted_row(&mut chat, "ui.color").contains("= auto"),
        "and the frame agrees"
    );

    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("could not save ui.color = never")
            && notice.contains("permission denied")
            && notice.contains("nothing changed"),
        "the notice names the key, the value, the reason and the outcome: {notice}"
    );
    assert!(
        !chat.toasts.is_empty(),
        "a toast is up for the reader looking at the box (the transcript is behind it)"
    );
    assert!(
        chat.toasts
            .iter()
            .any(|toast| toast.text.contains("could not save ui.color")),
        "and it is the same sentence, not a second one: {:?}",
        chat.toasts.iter().map(|t| &t.text).collect::<Vec<_>>()
    );
}

// Verifies: gh #397 §4.3 - a **live** setting's failed write says what is still
// true: the session is using the value, the file is not. The alternative copy
// ("nothing changed") would be a second lie, in the other direction.
#[test]
fn a_live_settings_failed_write_says_this_session_only() {
    let (mut chat, _writes) = setting_chat(
        vec![row("ui.thinking", "show", "user file", &["show", "hide"])],
        Err("read-only file system".to_string()),
    );

    chat.handle_key("\r");
    chat.flush_pending_settings();
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("in effect for this session, not in the file"),
        "the live half is stated: {notice}"
    );
}

// Verifies: gh #397 §4.3 - **a cycled key is written once.** Five presses of
// `Enter` are one write of the value the reader stopped on: the queue coalesces
// by key, which is what keeps a fast cycle from churning the file (and its
// mtime) once per keystroke.
#[test]
fn a_cycled_key_is_written_once() {
    let (mut chat, writes) = setting_chat(
        vec![row(
            "ui.fullscreen_wheel_lines",
            "auto",
            "default",
            &["1", "2", "3"],
        )],
        Ok(()),
    );

    for _ in 0..3 {
        chat.handle_key("\r");
    }
    assert_eq!(
        picked(&chat, "ui.fullscreen_wheel_lines").map(|(value, _)| value),
        Some("3".to_string()),
        "every press moved the row on screen: auto -> 1 -> 2 -> 3"
    );
    chat.flush_pending_settings();
    assert_eq!(
        writes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len(),
        1,
        "one write for the whole burst"
    );
}

// Verifies: gh #397 §4.3 - the `default` stop is optimistic too, and it writes a
// **removal** rather than a magic value. The row says `default` on the frame the
// reader chose it, and the file loses the key once the flush runs.
#[test]
fn an_unset_shows_at_once_and_writes_a_removal() {
    let (mut chat, writes) = setting_chat(
        vec![row(
            "ui.fullscreen_wheel_lines",
            "2",
            "user file",
            &["1", "2"],
        )],
        Ok(()),
    );

    // `default` leads the cycle; from `2` one press forward wraps to it.
    chat.handle_key("\r");
    assert_eq!(
        picked(&chat, "ui.fullscreen_wheel_lines").map(|(value, _)| value),
        Some("default".to_string()),
        "the unset is on the row before the file hears about it"
    );
    chat.flush_pending_settings();
    assert_eq!(
        writes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_slice(),
        &[("ui.fullscreen_wheel_lines".to_string(), None)],
        "`None` is the unset contract, not a magic string"
    );
}

// Verifies: gh #397 §4.3 - **no pending write, no work.** The flush is called
// after every frame, so it must be free when nothing is queued (and must not
// re-read the rows, which would rebuild the picker on every idle frame).
#[test]
fn an_empty_queue_flushes_to_nothing() {
    let (mut chat, writes) =
        setting_chat(vec![row("ui.color", "auto", "default", &["auto"])], Ok(()));
    assert!(!chat.has_pending_settings());
    assert!(!chat.flush_pending_settings(), "nothing to do, no repaint");
    assert!(
        writes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty()
    );
}
