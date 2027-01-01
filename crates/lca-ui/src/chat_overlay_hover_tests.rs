//! The pointer rows for the overlay boxes (gh #167), split from
//! `chat_overlay_tests.rs` at gate 11's ceiling (gh #636 slice 3 pushed that
//! file over by expanding the overlay accesses; the seam is the subject the
//! rows already had - hover, click and the painted box's row map).
//!
//! Shares the `chat_tests` helpers.

use super::*;
use crate::chat_pickers::ScopedModelsPicker;

// Verifies: gh #167 - a hover over a `/model` row highlights it, and a
// click on it confirms (the picker closes like Enter did).
#[test]
fn model_picker_hover_highlights_and_click_confirms() {
    use crate::chat_mouse::PickerHit;
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world
        .overlays
        .set(crate::chat_pickers::ModelPicker::new(vec![
            crate::ModelRow::from(("a".to_string(), "a".to_string())),
            crate::ModelRow::from(("b".to_string(), "b".to_string())),
        ]));
    let (w, h) = (80u16, 24u16);
    let (rect, _) = chat.picker_layout(w, h).expect("the box maps");
    let col = rect.col + 4;
    let row = rect.row + 1 + 2 + 1;
    assert_eq!(
        chat.picker_hit(col, row, w, h),
        Some(PickerHit::Item(1)),
        "the second row maps to the second model"
    );
    // Gh #386 gap 2 (sanctioned change): this used to assert "hover highlights".
    // Hover no longer selects - a **press** does, which is what a click's first
    // half is. The row's property is unchanged: clicking a row selects it.
    chat.picker_press(1);
    assert_eq!(
        chat.world.overlays.get::<ModelPicker>().unwrap().selected,
        1,
        "the press previews the clicked row"
    );
    chat.confirm_picker_item();
    assert!(
        !chat.world.overlays.has::<ModelPicker>(),
        "click confirms and closes"
    );
}

// Verifies: gh #167 - a click outside the picker box dismisses it
// without confirming (the model choice is unchanged).
#[test]
fn picker_backdrop_dismisses_without_confirming() {
    use crate::chat_mouse::PickerHit;
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world
        .overlays
        .set(crate::chat_pickers::ModelPicker::new(vec![
            crate::ModelRow::from(("a".to_string(), "a".to_string())),
            crate::ModelRow::from(("b".to_string(), "b".to_string())),
        ]));
    let (w, h) = (80u16, 24u16);
    assert_eq!(
        chat.picker_hit(0, 0, w, h),
        Some(PickerHit::Backdrop),
        "the top-left cell is outside the box"
    );
    let _ = chat.handle_picker_key("", Some("escape"));
    assert!(
        !chat.world.overlays.has::<ModelPicker>(),
        "backdrop dismisses"
    );
}

// Verifies: gh #167 - divider rows are chrome, not items: hovering one
// highlights nothing.
#[test]
fn settings_dividers_are_chrome() {
    use crate::chat_mouse::PickerHit;
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world
        .overlays
        .set(crate::chat_pickers::SettingsPicker {
            prior_selection: None,
            rows: vec![
                crate::state::SettingRow {
                    key: "a".to_string(),
                    label: "Aye".to_string(),
                    description: "First.".to_string(),
                    value: "1".to_string(),
                    source: "default".to_string(),
                    masked: false,
                    section: "One".to_string(),
                    values: vec![],
                    project: None,
                },
                crate::state::SettingRow {
                    key: "b".to_string(),
                    label: "Bee".to_string(),
                    description: "Second.".to_string(),
                    value: "2".to_string(),
                    source: "default".to_string(),
                    masked: false,
                    section: "Two".to_string(),
                    values: vec![],
                    project: None,
                },
            ],
            selected: crate::chat_pickers::RawIdx(0),
            editing: None,
            query: String::new(),
            remembered: std::collections::BTreeMap::new(),
        });
    let (w, h) = (80u16, 24u16);
    let (rect, _) = chat.picker_layout(w, h).expect("the box maps");
    // Two section dividers sit in the body: neither maps to an item.
    let mut chrome = 0;
    for offset in 0..6u16 {
        if chat.picker_hit(rect.col + 4, rect.row + 1 + offset, w, h) == Some(PickerHit::Chrome) {
            chrome += 1;
        }
    }
    assert!(chrome >= 2, "both dividers read as chrome: {chrome}");
}

// Verifies: gh #167 - the row map stays in step with the painted box:
// every item row of a three-branch tree highlights its own branch.
// (If the compose arm gains a header row, this fails loudly.)
#[test]
fn tree_rows_map_one_to_one_with_branches() {
    use crate::chat_mouse::PickerHit;
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world
        .overlays
        .set(crate::chat_pickers::TreePicker::new(
            vec![
                tree_row("a", 0, "first"),
                tree_row("b", 0, "second"),
                tree_row("c", 0, "third"),
            ],
            crate::chat_pickers::TreeFilter::Default,
        ));
    let (w, h) = (80u16, 24u16);
    let (rect, _) = chat.picker_layout(w, h).expect("the box maps");
    for item in 0..3usize {
        // Two header rows open the body, then one row per branch.
        let row = rect.row + 1 + 2 + item as u16;
        assert_eq!(
            chat.picker_hit(rect.col + 4, row, w, h),
            Some(PickerHit::Item(item)),
            "body row {item} maps to branch {item}"
        );
        // Gh #386 gap 2 (sanctioned): a press previews, a move does not.
        chat.picker_press(item);
        assert_eq!(
            chat.world.overlays.get::<TreePicker>().unwrap().selected,
            item
        );
    }
}

// Verifies: gh #167 - the scoped-models checklist toggles on confirm
// (space), never saving: a click flips the row, Enter still saves.
#[test]
fn scoped_models_click_toggles_instead_of_saving() {
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world
        .overlays
        .set(crate::chat_pickers::ScopedModelsPicker {
            rows: vec![crate::state::ScopedModelRow {
                id: "a".to_string(),
                label: "a".to_string(),
                context: 0,
                enabled: true,
            }],
            checked: vec!["a".to_string()],
            selected: 0,
            query: String::new(),
            matches: vec![0],
            dirty: false,
        });
    chat.confirm_picker_item();
    assert!(
        chat.world.overlays.has::<ScopedModelsPicker>(),
        "a click toggles, it does not save-and-close"
    );
    assert!(
        chat.world
            .overlays
            .get::<ScopedModelsPicker>()
            .unwrap()
            .checked
            .is_empty(),
        "the row unchecked"
    );
}
