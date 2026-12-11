//! `/settings` type-to-search (gh #272 parity pass): pi's `ConfigSelector`
//! filters its row list as you type, and LCA's selector did not.
//!
//! The filter matches the key, the label, and the description, so a user can
//! type what they remember ("retry", "steering", or `ui.color`) rather than
//! scrolling a 40-row sectioned list. The cursor indexes the *visible* set,
//! which is the property that matters: a filter that hides the selected row
//! must never leave the cursor on it, because Enter would then change a
//! setting the user cannot see.
//!
//! Split from `chat_overlay_tests.rs` under the file ceiling.

use super::*;
use super::{chat, strip};
use crate::chat_pickers::SettingsPicker;

/// A picker over `(key, label, description)` triples.
fn picker(rows: &[(&str, &str, &str)]) -> crate::chat_pickers::SettingsPicker {
    crate::chat_pickers::SettingsPicker {
        prior_selection: None,
        rows: rows
            .iter()
            .map(|(key, label, description)| crate::state::SettingRow {
                section: "Test".to_string(),
                key: key.to_string(),
                label: label.to_string(),
                description: description.to_string(),
                value: "v".to_string(),
                source: "default".to_string(),
                masked: false,
                values: Vec::new(),
                project: None,
            })
            .collect(),
        selected: crate::chat_pickers::RawIdx(0),
        editing: None,
        query: String::new(),
        remembered: std::collections::BTreeMap::new(),
    }
}

fn chat_with(rows: &[(&str, &str, &str)]) -> Chat {
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world.overlays.set(picker(rows));
    chat
}

fn paint(chat: &mut Chat) -> String {
    strip(&chat.viewport(100, 30, 0)).join("\n")
}

fn type_text(chat: &mut Chat, text: &str) {
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let bytes = ch.encode_utf8(&mut buf).as_bytes();
        let _ = chat.handle_picker_key(std::str::from_utf8(bytes).unwrap_or(""), None);
    }
}

// Verifies: gh #272 parity pass - typing filters the list by key, and the
// non-matching rows disappear from the painted pane.
#[test]
fn typing_filters_the_settings_list_by_key() {
    let mut chat = chat_with(&[
        ("ui.color", "Color", "Terminal color policy"),
        ("ui.theme", "Theme", "The color palette"),
        ("provider.retry_limit", "Retry limit", "Retry attempts"),
    ]);
    let before = paint(&mut chat);
    assert!(before.contains("Color = v"), "{before}");
    assert!(before.contains("Retry limit = v"), "{before}");

    type_text(&mut chat, "retry");
    let after = paint(&mut chat);
    assert!(
        after.contains("Retry limit = v"),
        "the match stays:\n{after}"
    );
    assert!(
        !after.contains("Color = v"),
        "the non-match is filtered out:\n{after}"
    );
    assert!(
        after.contains("search: retry"),
        "the query is shown:\n{after}"
    );
}

// Verifies: gh #272 parity pass - the label matches too, not only the key, so
// someone who remembers "Retry limit" but not `provider.retry_limit` finds it.
#[test]
fn typing_matches_the_label_and_the_description() {
    for needle in ["retry limit", "attempts"] {
        let mut chat = chat_with(&[
            ("ui.color", "Color", "Terminal color policy"),
            ("provider.retry_limit", "Retry limit", "Retry attempts"),
        ]);
        type_text(&mut chat, needle);
        let text = paint(&mut chat);
        assert!(
            text.contains("Retry limit = v"),
            "`{needle}` finds the row:\n{text}"
        );
        assert!(!text.contains("Color = v"), "`{needle}` filters:\n{text}");
    }
}

// Verifies: gh #272 parity pass - the case-insensitive property, so `RETRY`
// and `retry` find the same rows (pi's filter is case-insensitive).
#[test]
fn the_filter_is_case_insensitive() {
    let mut chat = chat_with(&[("provider.retry_limit", "Retry limit", "Retry attempts")]);
    type_text(&mut chat, "RETRY");
    assert!(paint(&mut chat).contains("Retry limit = v"));
}

// Verifies: gh #272 parity pass - THE property that makes filtering safe:
// the cursor indexes the visible set, so a query that hides the selected row
// Verifies: gh #637 - **the selection is a row, so a filter does not move it.**
// This row used to assert the opposite (typing clamped the cursor into the
// filtered list, losing the user's choice); the brief that landed gh #637
// restates the promise: keep the row, hide the cursor, re-reveal on clear.
#[test]
fn a_filtered_picker_keeps_its_selection_when_the_query_clears() {
    let mut chat = chat_with(&[
        ("ui.color", "Color", "Terminal color policy"),
        ("ui.theme", "Theme", "The color palette"),
        ("provider.retry_limit", "Retry limit", "Retry attempts"),
    ]);
    // Select the last row (retry), then filter to something that excludes it.
    let _ = chat.handle_picker_key("", Some("down"));
    let _ = chat.handle_picker_key("", Some("down"));
    let picker = chat.world.overlays.get::<SettingsPicker>().expect("open");
    assert_eq!(picker.selected, crate::chat_pickers::RawIdx(2));

    type_text(&mut chat, "theme");
    let picker = chat.world.overlays.get::<SettingsPicker>().expect("open");
    assert_eq!(
        picker.prior_selection,
        Some(crate::chat_pickers::RawIdx(2)),
        "the row the user picked is remembered, not lost"
    );
    assert_eq!(
        picker.selected_position(),
        Some(crate::chat_pickers::VisibleIdx(0)),
        "the cursor follows the search to its first match, so `enter` works"
    );
    assert_eq!(picker.visible().len(), 1, "only the theme row matches");

    // Cleared with Escape (pi's rule: the query goes before the list does).
    let _ = chat.handle_picker_key("", Some("escape"));
    let picker = chat.world.overlays.get::<SettingsPicker>().expect("open");
    assert_eq!(
        picker.selected_position(),
        Some(crate::chat_pickers::VisibleIdx(2)),
        "clearing the query re-reveals the row the user chose, with its cursor"
    );
}

// Verifies: gh #272 parity pass - Esc clears the query before it closes the
// list (pi's shape): one Esc undoes the search, a second closes.
#[test]
fn escape_clears_the_query_before_closing() {
    let mut chat = chat_with(&[
        ("ui.color", "Color", "Terminal color policy"),
        ("ui.theme", "Theme", "The color palette"),
    ]);
    type_text(&mut chat, "theme");
    assert!(
        chat.world
            .overlays
            .get::<SettingsPicker>()
            .is_some_and(|picker| !picker.query.is_empty())
    );

    let _ = chat.handle_picker_key("", Some("escape"));
    let picker = chat
        .world
        .overlays
        .get::<SettingsPicker>()
        .expect("still open");
    assert!(picker.query.is_empty(), "the query is cleared");
    assert!(paint(&mut chat).contains("Color = v"), "every row is back");

    let _ = chat.handle_picker_key("", Some("escape"));
    assert!(
        !chat.world.overlays.has::<SettingsPicker>(),
        "the second Esc closes"
    );
}

// Verifies: gh #272 parity pass - backspace widens the filter, and an emptied
// query returns the whole list.
#[test]
fn backspace_widens_the_filter_and_an_empty_query_shows_everything() {
    let mut chat = chat_with(&[
        ("ui.color", "Color", "Terminal color policy"),
        ("ui.theme", "Theme", "The color palette"),
    ]);
    type_text(&mut chat, "theme");
    assert!(!paint(&mut chat).contains("Color = v"));

    for _ in 0..5 {
        let _ = chat.handle_picker_key("", Some("backspace"));
    }
    let picker = chat.world.overlays.get::<SettingsPicker>().expect("open");
    assert!(picker.query.is_empty(), "backspaced to empty");
    let text = paint(&mut chat);
    assert!(text.contains("Color = v"), "{text}");
    assert!(text.contains("Theme = v"), "{text}");
    assert!(
        !text.contains("search:"),
        "no search line while the query is empty:\n{text}"
    );
}

// Verifies: gh #272 parity pass + gh #637 - a query that matches nothing draws
// an empty list with **no cursor** (the selection is a row the query hides) and
// Enter on it does nothing rather than editing a row nobody can see.
#[test]
fn a_query_matching_nothing_is_safe() {
    let mut chat = chat_with(&[("ui.color", "Color", "Terminal color policy")]);
    type_text(&mut chat, "zzzznomatch");
    let picker = chat.world.overlays.get::<SettingsPicker>().expect("open");
    assert!(picker.visible().is_empty(), "nothing matches");
    assert_eq!(
        picker.selected,
        crate::chat_pickers::RawIdx(0),
        "the selection is kept, not cleared"
    );
    assert!(
        picker.selected_position().is_none(),
        "nothing is drawn, so the cursor has nowhere to sit"
    );

    // Enter must be a no-op, not a panic and not an edit of a hidden row.
    let _ = chat.handle_picker_key("", Some("enter"));
    let picker = chat
        .world
        .overlays
        .get::<SettingsPicker>()
        .expect("still open");
    assert!(
        picker.editing.is_none(),
        "Enter on an empty list must not start an edit"
    );
}

// Verifies: gh #272 parity pass - navigation is bounded by the filtered count,
// so Down cannot walk past the last visible row.
#[test]
fn navigation_is_bounded_by_the_filtered_count() {
    let mut chat = chat_with(&[
        ("ui.color", "Color", "Terminal color policy"),
        ("ui.theme", "Theme", "The color palette"),
        ("ui.output_pad", "Output padding", "Transcript margin"),
    ]);
    type_text(&mut chat, "ui.");
    for _ in 0..10 {
        let _ = chat.handle_picker_key("", Some("down"));
    }
    let picker = chat.world.overlays.get::<SettingsPicker>().expect("open");
    assert_eq!(
        picker.selected_position(),
        Some(crate::chat_pickers::VisibleIdx(
            picker.visible().len().saturating_sub(1)
        )),
        "the cursor stops at the last visible row"
    );
}

// Verifies: gh #272 parity pass - the hint tells the user the list filters,
// which is how the affordance is discovered at all.
#[test]
fn the_hint_names_the_search_affordance() {
    let mut chat = chat_with(&[("ui.color", "Color", "Terminal color policy")]);
    let text = paint(&mut chat);
    assert!(
        super::tests_support::flattened(&text).contains("type to search"),
        "the legend names the affordance (it may wrap):\n{text}"
    );
}

// Verifies: gh #272 parity pass - an empty result says so. Pi prints
// "No matching settings"; a silently blank list reads as a rendering bug.
#[test]
fn an_empty_result_says_no_matching_settings() {
    let mut chat = chat_with(&[("ui.color", "Color", "Terminal color policy")]);
    type_text(&mut chat, "zzzznomatch");
    let text = paint(&mut chat);
    assert!(
        text.contains("No matching settings"),
        "the empty state is named:\n{text}"
    );
}

// Verifies: gh #386 gap 3 - the `Space` precedence. The rule is **one predicate**
// (`SettingsPicker::space_activates`), not three special cases: `Space` activates
// only when there is nothing to type into. Three cases are pinned below, plus the
// two arm-shape rows that keep `Space` and `Enter` from drifting apart.

/// The row list a `SettingsPicker` hook would hand back, so a cycle's re-read shows
/// the value it just wrote instead of an empty list.
fn rows_after_cycle(value: &str, source: &str) -> Vec<crate::state::SettingRow> {
    use crate::state::SettingRow;
    vec![
        SettingRow {
            section: "Display".to_string(),
            key: "ui.color".to_string(),
            label: "Color".to_string(),
            description: "SGR color output: auto or never".to_string(),
            value: value.to_string(),
            source: source.to_string(),
            masked: false,
            values: vec!["auto".to_string(), "never".to_string()],
            project: None,
        },
        SettingRow {
            section: "Display".to_string(),
            key: "ui.fullscreen".to_string(),
            label: "Display mode".to_string(),
            description: "Terminal scrollback or app-owned fullscreen".to_string(),
            value: "fullscreen".to_string(),
            source: "ui.json".to_string(),
            masked: false,
            values: vec!["scrollback".to_string(), "fullscreen".to_string()],
            project: None,
        },
    ]
}

/// A chat whose `/settings` list persists through a hook, so a cycle's re-read
/// reports the value the write produced - the loop the real host closes.
fn cycling_row_chat() -> Chat {
    use std::sync::{Arc, Mutex};
    let written: Arc<Mutex<String>> = Arc::new(Mutex::new("auto".to_string()));
    let sink = written.clone();
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world.options.hooks.persist_setting = Some(Arc::new(
        move |key: &str, value: Option<String>| -> Result<(), String> {
            if key == "ui.color"
                && let Some(value) = value
            {
                *sink.lock().unwrap_or_else(|p| p.into_inner()) = value;
            }
            Ok(())
        },
    ));
    let read = written.clone();
    chat.world.options.hooks.settings_rows = Some(Arc::new(move || {
        let value = read.lock().unwrap_or_else(|p| p.into_inner()).clone();
        rows_after_cycle(&value, "project file")
    }));
    chat.world
        .overlays
        .set(crate::chat_pickers::SettingsPicker {
            prior_selection: None,
            rows: rows_after_cycle("auto", "default"),
            selected: crate::chat_pickers::RawIdx(0),
            editing: None,
            query: String::new(),
            remembered: std::collections::BTreeMap::new(),
        });
    chat
}

// Verifies: gh #386 gap 3 case one - with an empty filter there is nothing to type
// into, so `Space` activates and the row's value becomes the next stop. Asserted on
// the *painted row*: the reader's evidence is the list, not a field.
#[test]
fn space_with_an_empty_filter_cycles_the_highlighted_row() {
    let mut chat = cycling_row_chat();
    let before = paint(&mut chat);
    assert!(
        before.contains("Color = auto"),
        "the row starts on auto:\n{before}"
    );

    let _ = chat.handle_picker_key(" ", Some("space"));

    let after = paint(&mut chat);
    assert!(
        after.contains("Color = never"),
        "Space activated the row:\n{after}"
    );
    assert!(
        after.contains("Display mode = fullscreen"),
        "and only the highlighted one moved:\n{after}"
    );
    assert_eq!(
        chat.world
            .overlays
            .get::<SettingsPicker>()
            .map(|p| p.query.as_str()),
        Some(""),
        "nothing was typed into the filter"
    );
}

// Verifies: gh #386 gap 3 case two - once a query exists a space belongs to it, so
// `Space` types. The row that proves the *routing* is the space appearing in the
// search line: "the value did not change" alone would also pass if the key were
// swallowed entirely.
#[test]
fn space_with_a_filter_types_a_space_into_the_search() {
    let mut chat = cycling_row_chat();
    type_text(&mut chat, "display");
    let before = paint(&mut chat);
    assert!(
        before.contains("search: display"),
        "the filter was typed:\n{before}"
    );

    let _ = chat.handle_picker_key(" ", Some("space"));

    let after = paint(&mut chat);
    assert!(
        after.contains("search: display "),
        "the space landed in the filter:\n{after}"
    );
    assert_eq!(
        chat.world
            .overlays
            .get::<SettingsPicker>()
            .map(|p| p.query.as_str()),
        Some("display "),
        "the query holds the space"
    );
    assert!(
        after.contains("Display mode = fullscreen"),
        "and the row's value is untouched:\n{after}"
    );
}

// Verifies: gh #386 gap 3 case three - with the search disabled there is never
// anything to type into, so `Space` always activates. The disabled half is
// unreachable through the picker (LCA's list always searches, as pi's own
// `/settings` does), so it is driven through the predicate that carries the rule -
// the same reason `right_click_paste_allowed` takes `is_windows` (gh #374 gap 4): a
// guard whose branch no test can reach rots.
#[test]
fn with_search_disabled_space_always_activates() {
    use crate::chat_pickers::SettingsPicker;
    assert!(
        SettingsPicker::space_activates("", false),
        "no search, empty filter: activates"
    );
    assert!(
        SettingsPicker::space_activates("display ", false),
        "no search, text in the filter: still activates - there is no search to type into"
    );
    assert!(
        SettingsPicker::space_activates("", true),
        "search enabled, empty filter: activates"
    );
    assert!(
        !SettingsPicker::space_activates("display", true),
        "search enabled, filter non-empty: types"
    );
    // `black_box` so the const read is not a constant-folded assertion: this row
    // exists to fail if the list ever ships non-searching, which a literal would
    // silently pass.
    assert!(
        std::hint::black_box(SettingsPicker::SEARCH_ENABLED),
        "this build's list is pi's searching list"
    );
}

// Verifies: gh #386 gap 3 - `Space` is a **second key for the activate arm**, not a
// third behaviour: on a row with no cycle values it opens the inline editor and
// starts the buffer at the stored value, exactly as `Enter` does. Two keys, one
// behaviour, so they cannot drift.
#[test]
fn space_opens_the_same_inline_editor_enter_does() {
    let with_space = {
        let mut chat = chat_with(&[("ui.autocomplete_max_visible", "Completion rows", "Rows")]);
        let _ = chat.handle_picker_key(" ", Some("space"));
        chat.world
            .overlays
            .get::<SettingsPicker>()
            .and_then(|p| p.editing.clone())
    };
    let with_enter = {
        let mut chat = chat_with(&[("ui.autocomplete_max_visible", "Completion rows", "Rows")]);
        let _ = chat.handle_picker_key("", Some("enter"));
        chat.world
            .overlays
            .get::<SettingsPicker>()
            .and_then(|p| p.editing.clone())
    };
    assert_eq!(with_space, Some("v".to_string()), "Space opens the buffer");
    assert_eq!(
        with_space, with_enter,
        "and opens exactly the buffer Enter opens"
    );
}

// Verifies: gh #386 gap 3 and pi's `activateItem` - a sub-picker row reached with
// `Space` opens its picker and the settings list **steps aside** rather than
// closing, so the list is back when the picker closes (pi's submenu shape).
#[test]
fn space_on_a_sub_picker_row_opens_that_picker_and_keeps_the_list() {
    let mut chat = chat_with(&[("ui.theme", "Theme", "The color palette")]);
    let _ = chat.handle_picker_key(" ", Some("space"));
    assert!(
        chat.world.overlays.has::<ThemePicker>(),
        "the row's picker opened through the activate arm"
    );
    assert!(
        chat.world.overlays.has::<SettingsPicker>(),
        "and the settings list stepped aside instead of closing"
    );
}
