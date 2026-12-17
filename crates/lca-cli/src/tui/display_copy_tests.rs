//! `/settings` description copy (gh #397 slice 4): live key names, scope, and
//! cost/alternative wording. Split from `display.rs` at gate 11's ceiling.

use std::collections::BTreeMap;

use lca_tui::engine::keybindings::KeybindingsManager;

use super::{setting_description, setting_meta_with};

fn rebound(action: &str, keys: &[&str]) -> KeybindingsManager {
    let mut user = BTreeMap::new();
    user.insert(
        action.to_string(),
        keys.iter().map(|key| (*key).to_string()).collect(),
    );
    KeybindingsManager::with_user_bindings(user)
}

// Verifies: gh #397 slice 4 - **a setting description names its scope and its
// live key name**: the chord comes from the live keybindings manager, so
// rebinding `app.thinking.toggle` changes what the row says, and unbinding it
// drops the clause rather than naming a dead key. The scope word is on the
// same sentence; a boolean row also names the Tab project override.
#[test]
fn a_setting_description_names_its_scope_and_its_live_key() {
    let default = KeybindingsManager::new();
    // macOS spells the modifier `option+t` (gh #410's display rule), so the
    // expected text is the platform spelling, not a hardcoded `alt+t`.
    let default_key = lca_tui::engine::keybindings::format_key_text("alt+t", false);
    let base = setting_description("ui.thinking", &default, false);
    assert!(
        base.contains(&default_key),
        "the default binding reaches the description: {base}"
    );
    assert!(
        base.contains("scope: global only"),
        "and the description names the scope it writes: {base}"
    );

    let live = setting_description(
        "ui.thinking",
        &rebound("app.thinking.toggle", &["ctrl+e"]),
        false,
    );
    assert!(
        live.contains("ctrl+e"),
        "a rebind reaches the description: {live}"
    );
    assert!(
        !live.contains(&default_key),
        "and the dead default does not: {live}"
    );
    assert!(live.contains("scope: global"), "{live}");

    let unbound = setting_description("ui.thinking", &rebound("app.thinking.toggle", &[]), false);
    assert!(
        !unbound.contains(&default_key) && !unbound.contains("toggles"),
        "an unbound action drops the key clause rather than printing a dead chord: {unbound}"
    );

    let boolean = setting_description("ui.fullscreen", &default, true);
    assert!(
        boolean.contains("scope: global") && boolean.contains("this project's override"),
        "a boolean row names the global scope and the Tab project override: {boolean}"
    );
}

// Verifies: gh #397 slice 4 - **the cost, scope, and alternative audit touched
// the terse rows**: flicker, token spend, network cost and the yolo/deny
// alternative are stated where they matter, not only in docs.
#[test]
fn a_description_states_cost_and_alternative_where_it_matters() {
    let default = KeybindingsManager::new();
    let flicker = setting_meta_with("terminal.clear_on_shrink", &default).1;
    assert!(flicker.contains("flicker"), "{flicker}");
    let yolo = setting_meta_with("permissions.mode", &default).1;
    assert!(
        yolo.contains("yolo") && yolo.contains("deny rules still deny"),
        "{yolo}"
    );
    let warm = setting_meta_with("cache.warming", &default).1;
    assert!(warm.contains("tokens"), "{warm}");
    let update = setting_meta_with("update.check", &default).1;
    assert!(update.contains("network request"), "{update}");
    let edit = setting_meta_with("tool.edit_requires_read", &default).1;
    assert!(
        edit.contains("costs a read") && edit.contains("pi parity"),
        "{edit}"
    );
}
