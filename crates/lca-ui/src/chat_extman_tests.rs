//! The `/ext` extension manager journey (gh #3): list installed
//! extensions with states, toggle enable/disable, pick the compaction
//! strategy. Uses the `chat_tests` fixtures like the other journeys.

use super::{chat, strip};
use crate::chat_extman::{ManagedData, ManagedEntry};
use std::sync::{Arc, Mutex};

/// The recorded host calls a manager journey makes.
type ProbeCalls = (
    crate::chat::Chat,
    Arc<Mutex<Vec<(String, bool)>>>,
    Arc<Mutex<Vec<Option<String>>>>,
);

fn managed_chat() -> ProbeCalls {
    let mut chat = chat();
    let toggles = Arc::new(Mutex::new(Vec::new()));
    let strategies = Arc::new(Mutex::new(Vec::new()));
    let rows = vec![
        ManagedEntry {
            name: "alpha".to_string(),
            enabled: true,
            compaction: false,
            session_override: None,
        },
        ManagedEntry {
            name: "compacter".to_string(),
            enabled: true,
            compaction: true,
            session_override: None,
        },
    ];
    chat.world.options.hooks.list_managed = Some(Arc::new(move || ManagedData {
        extensions: rows.clone(),
        strategy: None,
    }));
    let seen_toggles = toggles.clone();
    chat.world.options.hooks.toggle_managed = Some(Arc::new(move |name, enabled| {
        seen_toggles
            .lock()
            .expect("toggles")
            .push((name.clone(), enabled));
        format!("{} {}", name, if enabled { "enabled" } else { "disabled" })
    }));
    let seen_strategies = strategies.clone();
    chat.world.options.hooks.set_managed_strategy = Some(Arc::new(move |name| {
        seen_strategies
            .lock()
            .expect("strategies")
            .push(name.clone());
        "strategy set".to_string()
    }));
    (chat, toggles, strategies)
}

// Verifies: gh #3 - `/ext` lists installed extensions with their
// states; Enter on an extension row toggles it through the host hook
// and the row updates.
#[test]
fn toggle_calls_host_and_updates_the_row() {
    let (mut chat, toggles, _) = managed_chat();
    chat.open_extension_manager();
    assert!(chat.ext_manager_open());
    // Rows lead with the strategy section (Automatic, compacter),
    // then the extensions: two steps down reaches alpha (enabled).
    chat.handle_extension_manager_key("", Some("down"));
    chat.handle_extension_manager_key("", Some("down"));
    chat.handle_extension_manager_key("", Some("enter"));
    assert_eq!(
        *toggles.lock().expect("toggles"),
        vec![("alpha".to_string(), false)]
    );
    assert!(
        chat.last_notice()
            .as_deref()
            .unwrap_or("")
            .contains("alpha")
    );
}

// Verifies: gh #3 - the strategy section picks the compaction
// strategy through the host hook; Automatic clears the preference.
#[test]
fn strategy_pick_calls_hook() {
    let (mut chat, _, strategies) = managed_chat();
    chat.open_extension_manager();
    // Rows lead with the strategy section: Automatic, then the
    // compaction extensions. One step down reaches compacter.
    chat.handle_extension_manager_key("", Some("down"));
    chat.handle_extension_manager_key("", Some("enter"));
    assert_eq!(
        *strategies.lock().expect("strategies"),
        vec![Some("compacter".to_string())]
    );
}

// Verifies: gh #664 / the TUI key-ladder contract - the `/ext` manager consumes
// navigation, text and Enter instead of letting them leak to the composer.
#[test]
fn the_ext_manager_consumes_its_keys_and_never_leaks_to_the_composer() {
    let (mut chat, toggles, _) = managed_chat();
    chat.open_extension_manager();
    let action = chat.handle_key("x");
    assert_eq!(action, crate::state::Action::Continue);
    assert_eq!(chat.editor.text(), "", "manager swallowed the text key");
    assert!(chat.ext_manager_open(), "manager stays open");

    let action = chat.handle_key("\r");
    assert_eq!(action, crate::state::Action::Continue);
    assert!(
        toggles.lock().expect("toggles").is_empty(),
        "Enter picked the selected strategy row, not an extension"
    );
    assert_eq!(chat.editor.text(), "", "Enter never leaked");
}

// Verifies: gh #3 - Space keeps the project toggle, `s` cycles the session
// override through its own host hook, and an off override row says so.
#[test]
fn space_toggles_the_project_and_s_cycles_the_session_override() {
    let (mut chat, toggles, _) = managed_chat();
    let cycled = Arc::new(Mutex::new(Vec::new()));
    let seen = cycled.clone();
    chat.world.options.hooks.cycle_managed = Some(Arc::new(move |name| {
        seen.lock().expect("cycles").push(name.clone());
        format!("cycled {name}")
    }));
    chat.open_extension_manager();
    chat.handle_extension_manager_key("", Some("down"));
    chat.handle_extension_manager_key("", Some("down"));
    chat.handle_extension_manager_key("", Some("space"));
    assert_eq!(
        *toggles.lock().expect("toggles"),
        vec![("alpha".to_string(), false)],
        "space kept its project meaning"
    );
    chat.handle_extension_manager_key("", Some("s"));
    assert_eq!(
        *cycled.lock().expect("cycles"),
        vec!["alpha".to_string()],
        "s reached the session-override hook"
    );
}

// Verifies: gh #3 - a row with a session off-override shows `off (this session)`.
#[test]
fn an_off_session_override_row_says_off_this_session() {
    let mut chat = chat();
    chat.world
        .overlays
        .set(crate::chat_extman::ExtensionManager::ready(ManagedData {
            extensions: vec![ManagedEntry {
                name: "alpha".to_string(),
                enabled: false,
                compaction: false,
                session_override: Some(false),
            }],
            strategy: None,
        }));
    chat.screen_mode = true;
    chat.world.size = (100, 30);
    let text = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(
        text.contains("off (this session)"),
        "the row names the session override:\n{text}"
    );
}
