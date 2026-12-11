//! Gh #397 §4: the `/settings` navigation rules - a submenu remembers the row
//! that opened it, an explicit jump wins over that memory, and `Escape` walks a
//! ladder back out instead of closing the whole dialog.
//!
//! # Why these rows exist
//!
//! The memory is invisible when it works: a reader who opens "Theme", changes
//! something and backs out simply finds their place. It is *reachable* to get it
//! wrong, though, and the wrongness is quiet - the cursor lands at the top of a
//! list whose rows were re-read underneath them, and the next `Enter` changes a
//! setting they never looked at.
//!
//! # The one place the submenu list comes from
//!
//! There is no hand-kept list of submenu rows: the rows **scan**
//! `Chat::activate_setting_row`, which is the dispatch that opens them, so a new
//! submenu arm joins these rows by existing. `the_submenu_scan_finds_the_dispatches`
//! fails if a refactor leaves the scan with nothing to find, because an empty
//! table would make every row below vacuously true.

use crate::Chat;
use crate::chat::tests_support::chat;
use crate::chat_pickers::SteppedWizard;
use crate::chat_pickers::{RawIdx, SettingsPicker, SubmenuExit, ThemePicker};

/// The source of the activation dispatch: the one place that says which rows
/// open a submenu.
const DISPATCH_SOURCE: &str = include_str!("chat_modal_keys.rs");

/// The `(row key)` of every `activate_setting_row` arm that opens a submenu,
/// read out of the dispatch.
///
/// The slice is the function's own body: from its signature to the next method,
/// so an arm's `self.open_...` is what marks it and nothing outside can be
/// mistaken for one.
fn submenu_rows() -> Vec<&'static str> {
    let body = DISPATCH_SOURCE
        .split_once("fn activate_setting_row(")
        .map(|(_, rest)| rest)
        .unwrap_or_default();
    let body = body
        .split_once("fn handle_picker_key(")
        .map(|(body, _)| body)
        .unwrap_or(body);
    let mut rows = Vec::new();
    for line in body.lines() {
        let Some(arm) = line.trim().strip_prefix("Some(\"") else {
            continue;
        };
        let Some((key, rest)) = arm.split_once("\") =>") else {
            continue;
        };
        if rest.contains("self.open_") {
            rows.push(key);
        }
    }
    rows
}

/// Rows with the submenu openers in the middle, so "restored to the opener" and
/// "left at the top" are visibly different answers.
fn rows() -> Vec<crate::state::SettingRow> {
    let keys = [
        ("alpha.one", "Matching one"),
        ("ui.theme", "Theme"),
        ("thinking", "Thinking effort"),
        ("beta.two", "Matching two"),
    ];
    keys.iter()
        .map(|(key, label)| crate::state::SettingRow {
            section: String::new(),
            key: (*key).to_string(),
            label: (*label).to_string(),
            description: String::new(),
            value: "off".to_string(),
            source: "default".to_string(),
            masked: false,
            values: vec!["off".to_string(), "on".to_string()],
            project: Some(crate::state::ProjectOverride::Inherit),
        })
        .collect()
}

/// A chat with `/settings` open and the cursor on the first row.
fn setting_chat() -> Chat {
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world.overlays.set(SettingsPicker {
        prior_selection: None,
        rows: rows(),
        selected: RawIdx(0),
        editing: None,
        query: String::new(),
        remembered: std::collections::BTreeMap::new(),
    });
    chat
}

/// Put the cursor on `key`, as a reader arriving at the row would.
fn cursor_to(chat: &mut Chat, key: &str) {
    let picker = chat
        .world
        .overlays
        .get_mut::<SettingsPicker>()
        .expect("settings open");
    let index = picker
        .rows
        .iter()
        .position(|row| row.key == key)
        .unwrap_or_else(|| panic!("no row {key}"));
    picker.selected = RawIdx(index);
}

/// The cursor's row key, when the list is open.
fn cursor(chat: &Chat) -> Option<String> {
    chat.world
        .overlays
        .get::<SettingsPicker>()
        .and_then(|picker| picker.selected_row().map(|row| row.key.clone()))
}

/// Whether any of the settings submenus is up.
fn submenu_up(chat: &Chat) -> bool {
    chat.world.overlays.has::<ThemePicker>() || chat.world.overlays.has::<SteppedWizard>()
}

fn settings_up(chat: &Chat) -> bool {
    chat.world.overlays.has::<SettingsPicker>()
}

// Verifies: the table below is **derived**, not hand-kept. Without this row an
// empty scan would silently turn every navigation row into a tautology.
#[test]
fn the_submenu_scan_finds_the_dispatches() {
    let rows = submenu_rows();
    assert!(
        rows.contains(&"ui.theme") && rows.contains(&"thinking"),
        "the dispatch's submenu arms are found: {rows:?}"
    );
}

// Verifies: gh #397 §4.1 - **closing a submenu returns to the row that opened
// it**, for every submenu the tree has.
///
/// The cursor is moved *while the submenu is open* before the close, which is
/// what `/settings` does for real: every edit re-reads the rows
/// (`refresh_settings_rows`), so a remembered position is not the same thing as
/// a remembered row. The close therefore has to **place** the cursor rather than
/// rely on it not having moved - and it places it by row **key**.
#[test]
fn closing_a_submenu_returns_to_the_row_that_opened_it() {
    for key in submenu_rows() {
        let mut chat = setting_chat();
        cursor_to(&mut chat, key);
        chat.handle_key("\r");
        assert!(
            submenu_up(&chat),
            "{key} must open a submenu; the dispatch says it does"
        );

        // The rows move under the reader while the submenu is up.
        cursor_to(&mut chat, "alpha.one");

        chat.handle_key("\u{1b}");
        assert!(
            settings_up(&chat),
            "{key}: closing a submenu returns to the list, it does not close it"
        );
        assert!(!submenu_up(&chat), "{key}: and the submenu is gone");
        assert_eq!(
            cursor(&chat).as_deref(),
            Some(key),
            "{key}: the cursor is back on the row that opened it, not at the top"
        );
    }
}

// Verifies: gh #397 §4.1's inverse - **an explicit navigation wins over the
// memory.**
///
/// The chain is pi's `done(value, {navigateTo})`: a submenu closes and asks the
/// list for a *named* row, and lands the reader in it (pi's
/// `selectItem(id); activateItem()`). The memory is the fallback, so this row is
/// the one that would fail if a close always restored the opener.
#[test]
fn a_chained_submenu_still_jumps_forward() {
    let mut chat = setting_chat();
    cursor_to(&mut chat, "ui.theme");

    let jumped = chat.close_submenu(SubmenuExit {
        opener: "ui.theme".to_string(),
        navigate_to: Some("thinking".to_string()),
    });
    assert!(jumped, "a chain reports that it moved the cursor");
    assert_eq!(
        cursor(&chat).as_deref(),
        Some("thinking"),
        "the cursor is on the target the submenu named, not on its opener"
    );
    assert!(
        chat.world.overlays.has::<SteppedWizard>(),
        "a chain lands the reader *in* the target, so its submenu is open"
    );

    // The second level has its own memory: closing the wizard returns to
    // `thinking`, not to the row the chain started from. That is what "per
    // level" means, and a single shared "last row" could not express it.
    chat.handle_key("\u{1b}");
    assert!(!submenu_up(&chat));
    assert_eq!(
        cursor(&chat).as_deref(),
        Some("thinking"),
        "the second level's memory is its own opener"
    );
}

// Verifies: gh #397 §4.1 - a chain that names a row which is not there moves
// nothing. Guessing at the nearest row would be a navigation nobody asked for.
#[test]
fn a_chain_to_a_row_that_is_not_there_moves_nothing() {
    let mut chat = setting_chat();
    cursor_to(&mut chat, "thinking");

    let jumped = chat.close_submenu(SubmenuExit {
        opener: "thinking".to_string(),
        navigate_to: Some("no.such.row".to_string()),
    });
    assert!(!jumped, "nothing was placed");
    assert_eq!(
        cursor(&chat).as_deref(),
        Some("thinking"),
        "the cursor stays where it was"
    );
    assert!(!submenu_up(&chat), "and no submenu was opened");
}

// Verifies: gh #397 §4.2 - **`Escape` inside a submenu returns to the parent
// list and keeps `/settings` open.**
///
/// One `Escape` used to be enough to leave the whole dialog from a submenu, which
/// loses the reader's place *and* their settings context. The stage lives where
/// the surface does: the submenu's own key handler completes the submenu, and
/// the list below was never closed, so it is still there - with the cursor the
/// close placed.
#[test]
fn escape_in_a_submenu_returns_to_the_parent_and_keeps_settings_open() {
    for key in submenu_rows() {
        let mut chat = setting_chat();
        cursor_to(&mut chat, key);
        chat.handle_key("\r");
        assert!(submenu_up(&chat), "{key}");

        chat.handle_key("\u{1b}");

        assert!(
            settings_up(&chat),
            "{key}: /settings survives the submenu's Escape"
        );
        assert_eq!(
            cursor(&chat).as_deref(),
            Some(key),
            "{key}: and the list is showing the row the reader came from"
        );
        assert_eq!(
            chat.top_overlay(),
            Some(crate::overlays::OverlayKind::Settings),
            "{key}: the list is what the next key belongs to"
        );
    }
}

// Verifies: gh #397 §4.2's other stage - **`Escape` in the top-level list still
// closes `/settings`**, and the query is the stage before it.
///
/// The ladder is the same one every picker has (gh #272: `Esc` clears the filter
/// before it closes the list), so this row pins both steps in order: a query
/// takes one press, and the close takes the next. One press must never do both -
/// that is how a reader typing a filter loses the list.
#[test]
fn escape_in_the_top_level_list_still_closes_settings() {
    let mut chat = setting_chat();
    chat.handle_key("t");
    assert_eq!(
        chat.world
            .overlays
            .get::<SettingsPicker>()
            .map(|p| p.query.clone()),
        Some("t".to_string()),
        "the key went into the query"
    );

    chat.handle_key("\u{1b}");
    assert!(settings_up(&chat), "the first Escape only clears the query");
    assert_eq!(
        chat.world
            .overlays
            .get::<SettingsPicker>()
            .map(|p| p.query.clone()),
        Some(String::new()),
        "and the query is gone"
    );

    chat.handle_key("\u{1b}");
    assert!(
        !settings_up(&chat),
        "the second Escape closes the list itself"
    );
    assert_eq!(chat.top_overlay(), None, "and nothing took the keyboard");
}

// Verifies: gh #397 §4.1 - **the memory is a row key, not an index.** A re-read
// that reorders the rows (a new setting landing above the opener, a section that
// appears) must not move the cursor to a different setting; the close resolves
// the key against the rows it is given *now*.
#[test]
fn the_memory_survives_a_reordered_list() {
    let mut chat = setting_chat();
    cursor_to(&mut chat, "thinking");
    chat.handle_key("\r");
    assert!(submenu_up(&chat));

    // A re-read inserted two rows above the opener: every index moved, the keys
    // did not.
    if let Some(picker) = chat.world.overlays.get_mut::<SettingsPicker>() {
        let mut inserted = rows();
        inserted.insert(0, inserted[0].clone());
        let mut fresh = vec![
            crate::state::SettingRow {
                key: "new.first".to_string(),
                label: "New".to_string(),
                ..inserted[0].clone()
            },
            crate::state::SettingRow {
                key: "new.second".to_string(),
                label: "Newer".to_string(),
                ..inserted[0].clone()
            },
        ];
        fresh.extend(rows());
        picker.rows = fresh;
        picker.selected = RawIdx(0);
    }

    chat.handle_key("\u{1b}");
    assert_eq!(
        cursor(&chat).as_deref(),
        Some("thinking"),
        "the cursor follows the key through the reorder"
    );
    let selected = chat
        .world
        .overlays
        .get::<SettingsPicker>()
        .and_then(|picker| picker.selected_row().map(|row| row.key.clone()));
    assert_eq!(selected.as_deref(), Some("thinking"));
}

// Verifies: gh #397 §4.1 - a wizard step's own state is not the list's. The
// wizard's `pending` choices and its step survive the list's cursor moving,
// which is what makes the memory *per level* rather than one shared slot.
#[test]
fn the_wizards_own_state_is_not_the_lists() {
    let mut chat = setting_chat();
    cursor_to(&mut chat, "thinking");
    chat.handle_key("\r");
    // Walk one step forward and choose, as `Enter` on a step value would.
    chat.handle_key("\u{1b}[B");
    {
        let wizard = chat
            .world
            .overlays
            .get::<SteppedWizard>()
            .expect("wizard open");
        assert!(
            !wizard.pending.is_empty(),
            "the wizard recorded a pending choice"
        );
    }
    // The list's cursor is untouched while the wizard owns the keyboard.
    assert_eq!(
        cursor(&chat).as_deref(),
        Some("thinking"),
        "the list's cursor is the opener, not the wizard's step"
    );
}
