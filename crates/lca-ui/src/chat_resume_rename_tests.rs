//! Gh #395 slice 4: `Ctrl+R` renames the highlighted session **in place**.
//!
//! Four claims, and each one is a way a text field over a destructive-adjacent
//! list can go wrong:
//!
//! 1. the row becomes an input, and `Enter` writes through the store's own seam
//!    **by id** - not "the live session", not a row index;
//! 2. `Escape` puts the row back **byte for byte** (nothing was mutated, so this
//!    is a property of where the draft lives rather than a saved copy);
//! 3. a batch that lands after the commit and carries the *old* title - the
//!    snapshot was produced before the write - does not overwrite the local edit;
//! 4. the delete keys are dead while the input is open, and the input's own keys
//!    are dead while a delete confirm is up: one key lock, one meaning.

use super::*;
use crate::chat::tests_support::options;
use crate::resume::{ResumePicker, SessionEntry};
use lca_tui::engine::core::CURSOR_MARKER;
use std::sync::Arc;

/// The `(id, name)` pairs a rename hook was asked for, in order.
type Renamed = Arc<std::sync::Mutex<Vec<(String, String)>>>;

/// One listing row.
fn entry(id: &str, title: &str) -> SessionEntry {
    SessionEntry {
        id: id.to_string(),
        title: title.to_string(),
        messages: 1,
        age: "now".to_string(),
        labels: Vec::new(),
        modified_ms: 0,
        parent: None,
        project: None,
    }
}

/// A chat with `/resume` open over two sessions and a rename hook that records
/// `(id, name)` and answers `outcome`.
fn rename_chat(
    outcome: impl Fn(&str, &str) -> Result<String, String> + Send + Sync + 'static,
) -> (Chat, Renamed) {
    let renamed: Renamed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = renamed.clone();
    let mut opts = options();
    // Styling on, so the painted caret has its reverse-video cell as well as the
    // marker (the plain theme paints the bare marker - FR-UI-5).
    opts.plain = false;
    opts.theme = "dark".to_string();
    // The listing is the host's, and a rename changes it: `resolve_tab_title` and
    // the post-commit refresh both read this, so the fixture moves it like the
    // store does.
    let listed: Arc<std::sync::Mutex<Vec<SessionEntry>>> = Arc::new(std::sync::Mutex::new(vec![
        entry("a", "Alpha"),
        entry("b", "Docs pass"),
    ]));
    let rows = listed.clone();
    opts.hooks.session_list = Some(Arc::new(move |_: crate::resume::ResumeScope| {
        rows.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }));
    opts.hooks.current_session_id = Some(Arc::new(|| "a".to_string()));
    let rows = listed.clone();
    opts.hooks.rename_session = Some(Arc::new(move |id: &str, name: &str| {
        log.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((id.to_string(), name.to_string()));
        let outcome = outcome(id, name);
        if outcome.is_ok()
            && let Some(row) = rows
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .iter_mut()
                .find(|row| row.id == id)
        {
            row.title = name.to_string();
        }
        outcome
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(
        chat.world.overlays.has::<ResumePicker>(),
        "the picker opens"
    );
    (chat, renamed)
}

/// The frame, as painted (markers and escapes included).
fn frame(chat: &mut Chat) -> Vec<String> {
    chat.viewport(100, 30, 0)
}

/// The rename row's text up to the caret: what the reader typed.
fn draft_row(chat: &mut Chat) -> Option<String> {
    let lines = frame(chat);
    let line = lines.iter().find(|line| line.contains(CURSOR_MARKER))?;
    let at = line.find(CURSOR_MARKER)?;
    Some(lca_tui::engine::text::strip_terminal_sequences(&line[..at]))
}

/// The row a title is painted on, stripped.
fn row_with(chat: &mut Chat, needle: &str) -> Option<String> {
    frame(chat)
        .into_iter()
        .map(|line| lca_tui::engine::text::strip_terminal_sequences(&line))
        .find(|line| line.contains(needle))
}

/// The hook's calls so far.
fn asked(renamed: &Renamed) -> Vec<(String, String)> {
    renamed
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

/// The open rename edit, if any.
fn editing(chat: &Chat) -> Option<crate::resume::RenameEdit> {
    chat.world
        .overlays
        .get::<ResumePicker>()
        .and_then(|picker| picker.rename.clone())
}

// Verifies: gh #395 slice 4 - **`Ctrl+R` turns the row into an input and `Enter`
// commits through the host's by-id rename.** The draft starts as the current
// title; the word kill edits it, the store call names the session, and the row
// shows the new name at once (the local edit is authoritative until the store is
// read back).
#[test]
fn ctrl_r_renames_in_place_and_enter_commits() {
    let (mut chat, renamed) = rename_chat(|_id, name| Ok(format!("renamed to '{name}'")));

    chat.handle_key("\x12"); // Ctrl+R
    assert_eq!(
        editing(&chat).map(|edit| (edit.id, edit.draft)),
        Some(("a".to_string(), "Alpha".to_string())),
        "the draft starts as the row's title"
    );
    assert!(
        draft_row(&mut chat).is_some_and(|row| row.ends_with("> rename: Alpha")),
        "the row is an input, with the caret at the draft's end: {:?}",
        draft_row(&mut chat)
    );

    chat.handle_key("\x1b[127;5u"); // Ctrl+Backspace: the word kill the field has
    for c in "Beta".chars() {
        chat.handle_key(&c.to_string());
    }
    assert!(
        draft_row(&mut chat).is_some_and(|row| row.ends_with("> rename: Beta")),
        "typing lands in the draft, not the search box: {:?}",
        draft_row(&mut chat)
    );

    chat.handle_key("\r"); // Enter
    assert_eq!(
        asked(&renamed),
        vec![("a".to_string(), "Beta".to_string())],
        "the store is asked for the session and the typed name"
    );
    assert!(editing(&chat).is_none(), "the input closes");
    assert!(
        row_with(&mut chat, "Beta").is_some(),
        "the row shows the new title immediately"
    );
    assert_eq!(
        chat.last_notice().as_deref(),
        Some("renamed to 'Beta'"),
        "the host's notice is what the reader sees"
    );
    assert_eq!(
        chat.tabs[chat.active_tab].title, "Beta",
        "the tab bar carries the new name too, not the one it was opened with"
    );
}

// Verifies: gh #395 slice 4 - **`Escape` restores the row byte-identically.** The
// draft never touches `entries`, so cancelling is not a restore-from-a-copy: the
// frame before `Ctrl+R` and the frame after `Escape` are the same bytes.
#[test]
fn escape_restores_the_row_byte_identically() {
    let (mut chat, renamed) = rename_chat(|_id, name| Ok(format!("renamed to '{name}'")));
    let before = frame(&mut chat);

    chat.handle_key("\x12");
    for c in "something else".chars() {
        chat.handle_key(&c.to_string());
    }
    assert_ne!(frame(&mut chat), before, "the input is on screen");

    chat.handle_key("\u{1b}"); // Escape
    assert_eq!(
        frame(&mut chat),
        before,
        "every row, the header and the hint are the frame they were"
    );
    assert!(asked(&renamed).is_empty(), "nothing was written");
}

// Verifies: gh #395 slice 4 - **a rename that races a batch wins.** A snapshot
// produced before the write landed carries the old title; it must not overwrite
// the title the reader just watched change. The override retires once the store
// agrees - from then on the store's word is the truth again.
#[test]
fn a_rename_that_races_a_batch_wins() {
    let mut picker = ResumePicker::new(vec![entry("a", "Alpha")]);
    assert!(picker.begin_rename());
    picker.rename_word_kill();
    picker.rename_type("Beta");
    picker.rename_committed("Beta");
    assert_eq!(
        picker.selected_entry().map(|entry| entry.title.as_str()),
        Some("Beta")
    );

    // A snapshot from before the write: the old title for the same id.
    picker.apply_batch(crate::resume::SessionBatch {
        total: 1,
        processed: 1,
        entries: vec![entry("a", "Alpha")],
        done: true,
        texts: Vec::new(),
        index: false,
    });
    assert_eq!(
        picker.selected_entry().map(|entry| entry.title.as_str()),
        Some("Beta"),
        "the local edit is authoritative over a stale snapshot"
    );

    // A snapshot that agrees: the override retires.
    picker.apply_batch(crate::resume::SessionBatch {
        total: 1,
        processed: 1,
        entries: vec![entry("a", "Beta")],
        done: true,
        texts: Vec::new(),
        index: false,
    });
    assert_eq!(
        picker.selected_entry().map(|entry| entry.title.as_str()),
        Some("Beta")
    );
    // ...and the store is believed again, which is what retiring means.
    picker.apply_batch(crate::resume::SessionBatch {
        total: 1,
        processed: 1,
        entries: vec![entry("a", "Alpha")],
        done: true,
        texts: Vec::new(),
        index: false,
    });
    assert_eq!(
        picker.selected_entry().map(|entry| entry.title.as_str()),
        Some("Alpha"),
        "once the store has carried the new title, it is the source of truth"
    );
}

// Verifies: gh #395 slice 4 - **the delete lock holds while renaming, and the
// rename lock holds while a delete confirm is up.** One key lock, one meaning:
// `Ctrl+D` and `Ctrl+Backspace` inside the input edit the name (the second is a
// word kill, like the search box's), and `Ctrl+R` under a confirm is swallowed.
#[test]
fn the_delete_lock_holds_while_renaming() {
    let renamed: Renamed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = renamed.clone();
    let mut opts = options();
    opts.plain = true;
    opts.hooks.session_list = Some(Arc::new(|_: crate::resume::ResumeScope| {
        vec![entry("a", "Alpha"), entry("b", "Docs pass")]
    }));
    opts.hooks.rename_session = Some(Arc::new(move |id: &str, name: &str| {
        log.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((id.to_string(), name.to_string()));
        Ok(format!("renamed to '{name}'"))
    }));
    let deleted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let deleted_log = deleted.clone();
    opts.hooks.delete_session = Some(Arc::new(move |id: &str| -> Result<String, String> {
        deleted_log
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(id.to_string());
        Ok(format!("trashed '{id}'"))
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");

    // `Ctrl+R` on the first row, then the delete keys.
    chat.handle_key("\x12");
    chat.handle_key("\x04"); // Ctrl+D
    chat.handle_key("\x1b[127;5u"); // Ctrl+Backspace
    let picker = chat.world.overlays.get::<ResumePicker>().expect("open");
    assert_eq!(
        picker.confirming, None,
        "no delete question is armed while the input is open"
    );
    assert_eq!(
        picker.rename.as_ref().map(|edit| edit.draft.as_str()),
        Some(""),
        "Ctrl+Backspace word-killed the draft instead"
    );
    assert!(
        deleted
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty(),
        "nothing was deleted"
    );
    chat.handle_key("\u{1b}");

    // The other direction: a pending confirm swallows `Ctrl+R`.
    chat.handle_key("\x04");
    assert_eq!(
        chat.world
            .overlays
            .get::<ResumePicker>()
            .and_then(|picker| picker.confirming.clone()),
        Some("a".to_string()),
        "the delete question is up"
    );
    chat.handle_key("\x12");
    assert_eq!(
        chat.world
            .overlays
            .get::<ResumePicker>()
            .and_then(|picker| picker.rename.clone()),
        None,
        "a row under a destructive question cannot be renamed: the confirm owns the key"
    );
}

// Verifies: gh #395 slice 4 - **an empty name is refused where it can be fixed.**
// The rule is one function (`resume::session_name`), shared with `/rename`, and
// the refusal keeps the input open with the sentence on screen - the reader's own
// text is the thing to change, so closing the field would throw it away.
#[test]
fn an_empty_rename_is_refused_and_says_the_rule() {
    let (mut chat, renamed) = rename_chat(|_id, name| Ok(format!("renamed to '{name}'")));
    chat.handle_key("\x12");
    chat.handle_key("\x1b[127;5u"); // the draft is now empty

    chat.handle_key("\r");
    assert!(asked(&renamed).is_empty(), "nothing was written");
    assert!(
        editing(&chat).is_some(),
        "the input stays open for the reader's own text"
    );
    let status = chat
        .world
        .overlays
        .get::<ResumePicker>()
        .and_then(|picker| picker.status.clone())
        .unwrap_or_default();
    assert!(
        status.contains("cannot be empty"),
        "the rule is on screen: {status:?}"
    );

    // A name is trimmed, so the same rule accepts the padded form.
    for c in "  Beta  ".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        asked(&renamed),
        vec![("a".to_string(), "Beta".to_string())],
        "the committed name is trimmed"
    );
}

// Verifies: gh #395 slice 4 - **a host refusal closes the input and says why.**
// Nothing the reader can type changes "that session is not in this folder", so
// the field closes and the row is what it was; a refusal that left the input open
// would be a form that cannot be submitted.
#[test]
fn a_host_refusal_closes_the_input_and_says_why() {
    let (mut chat, renamed) = rename_chat(|_id, _name| {
        Err(
            "cannot rename 'Beta': that session is not in this folder - nothing changed"
                .to_string(),
        )
    });
    chat.handle_key("\x12");
    chat.handle_key("\x1b[127;5u");
    for c in "Beta".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");

    assert_eq!(asked(&renamed).len(), 1, "the host was asked once");
    assert!(editing(&chat).is_none(), "the input closes");
    assert!(
        row_with(&mut chat, "Alpha").is_some(),
        "the row keeps its title"
    );
    let status = chat
        .world
        .overlays
        .get::<ResumePicker>()
        .and_then(|picker| picker.status.clone())
        .unwrap_or_default();
    assert!(
        status.contains("not in this folder"),
        "the reason is on screen: {status:?}"
    );
}

// Verifies: gh #395 slice 4 - **the input owns every key it needs and no others.**
// The arrows do not move the cursor off the session being edited and `Tab` does
// not swap the list under the draft; the search box's query is untouched by the
// typist.
#[test]
fn the_rename_input_takes_the_keys_it_needs_and_no_others() {
    let (mut chat, _renamed) = rename_chat(|_id, name| Ok(format!("renamed to '{name}'")));
    chat.handle_key("\x12");
    chat.handle_key("\x1b[127;5u"); // the draft starts empty
    for c in "Beta".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\x1b[B"); // Down
    chat.handle_key("\x1b[A"); // Up
    chat.handle_key("\t"); // Tab
    let picker = chat.world.overlays.get::<ResumePicker>().expect("open");
    assert_eq!(picker.selected, 0, "the cursor stayed on the row");
    assert_eq!(
        picker.query, "",
        "the typist's keys did not reach the search"
    );
    assert_eq!(
        picker.rename.as_ref().map(|edit| edit.draft.as_str()),
        Some("Beta"),
        "the draft is unchanged by the navigation keys"
    );
}
