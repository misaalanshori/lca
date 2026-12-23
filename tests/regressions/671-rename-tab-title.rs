//! GitHub #671: `/rename` and `/name` must refresh the active tab's title
//! immediately, using the same host-listing source as `/resume`'s inline
//! `Ctrl+R` rename, without waiting for a tab switch or turn end.
//!
//! Verifies: gh #671.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::{QueueMode, Record};
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_ui::Chat;
use lca_ui::resume::{ResumeScope, SessionEntry};
use lca_ui::state::{UiHooks, UiOptions};

fn entry(id: &str, title: &str) -> SessionEntry {
    SessionEntry {
        id: id.to_string(),
        title: title.to_string(),
        messages: 1,
        age: "now".to_string(),
        labels: Vec::new(),
        modified_ms: 0,
        parent: None,
        project: None,
    }
}

fn base_options(
    rows: Arc<Mutex<Vec<SessionEntry>>>,
    outcome: impl Fn(&str, &str) -> Result<String, String> + Send + Sync + 'static,
) -> UiOptions {
    let mut opts = UiOptions {
        prompt_slot: Default::default(),
        dialog_slot: Default::default(),
        pending_models: None,
        model_label: Arc::new(Mutex::new("p/m".to_string())),
        context_window: Arc::new(Mutex::new(0)),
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
        hooks: UiHooks::default(),
        fullscreen: false,
        follow_up_mode: QueueMode::OneAtATime,
    };
    let minted = Arc::new(Mutex::new(3u32));
    let next = minted.clone();
    opts.hooks.new_session = Some(Arc::new(move || {
        let mut n = next.lock().unwrap_or_else(|p| p.into_inner());
        let id = format!("s{}", *n);
        *n += 1;
        Some(id)
    }));
    opts.hooks.switch_session = Some(Arc::new(|id: &str| {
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
    let listed = rows.clone();
    opts.hooks.session_list = Some(Arc::new(move |_: ResumeScope| {
        listed.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }));
    let listed = rows;
    opts.hooks.rename_session = Some(Arc::new(move |id: &str, name: &str| {
        let outcome = outcome(id, name);
        if outcome.is_ok()
            && let Some(row) = listed
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter_mut()
                .find(|row| row.id == id)
        {
            row.title = name.to_string();
        }
        outcome
    }));
    opts.hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
    opts
}

fn submit(chat: &mut Chat, command: &str) {
    for ch in command.chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
}

fn two_tabs(
    rows: Arc<Mutex<Vec<SessionEntry>>>,
    outcome: impl Fn(&str, &str) -> Result<String, String> + Send + Sync + 'static,
) -> Chat {
    let mut chat = Chat::new(
        base_options(rows, outcome),
        Arc::new(KeybindingsManager::new()),
    );
    chat.handle_key("\x14"); // Ctrl+T: second tab (s3)
    chat.handle_key("\x1b1"); // back to tab 0 (s1)
    chat
}

fn tab_bar(chat: &Chat) -> String {
    chat.tab_bar_text()
}

// Verifies: gh #671 - `/rename` and `/name` update the active tab's chip on
// the next frame, leave other tabs unchanged, and show the same title in the
// tab bar and the host listing.
#[test]
fn renaming_the_active_session_updates_the_tab_bar_title_immediately() {
    let rows = Arc::new(Mutex::new(vec![
        entry("s1", "Alpha"),
        entry("s2", "Second"),
        entry("s3", "Gamma"),
    ]));
    let mut chat = two_tabs(rows.clone(), |_id, name| Ok(format!("renamed to '{name}'")));
    assert!(tab_bar(&chat).contains("Alpha"));
    assert!(tab_bar(&chat).contains("Gamma"));

    submit(&mut chat, "/rename Feature work");
    assert_eq!(
        chat.last_notice().as_deref(),
        Some("renamed to 'Feature work'")
    );
    let bar = tab_bar(&chat);
    assert!(
        bar.contains("Feature work"),
        "the active tab shows the new title without switching or ending a turn:\n{bar}"
    );
    assert!(
        bar.contains("Gamma") && !bar.contains("Alpha"),
        "the other tab keeps its own title:\n{bar}"
    );
    let frame = chat.rendered_frame();
    assert!(
        frame.contains("Feature work"),
        "the painted frame carries the new title:\n{frame}"
    );
    assert!(
        rows.lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|row| row.id == "s1" && row.title == "Feature work"),
        "the listing agrees with the tab bar"
    );

    // The `/name` alias takes the same refresh path.
    submit(&mut chat, "/name Feature renamed");
    assert_eq!(
        chat.last_notice().as_deref(),
        Some("renamed to 'Feature renamed'")
    );
    let bar = tab_bar(&chat);
    assert!(
        bar.contains("Feature renamed") && bar.contains("Gamma"),
        "{bar}"
    );

    // Switching to the other tab and renaming it updates only that tab.
    chat.handle_key("\x1b2");
    submit(&mut chat, "/name Other tab");
    let bar = tab_bar(&chat);
    assert!(
        bar.contains("Other tab") && bar.contains("Feature renamed"),
        "renaming the active tab leaves the background tab alone:\n{bar}"
    );
}

// Verifies: gh #671 - a refused rename leaves every tab title and the listing
// unchanged, an empty draft uses the existing refusal, and an untitled listing
// row keeps the tab's current title rather than blanking it.
#[test]
fn a_refused_or_untitled_rename_keeps_the_existing_tab_title() {
    let rows = Arc::new(Mutex::new(vec![
        entry("s1", "Alpha"),
        entry("s2", "Second"),
        entry("s3", "Gamma"),
    ]));
    let mut chat = two_tabs(rows.clone(), |_id, name| {
        if name == "bad" {
            Err("cannot rename: refused".to_string())
        } else {
            Ok(format!("renamed to '{name}'"))
        }
    });
    submit(&mut chat, "/rename bad");
    assert_eq!(
        chat.last_notice().as_deref(),
        Some("cannot rename: refused")
    );
    let bar = tab_bar(&chat);
    assert!(bar.contains("Alpha") && bar.contains("Gamma"), "{bar}");

    submit(&mut chat, "/rename");
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("cannot be empty")),
        "the existing rule still refuses an empty name: {:?}",
        chat.last_notice()
    );
    let bar = tab_bar(&chat);
    assert!(bar.contains("Alpha"), "{bar}");

    // The host listing has no title for the id after a successful rename:
    // the tab keeps what it had, matching resolve_tab_title's contract.
    rows.lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter_mut()
        .find(|row| row.id == "s1")
        .expect("s1 row")
        .title = String::new();
    // Keep the listing empty after the hook writes: use a hook that does not
    // touch the row so the refresh reads the empty title.
    chat.world.options.hooks.rename_session =
        Some(Arc::new(|_id, name| Ok(format!("renamed to '{name}'"))));
    submit(&mut chat, "/rename New");
    assert_eq!(chat.last_notice().as_deref(), Some("renamed to 'New'"));
    assert!(
        tab_bar(&chat).contains("Alpha"),
        "an empty listing title never blanks the tab: {}",
        tab_bar(&chat)
    );
}
