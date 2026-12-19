//! Gh #372: the global debug chord snapshots live TUI state (focus, overlays +
//! donors, viewport/cursor metrics) to a file, and fires before focused
//! components see the key.

use super::*;
use crate::chat_pickers::ModelPicker;
use crate::state::Action;
use lca_tui::engine::alt_screen::AltScreenRenderer;
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::main_screen::MainScreenRenderer;
use lca_tui::engine::terminal::FakeTerminal;
use std::collections::BTreeMap;

fn model_picker() -> ModelPicker {
    ModelPicker::new(vec![crate::ModelRow::from((
        "alpha".to_string(),
        "Alpha".to_string(),
    ))])
}

// Verifies: gh #372 AC8 - Shift+Ctrl+D (`tui.onDebug`) writes the snapshot from
// any screen before the focused editor/picker sees the key. The file carries
// focus, the overlay plus its donor flags, and the viewport/cursor metrics.
#[test]
fn the_debug_chord_snapshots_live_tui_state_before_focused_components_see_the_key() {
    let dir = lca_testkit::scratch_path("372-debug-chord");
    let main_path = dir.join("main.json");
    let mut chat = super::tests::chat();
    chat.set_debug_snapshot_path(Some(main_path.clone()));
    chat.world.resize(80, 24);
    chat.editor.set_text("draft");
    let mut term = FakeTerminal::new(80, 24);
    let mut screen = Screen::Main(MainScreenRenderer::new());
    let lines = chat.viewport(80, 24, 0);
    let _ = screen.render(&mut term, lines, Vec::new(), 80, 24);
    chat.world.overlays.set(model_picker());
    let (input_tx, _input_rx) = std::sync::mpsc::channel();
    let (resize_tx, _resize_rx) = std::sync::mpsc::channel();
    let chord = "\x1b[100;6u";
    let outcome = handle_input(
        chord,
        &mut chat,
        &mut screen,
        &mut term,
        &input_tx,
        &resize_tx,
        None,
        &None,
        &mut false,
    );
    assert!(matches!(outcome, InputResult::Continue));
    let main_body = std::fs::read_to_string(&main_path).expect("main snapshot written");
    let main_json: serde_json::Value =
        serde_json::from_str(&main_body).expect("snapshot is valid JSON");
    assert_eq!(
        main_json["viewport"]["mode"], "scrollback",
        "the snapshot names the active screen: {main_body}"
    );
    assert_eq!(main_json["viewport"]["width"], 80);
    assert_eq!(main_json["viewport"]["height"], 24);
    assert!(
        main_json["cursor"]["hardware_cursor_row"].is_number(),
        "the renderer's cursor metric is recorded: {main_body}"
    );
    assert_eq!(
        main_json["focus"]["keyboard_owner"], "Field(ModelSearch)",
        "focus names the picker's field: {main_body}"
    );
    assert_eq!(
        main_json["overlays"][0]["kind"], "Model",
        "the overlay stack is recorded: {main_body}"
    );
    assert_eq!(main_json["overlays"][0]["layer"], "Picker");
    assert_eq!(main_json["overlays"][0]["top"], true);
    assert_eq!(main_json["overlays"][0]["focused"], true);
    assert!(
        main_json["donors"].is_object(),
        "donor wiring is recorded: {main_body}"
    );
    assert_eq!(
        chat.world
            .overlays
            .get::<ModelPicker>()
            .map(|picker| picker.query.as_str()),
        Some(""),
        "the picker never saw the chord key"
    );

    // The alt screen supplies its own viewport/cursor metrics.
    let alt_path = dir.join("alt.json");
    let mut alt_chat = super::tests::chat();
    alt_chat.set_debug_snapshot_path(Some(alt_path.clone()));
    alt_chat.screen_mode = true;
    alt_chat.world.resize(80, 24);
    let mut alt_screen = Screen::Alt(AltScreenRenderer::new());
    let alt_lines = alt_chat.viewport(80, 24, 0);
    let _ = alt_screen.render(&mut term, alt_lines, Vec::new(), 80, 24);
    let outcome = handle_input(
        chord,
        &mut alt_chat,
        &mut alt_screen,
        &mut term,
        &input_tx,
        &resize_tx,
        None,
        &None,
        &mut false,
    );
    assert!(matches!(outcome, InputResult::Continue));
    let alt_body = std::fs::read_to_string(&alt_path).expect("alt snapshot written");
    let alt_json: serde_json::Value =
        serde_json::from_str(&alt_body).expect("alt snapshot is valid JSON");
    assert_eq!(alt_json["viewport"]["mode"], "fullscreen", "{alt_body}");
    assert!(
        alt_json["cursor"]["selection_active"].is_boolean(),
        "alt cursor metrics are recorded: {alt_body}"
    );

    // Even a printable rebind is consumed before the editor sees it.
    let mut bindings = BTreeMap::new();
    bindings.insert("tui.onDebug".to_string(), vec!["q".to_string()]);
    let mut editor_chat = crate::Chat::new(
        super::tests::options(),
        Arc::new(KeybindingsManager::with_user_bindings(bindings)),
    );
    editor_chat.set_debug_snapshot_path(Some(dir.join("editor.json")));
    editor_chat.editor.set_text("keep this draft");
    assert!(matches!(editor_chat.handle_key("q"), Action::Continue));
    assert_eq!(
        editor_chat.editor.text(),
        "keep this draft",
        "the editor did not receive the rebindable debug chord"
    );
    assert!(
        dir.join("editor.json").is_file(),
        "the direct key path also wrote the snapshot"
    );

    // ...and before an open picker sees the same printable rebind.
    let picker_path = dir.join("picker.json");
    let mut picker_chat = crate::Chat::new(
        super::tests::options(),
        Arc::new(KeybindingsManager::with_user_bindings(BTreeMap::from([(
            "tui.onDebug".to_string(),
            vec!["q".to_string()],
        )]))),
    );
    picker_chat.set_debug_snapshot_path(Some(picker_path.clone()));
    picker_chat.world.overlays.set(model_picker());
    assert!(matches!(picker_chat.handle_key("q"), Action::Continue));
    assert_eq!(
        picker_chat
            .world
            .overlays
            .get::<ModelPicker>()
            .map(|picker| picker.query.as_str()),
        Some(""),
        "the open picker never saw the debug chord key"
    );
    assert!(picker_path.is_file());
}
