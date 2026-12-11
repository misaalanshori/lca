//! `Chat`'s picker rolling window (gh #226): tall-list viewports,
//! paging keys, wheel steps, and scroll-offset clicks.
//!
//! Split from `chat_overlay_tests.rs` under the workspace's 1,200-line
//! file ceiling. The fixtures (`options`, `chat`, `strip`) stay in
//! `chat_tests.rs` and are imported from it.

use super::*;
use super::{chat, strip};
use crate::chat_pickers::SettingsPicker;

// Verifies: gh #226 - a 50-model picker on an 80x24 pane keeps a
// closed frame and visible selection while paging: End lands on the
// last row with an upward count, and the hint row never scrolls away.
#[test]
fn a_tall_model_picker_pages_with_frame_and_selection_visible() {
    use crate::chat_pickers::ModelPicker;
    let mut chat = chat();
    chat.screen_mode = true;
    let models: Vec<crate::ModelRow> = (0..50)
        .map(|index| {
            crate::ModelRow::from((format!("model-{index:02}"), format!("model-{index:02}")))
        })
        .collect();
    chat.world.overlays.set(ModelPicker::new(models));
    let (w, h) = (80u16, 24u16);
    let paint = |chat: &mut Chat| strip(&chat.viewport(w, h, 0)).join("\n");
    let text = paint(&mut chat);
    assert!(text.contains("╭─"), "top border draws");
    assert!(text.contains("╰─"), "bottom border draws");
    assert!(text.contains("▼"), "more below at the top");
    assert!(text.contains("model-00"), "starts at the top");

    for _ in 0..3 {
        let _ = chat.handle_picker_key("", Some("pagedown"));
    }
    assert_eq!(
        chat.world.overlays.get::<ModelPicker>().unwrap().selected,
        30
    );
    let text = paint(&mut chat);
    assert!(text.contains("model-30"), "the paged-to row shows");
    assert!(text.contains("▲"), "more above now");
    assert!(text.contains("▼"), "more below still");
    // Gh #396 sanctioned change: the hint now says `enter select` (pi's wording in
    // `model-selector.ts`: "to select · ... to set as default · ... to cancel") and
    // names the save key, because the model picker supports saving a default. The
    // property this row pins - the hint row stays visible while paging - is
    // unchanged.
    assert!(
        super::tests_support::flattened(&text).contains("enter select"),
        "the legend stays (it may wrap): {text}"
    );

    let _ = chat.handle_picker_key("", Some("end"));
    assert_eq!(
        chat.world.overlays.get::<ModelPicker>().unwrap().selected,
        49
    );
    let text = paint(&mut chat);
    assert!(text.contains("model-49"), "the last row shows");
    assert!(!text.contains("▼"), "nothing below at the end");
}

// Verifies: gh #226 - page/home/end keys step selection (ten rows a
// page), and the wheel rolls one row a tick.
#[test]
fn paging_keys_and_wheel_step_selection() {
    use crate::chat_pickers::ModelPicker;
    let mut chat = chat();
    let models: Vec<crate::ModelRow> = (0..50)
        .map(|index| crate::ModelRow::from((format!("m{index:02}"), format!("m{index:02}"))))
        .collect();
    chat.world.overlays.set(ModelPicker::new(models));
    let selected = |chat: &Chat| chat.world.overlays.get::<ModelPicker>().unwrap().selected;
    let _ = chat.handle_picker_key("", Some("pagedown"));
    assert_eq!(selected(&chat), 10);
    let _ = chat.handle_picker_key("", Some("pageup"));
    assert_eq!(selected(&chat), 0);
    let _ = chat.handle_picker_key("", Some("end"));
    assert_eq!(selected(&chat), 49);
    let _ = chat.handle_picker_key("", Some("home"));
    assert_eq!(selected(&chat), 0);
    chat.wheel_picker(1);
    assert_eq!(selected(&chat), 1);
    chat.wheel_picker(-1);
    assert_eq!(selected(&chat), 0);
    chat.wheel_picker(-1);
    assert_eq!(selected(&chat), 0, "clamped at the top");
}

// Verifies: gh #226 - a click lands on the scrolled row (`start +
// row`), not the unwindowed one: the hit test reads back the painted
// window.
#[test]
fn a_click_maps_through_the_scroll_offset() {
    use crate::chat_mouse::PickerHit;
    use crate::chat_pickers::ModelPicker;
    let mut chat = chat();
    chat.screen_mode = true;
    let models: Vec<crate::ModelRow> = (0..50)
        .map(|index| crate::ModelRow::from((format!("m{index:02}"), format!("m{index:02}"))))
        .collect();
    chat.world.overlays.set(ModelPicker::new(models));
    chat.world
        .overlays
        .get_mut::<ModelPicker>()
        .unwrap()
        .selected = 30;
    let (w, h) = (80u16, 24u16);
    let _ = chat.viewport(w, h, 0);
    let (start, end, _) = chat.picker_window.get();
    assert!(start > 0 && end < 52, "paint windowed: {start}..{end}");
    let (rect, _) = chat.picker_layout(w, h).expect("the box maps");
    let col = rect.col + 4;
    // The third visible item row below the title: body `start + 2`,
    // item `start` (the model body opens with two header rows).
    let row = rect.row + 1 + 2;
    assert_eq!(
        chat.picker_hit(col, row, w, h),
        Some(PickerHit::Item(start)),
        "the scrolled row maps, not row two"
    );
}

// Verifies: gh #226 - the settings selector's paging keys jump the
// full row range (end/home) and step ten rows (pagedown).
#[test]
fn settings_paging_keys_jump_and_step_selection() {
    let mut chat = chat();
    chat.world
        .overlays
        .set(crate::chat_pickers::SettingsPicker {
            prior_selection: None,
            rows: (0..30)
                .map(|i| crate::state::SettingRow {
                    key: format!("k{i:02}"),
                    label: format!("Kay {i:02}"),
                    description: String::new(),
                    value: "v".to_string(),
                    source: "default".to_string(),
                    masked: false,
                    section: String::new(),
                    values: Vec::new(),
                    project: None,
                })
                .collect(),
            selected: crate::chat_pickers::RawIdx(0),
            editing: None,
            query: String::new(),
            remembered: std::collections::BTreeMap::new(),
        });
    let _ = chat.handle_picker_key("", Some("end"));
    assert_eq!(
        chat.world
            .overlays
            .get::<SettingsPicker>()
            .unwrap()
            .selected,
        crate::chat_pickers::RawIdx(29)
    );
    let _ = chat.handle_picker_key("", Some("home"));
    assert_eq!(
        chat.world
            .overlays
            .get::<SettingsPicker>()
            .unwrap()
            .selected,
        crate::chat_pickers::RawIdx(0)
    );
    let _ = chat.handle_picker_key("", Some("pagedown"));
    assert_eq!(
        chat.world
            .overlays
            .get::<SettingsPicker>()
            .unwrap()
            .selected,
        crate::chat_pickers::RawIdx(10)
    );
}

// Verifies: gh #230 - hovering a visible item highlights without
// moving the rolling window: the stored window survives a hover
// that stays inside it.
#[test]
fn hover_inside_the_window_highlights_without_scrolling() {
    use crate::chat_pickers::ModelPicker;
    let models: Vec<crate::ModelRow> = (0..50)
        .map(|i| crate::ModelRow::from((format!("m{i:02}"), format!("model {i:02}"))))
        .collect();
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world.overlays.set(ModelPicker::new(models));
    // Keyboard to the bottom: the window sits at the end.
    let (w, h) = (80u16, 24u16);
    let _ = chat.viewport(w, h, 0);
    let _ = chat.handle_picker_key("", Some("end"));
    let _ = chat.viewport(w, h, 0);
    let (start, end, _) = chat.picker_window.get();
    assert!(start > 0, "the window rolled: ({start}, {end})");
    let selected_before = chat
        .world
        .overlays
        .get::<ModelPicker>()
        .expect("open")
        .selected;
    // Gh #386 gap 2 (sanctioned change): this row used to hover and assert "the
    // highlight follows". Hover no longer selects - so the row now pins the
    // *stronger* property it was reaching for: neither a hover nor a press may
    // re-scroll the window. A press previews the row without moving the window
    // (the window is `selected - max/2`, clamped, and `start` is already the
    // window's first row).
    chat.picker_hover(start);
    let after_hover = chat
        .world
        .overlays
        .get::<ModelPicker>()
        .expect("open")
        .selected;
    assert_eq!(
        after_hover, selected_before,
        "a move does not change the selection at all"
    );
    let _ = chat.viewport(w, h, 0);
    assert_eq!(
        chat.picker_window.get(),
        (start, end, chat.picker_window.get().2),
        "and the window holds, because nothing moved"
    );
    assert_ne!(selected_before, start, "the key walk moved first");
}

// Verifies: gh #235 - settings rows paint friendly labels, never raw
// keys, with the highlighted row's description in the pinned hint.
#[test]
fn settings_rows_paint_labels_and_a_description() {
    use crate::state::SettingRow;
    let row = |key: &str, label: &str, description: &str| SettingRow {
        section: "S".to_string(),
        key: key.to_string(),
        label: label.to_string(),
        description: description.to_string(),
        value: "0".to_string(),
        source: "default".to_string(),
        masked: false,
        values: vec![],
        project: None,
    };
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world
        .overlays
        .set(crate::chat_pickers::SettingsPicker {
            prior_selection: None,
            rows: vec![
                row("ui.editor_padding_x", "Editor padding", "Horizontal pad."),
                row("ui.theme", "Theme", "Pick a palette."),
            ],
            selected: crate::chat_pickers::RawIdx(1),
            editing: None,
            query: String::new(),
            remembered: std::collections::BTreeMap::new(),
        });
    let text = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(text.contains("Editor padding"), "labels paint:\n{text}");
    assert!(
        !text.contains("ui.editor_padding_x"),
        "raw keys hide:\n{text}"
    );
    assert!(
        text.contains("Pick a palette."),
        "the highlighted description shows:\n{text}"
    );
}

// Verifies: gh #246 - the `/settings` painter shows human values,
// never raw primitives: `ui.fullscreen` reads scrollback/fullscreen,
// boolean rows read on/off, everything else passes through.
#[test]
fn settings_rows_show_human_values() {
    use crate::state::SettingRow;
    let row = |key: &str, value: &str, values: &[&str]| SettingRow {
        section: String::new(),
        key: key.to_string(),
        label: key.to_string(),
        description: String::new(),
        value: value.to_string(),
        source: "default".to_string(),
        masked: false,
        values: values.iter().map(|value| value.to_string()).collect(),
        project: None,
    };
    assert_eq!(
        row("ui.fullscreen", "false", &["false", "true"]).display_value(),
        "scrollback",
        "fullscreen=false reads scrollback"
    );
    assert_eq!(
        row("ui.fullscreen", "true", &["false", "true"]).display_value(),
        "fullscreen",
        "fullscreen=true reads fullscreen"
    );
    assert_eq!(
        row("compaction.enabled", "true", &["false", "true"]).display_value(),
        "on",
        "booleans read on/off"
    );
    assert_eq!(
        row("compaction.enabled", "false", &["true", "false"]).display_value(),
        "off",
        "boolean order never matters"
    );
    assert_eq!(
        row("ui.output_pad", "1", &["1", "0"]).display_value(),
        "1",
        "non-booleans pass through"
    );
    assert_eq!(
        row("ui.fullscreen", "<unset>", &["false", "true"]).display_value(),
        "<unset>",
        "placeholders pass through"
    );
}

// Verifies: gh #246 - the painted `/settings` box carries the human
// value on the row, not the stored primitive.
#[test]
fn settings_painter_shows_scrollback_not_false() {
    use crate::state::SettingRow;
    let mut chat = chat();
    chat.screen_mode = true;
    chat.world
        .overlays
        .set(crate::chat_pickers::SettingsPicker {
            prior_selection: None,
            rows: vec![SettingRow {
                key: "ui.fullscreen".to_string(),
                label: "Display mode".to_string(),
                description: "Terminal scrollback or app-owned fullscreen".to_string(),
                value: "false".to_string(),
                source: "default".to_string(),
                masked: false,
                section: String::new(),
                values: vec!["false".to_string(), "true".to_string()],
                project: None,
            }],
            selected: crate::chat_pickers::RawIdx(0),
            editing: None,
            query: String::new(),
            remembered: std::collections::BTreeMap::new(),
        });
    let viewport = strip(&chat.viewport(80, 24, 0)).join("\n");
    assert!(
        viewport.contains("Display mode = scrollback"),
        "the row reads scrollback:\n{viewport}"
    );
}
