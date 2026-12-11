//! Gh #637: `/settings` has two number spaces, and every site that touches the
//! filtered list goes through the one conversion.
//!
//! A filtered list draws a *subset* of the rows: `VisibleIdx` is a position in
//! what is on screen, `RawIdx` is a position in `SettingsPicker::rows`, and
//! [`crate::chat_pickers::VisibleRows::raw`] is the only thing that turns one
//! into the other. Before the two were distinct types, a drawn position read as
//! a row position selected (and, on the project-override key, **wrote**) a
//! different setting one filter away.
//!
//! These rows drive the four sites the issue names - painting, the click, the
//! project-override key, and the cycle key - over a list where the two spaces
//! genuinely disagree, and one source-scanning row keeps a new site from
//! indexing rows with a drawn position again.

use super::*;
use crate::chat_pickers::SettingsPicker;
use crate::chat_pickers::{RawIdx, VisibleIdx};
use std::sync::Arc;

/// What a host's persist hook recorded: `(key, value)`, `None` = removal.
type Writes = Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;

/// Rows where the *second* visible row is not the second raw row: the keys are
/// chosen so a query of `"."` admits only some of them.
fn rows() -> Vec<crate::state::SettingRow> {
    let keys = [
        ("alpha.one", "Matching one"),
        ("hidden", "Not admitted"),
        ("beta.three", "Matching three"),
        ("gamma.four", "Matching four"),
    ];
    keys.iter()
        .map(|(key, label)| crate::state::SettingRow {
            section: String::new(),
            key: (*key).to_string(),
            label: (*label).to_string(),
            description: String::new(),
            value: "false".to_string(),
            source: "default".to_string(),
            masked: false,
            values: vec!["false".to_string(), "true".to_string()],
            project: Some(crate::state::ProjectOverride::Inherit),
        })
        .collect()
}

/// A chat with the picker open and every row matching `"."` except `hidden`
/// (no dot anywhere in it), so the query leaves
/// `[alpha.one, beta.three, gamma.four]`: visible 1 is `beta.three`, raw 1 is
/// `hidden`.
fn filtered_chat(query: &str) -> Chat {
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world
        .overlays
        .set(crate::chat_pickers::SettingsPicker {
            prior_selection: None,
            rows: rows(),
            selected: RawIdx(0),
            editing: None,
            query: String::new(),
            remembered: std::collections::BTreeMap::new(),
        });
    for ch in query.chars() {
        let mut buf = [0u8; 4];
        let bytes = ch.encode_utf8(&mut buf).as_bytes();
        let _ = chat.handle_picker_key(std::str::from_utf8(bytes).unwrap_or(""), None);
    }
    chat
}

/// The selected row's key.
fn selected_key(chat: &Chat) -> Option<String> {
    chat.world
        .overlays
        .get::<SettingsPicker>()
        .and_then(|picker| picker.selected_row().map(|row| row.key.clone()))
}

/// Click the drawn row at `at`, through the real hit box: the map the painter
/// built is read for the body row it placed that item on, then the cell is
/// resolved like a mouse event.
fn click_visible_row(chat: &mut Chat, at: VisibleIdx) {
    let (w, h) = (100u16, 30u16);
    let (rect, map) = chat.picker_layout(w, h).expect("the box maps");
    let body_row = map
        .iter()
        .position(|item| *item == Some(at.0))
        .unwrap_or_else(|| panic!("the drawn row {at:?} has no body row in {map:?}"));
    let row = rect.row + 1 + u16::try_from(body_row).expect("row fits");
    match chat.picker_hit(rect.col + 4, row, w, h) {
        Some(crate::chat_mouse::PickerHit::Item(item)) => chat.picker_press(item),
        other => panic!("the drawn row did not map to an item: {other:?}"),
    }
}

// Verifies: gh #637's headline - clicking a row of a filtered list selects the
// row that was **drawn** there. Before the fix the drawn position was stored as
// a row position, so with this fixture a click on visible row 1 selected
// `hidden.two` (raw 1) instead of `beta.three` (visible 1).
#[test]
fn clicking_a_filtered_row_selects_the_row_it_drew() {
    let mut chat = filtered_chat(".");
    let picker = chat.world.overlays.get::<SettingsPicker>().expect("open");
    assert_eq!(picker.visible().len(), 3, "the query hides one row");
    assert_eq!(
        picker.visible().raw(VisibleIdx(1)),
        Some(RawIdx(2)),
        "visible 1 is raw 2 in this fixture - the two spaces disagree"
    );

    click_visible_row(&mut chat, VisibleIdx(1));
    let picker = chat
        .world
        .overlays
        .get::<SettingsPicker>()
        .expect("still open");
    assert_eq!(
        selected_key(&chat).as_deref(),
        Some("beta.three"),
        "the click named the row it drew"
    );
    assert_eq!(picker.selected, RawIdx(2), "stored as the row it names");
    assert_ne!(
        picker.selected,
        RawIdx(1),
        "and NOT the row at the same numeric position in the full list"
    );

    // The painted cursor agrees with the selection: `>` is on the row the click
    // chose, not on raw 1 (`hidden.two`, which is not even drawn).
    let painted = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(
        painted.contains("> Matching three"),
        "the cursor rides the clicked row (beta.three's label):\n{painted}"
    );
    assert!(
        !painted.contains("> Not admitted"),
        "and not an undrawn row:\n{painted}"
    );
}

// Verifies: gh #637 - the four sites that read the filtered list all act on the
// row the cursor is **drawn** on. Table-shaped: each entry filters the list,
// moves the cursor to drawn row 1, drives one site, and reports the key it
// acted on; every one must be `beta.three` (drawn row 1), never `hidden.two`
// (row 1 of the full list).
#[test]
fn every_picker_with_a_filter_converts_its_click() {
    // (site, drive) -> the key the site acted on.
    type Drive = fn(&mut Chat) -> Option<String>;

    fn paint_site(chat: &mut Chat) -> Option<String> {
        // Painting reports the row its `>` sits on by acting on nothing: the
        // selection after the move is what it drew.
        // Rows paint their **label**, and the cursor is `> <label>`; the box
        // border may sit to its left. This maps the painted cursor back to the
        // key the site is acting on.
        let painted = strip(&chat.viewport(100, 30, 0)).join("\n");
        [
            ("Matching one", "alpha.one"),
            ("Matching three", "beta.three"),
            ("Matching four", "gamma.four"),
            ("Not admitted", "hidden"),
        ]
        .into_iter()
        .find(|(label, _)| painted.contains(&format!("> {label}")))
        .map(|(_, key)| key.to_string())
    }
    fn click_site(chat: &mut Chat) -> Option<String> {
        click_visible_row(chat, VisibleIdx(1));
        selected_key(chat)
    }
    fn override_site(chat: &mut Chat) -> Option<String> {
        let log: Writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = log.clone();
        chat.world.options.hooks.persist_project_setting =
            Some(Arc::new(move |key: &str, value: Option<String>| {
                recorded
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .push((key.to_string(), value));
                Ok(())
            }));
        chat.world.options.hooks.project_layer_trusted = Some(Arc::new(|| true));
        let _ = chat.handle_picker_key("", Some("tab"));
        log.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .first()
            .map(|(key, _)| key.clone())
    }
    fn cycle_site(chat: &mut Chat) -> Option<String> {
        let log: Writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = log.clone();
        chat.world.options.hooks.persist_setting = Some(Arc::new(move |key: &str, value| {
            recorded
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push((key.to_string(), value));
            Ok(())
        }));
        let _ = chat.handle_picker_key("", Some("enter"));
        // Gh #397 §4.3: the write is queued behind the frame, so the flush is
        // what hands it to the writer.
        chat.flush_pending_settings();
        log.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .first()
            .map(|(key, _)| key.clone())
    }

    let table: [(&str, Drive); 4] = [
        ("painting", paint_site),
        ("click", click_site),
        ("project override", override_site),
        ("cycle", cycle_site),
    ];
    for (site, drive) in table {
        let mut chat = filtered_chat(".");
        // Every entry starts from drawn row 1.
        click_visible_row(&mut chat, VisibleIdx(0));
        let _ = chat.handle_picker_key("", Some("down"));
        let acted = drive(&mut chat);
        assert_eq!(
            acted.as_deref(),
            Some("beta.three"),
            "the {site} site acted on the row the cursor is drawn on, not raw row 1"
        );
    }
}

// Verifies: gh #637 - a source scan for the class, not just the instances. No
// settings-picker site may index `rows` with a drawn position or compare a raw
// `usize` to the selection; the conversion lives in `VisibleRows` only.
#[test]
fn no_settings_site_indexes_rows_with_a_drawn_position() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for file in [
        "chat_pickers.rs",
        "chat_overlays.rs",
        "chat_mouse.rs",
        "chat_project_override.rs",
        "chat_setting_cycle.rs",
        "chat_modal_keys.rs",
    ] {
        // Comments may *describe* the old shape; only code is scanned.
        let text: String = std::fs::read_to_string(root.join(file))
            .expect("read")
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        // Only shapes that index the *row* set with a drawn position. Other
        // pickers legitimately compare an unfiltered row number to `selected`;
        // the settings list is the one with two number spaces.
        for forbidden in [
            "rows[picker.selected]",
            "rows[selected]",
            "rows.get_mut(picker.selected)",
            "picker.selected < visible.len()",
        ] {
            assert!(
                !text.contains(forbidden),
                "{file} still reads a drawn position as a row position: `{forbidden}`"
            );
        }
    }
    // And the fix is *present* where it has to be: painting compares positions
    // against the drawn cursor, and the override writes the selected row.
    let overlays = std::fs::read_to_string(root.join("chat_overlays.rs")).expect("read");
    assert!(
        overlays.contains("Some(position) == cursor"),
        "the settings painter compares drawn positions to the drawn cursor"
    );
    let override_site =
        std::fs::read_to_string(root.join("chat_project_override.rs")).expect("read");
    assert!(
        override_site.contains("picker.selected_row()"),
        "the project override resolves the selected row through the picker"
    );
}
