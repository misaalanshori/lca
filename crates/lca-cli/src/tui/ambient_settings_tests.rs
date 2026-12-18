//! Gh #369: the two opt-in ambient keys (`terminal.title_spinner`,
//! `terminal.notify_on_complete`) reach the interface's tuning, are offered
//! by `/settings`, and default off.
//!
//! Split from `hooks.rs` for the 1,200-line ceiling (gate 11). The rows start
//! at a loaded config and end at `DisplayTuning`, the same #538 lesson the
//! clear-on-shrink rows follow.

use crate::tui::display::setting_meta_with;
use crate::tui::hooks::display_tuning;
use lca_tui::engine::keybindings::KeybindingsManager;

fn config_with(key: &str, value: bool) -> lca_config::Config {
    let name = format!("lca-369-{}", key.replace('.', "-"));
    let dir = lca_testkit::scratch_path(&name);
    let file = dir.join("user.toml");
    std::fs::write(file.as_path(), format!("{key} = {value}\n")).expect("write");
    lca_config::Config::load(&lca_config::LoadInput {
        user_file: Some(file),
        ..Default::default()
    })
    .expect("load")
}

// Verifies: gh #369 - both ambient signals default OFF: an unset config
// builds a tuning with both false, so no title spinner or notification leaves
// the terminal without an explicit opt-in.
#[test]
fn ambient_signals_default_off_and_are_reachable_from_settings() {
    let defaults = display_tuning(&lca_config::Config::defaults());
    assert!(!defaults.title_spinner, "title spinner defaults off");
    assert!(!defaults.notify_on_complete, "notify defaults off");

    for (key, get) in [
        (
            "terminal.title_spinner",
            (|t: &lca_ui::state::DisplayTuning| t.title_spinner)
                as fn(&lca_ui::state::DisplayTuning) -> bool,
        ),
        (
            "terminal.notify_on_complete",
            (|t: &lca_ui::state::DisplayTuning| t.notify_on_complete)
                as fn(&lca_ui::state::DisplayTuning) -> bool,
        ),
    ] {
        let off = display_tuning(&config_with(key, false));
        assert!(!get(&off), "{key}=false reaches the tuning");
        let on = display_tuning(&config_with(key, true));
        assert!(get(&on), "{key}=true reaches the tuning");
        // `/settings` offers a non-raw label and a description naming what
        // leaves the terminal.
        let (label, description) = setting_meta_with(key, &KeybindingsManager::new());
        assert!(
            !label.is_empty() && label != key,
            "{key} has a friendly label"
        );
        assert!(
            description.contains("off by default") || description.contains("only"),
            "{key} description states the scope or privacy limit: {description}"
        );
    }

    // And the `/settings` row table actually offers both rows, cycling from
    // the off default, so they are reachable without hand-editing config.
    let source =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/tui/display.rs"))
            .expect("read display.rs");
    for key in ["terminal.title_spinner", "terminal.notify_on_complete"] {
        let needle = format!("\"{key}\",");
        let at = source
            .find(&needle)
            .unwrap_or_else(|| panic!("{key} is offered as a settings row"));
        let around = &source[at..at + 120];
        assert!(
            around.contains("&[\"false\", \"true\"]"),
            "{key} cycles off then on: {around}"
        );
    }
}
