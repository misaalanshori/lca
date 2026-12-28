//! Gh #737: tabs share one queue order, closing with the mouse retires the web
//! route at once, and closing lands on the tab viewed before it.
//!
//! Verifies: gh #737 - the three tab-bookkeeping faults through a real `Chat`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::{QueueMode, Record};
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_ui::state::UiOptions;
use lca_ui::{Chat, UiHooks};

fn options(switches: Arc<Mutex<Vec<String>>>) -> UiOptions {
    let mut hooks = UiHooks::default();
    let minted = Arc::new(Mutex::new(2u32));
    let next = minted.clone();
    hooks.new_session = Some(Arc::new(move || {
        let mut n = next.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = format!("s{}", *n);
        *n += 1;
        Some(id)
    }));
    hooks.switch_session = Some(Arc::new(move |id: &str| {
        switches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(id.to_string());
        Some(vec![Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("history of {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
    UiOptions {
        prompt_slot: Default::default(),
        dialog_slot: Default::default(),
        pending_models: None,
        model_label: Arc::new(Mutex::new("openai-compatible/m".to_string())),
        context_window: Arc::new(Mutex::new(128_000)),
        thinking: Arc::new(Mutex::new(None)),
        theme: "auto".to_string(),
        export_view: Default::default(),
        theme_extra_dirs: Vec::new(),
        themes: lca_ui::theme::THEMES
            .iter()
            .map(|s| s.to_string())
            .collect(),
        initial_lines: Vec::new(),
        initial_header: (Vec::new(), Vec::new()),
        initial_records: Vec::new(),
        initial_tail_lines: Vec::new(),
        initial_messages: Vec::new(),
        open_resume_picker: false,
        yolo: false,
        early_input: None,
        thinking_visibility: Default::default(),
        codeblock_border: Default::default(),
        plain: true,
        color_depth: lca_tui::engine::colors::ColorDepth::Truecolor,
        invoke_command: Arc::new(|_, _| vec![]),
        slash_commands: Vec::new(),
        dialog_commands: Vec::new(),
        command_completions: Default::default(),
        models: Vec::new(),
        workspace: PathBuf::from("."),
        keybinding_overrides: Default::default(),
        keybinding_error: None,
        render_regions: None,
        tool_cards: None,
        editor_component: None,
        fleet: None,
        ui_events: None,
        ui_host: lca_protocol::ui::SharedUiHost::default(),
        update_notice: None,
        login: None,
        complete_login: None,
        pick_login: None,
        confirm_login_grant: None,
        confirm_switch: None,
        hooks,
        fullscreen: false,
        follow_up_mode: QueueMode::OneAtATime,
    }
}

fn chat_with_tabs(tabs: usize, switches: Arc<Mutex<Vec<String>>>) -> Chat {
    let mut chat = Chat::new(options(switches), Arc::new(KeybindingsManager::new()));
    for _ in 1..tabs {
        chat.handle_key("\x14");
    }
    chat
}

fn last_switched(switches: &Arc<Mutex<Vec<String>>>) -> Option<String> {
    switches
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .last()
        .cloned()
}

fn select(chat: &mut Chat, index: usize) {
    chat.handle_key(&format!("\x1b{}", index + 1));
}

fn permutations(items: &mut [usize], start: usize, out: &mut Vec<Vec<usize>>) {
    if start == items.len() {
        out.push(items.to_vec());
        return;
    }
    for index in start..items.len() {
        items.swap(start, index);
        permutations(items, start + 1, out);
        items.swap(start, index);
    }
}

// Verifies: gh #737 - closing a background tab with the mouse removes its
// session from the shared open-session set at once (so its web route 404s).
#[test]
fn closing_a_background_tab_by_mouse_unmounts_its_session() {
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let mut chat = chat_with_tabs(3, switches);
    let open = chat.world.options.hooks.open_sessions.clone();
    let mounted = |open: &Arc<Mutex<std::collections::BTreeSet<String>>>| {
        open.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        mounted(&open),
        vec!["s1".to_string(), "s2".to_string(), "s3".to_string()]
    );
    chat.click_tab_close(0); // hidden tab 0 (s1), while tab 2 is visible
    assert_eq!(chat.tabs_len(), 2);
    assert_eq!(
        mounted(&open),
        vec!["s2".to_string(), "s3".to_string()],
        "the hidden closed tab's session left the shared set at once"
    );
}

// Verifies: gh #737 - closing a tab returns to the tab viewed before it, for
// every order of viewing four tabs and again on every following close.
#[test]
fn closing_a_tab_returns_to_the_previous_one() {
    let mut orders = Vec::new();
    let mut items = [0usize, 1, 2, 3];
    permutations(&mut items, 0, &mut orders);
    assert_eq!(orders.len(), 24, "all four-tab viewing orders");
    let names = ["s1", "s2", "s3", "s4"];
    for order in orders {
        let switches: Arc<Mutex<Vec<String>>> = Default::default();
        let mut chat = chat_with_tabs(4, switches.clone());
        for &index in &order {
            select(&mut chat, index);
        }
        for remaining in (1..4).rev() {
            chat.handle_key("\x17"); // Ctrl+W on the empty composer
            assert_eq!(chat.tabs_len(), remaining);
            assert_eq!(
                last_switched(&switches).as_deref(),
                Some(names[order[remaining - 1]]),
                "close after viewing {order:?} lands on the previous tab"
            );
        }
    }
}

// Verifies: gh #737 - closing a hidden tab with the mouse leaves the way back
// unchanged: the next Ctrl+W lands on the tab viewed before the visible one.
#[test]
fn closing_a_hidden_tab_does_not_change_the_way_back() {
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let mut chat = chat_with_tabs(3, switches.clone());
    select(&mut chat, 0);
    select(&mut chat, 1);
    select(&mut chat, 2);
    let before = last_switched(&switches);
    chat.click_tab_close(1); // close the hidden middle tab
    assert_eq!(last_switched(&switches), before, "the view did not move");
    chat.handle_key("\x17");
    assert_eq!(chat.tabs_len(), 1);
    assert_eq!(
        last_switched(&switches).as_deref(),
        Some("s1"),
        "the way back is still tab 0's session"
    );
}
