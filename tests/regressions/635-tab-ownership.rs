//! NFR-24 guard for gh #635 slice 1: **every per-turn thing names its owner.**
//!
//! The shipped defect, in one sentence: with Tab 0's turn running and Tab 1
//! visible, pressing `Enter` in Tab 1 pushed Tab 1's text into **Session A's
//! steer queue** - delivered to a conversation the user was not looking at -
//! *and* queued it in Tab 1, so it ran a second time in Session B when Tab 0
//! finished. The same active-tab read sat in the settle path (a finishing turn
//! drained the wrong queue), in the deferred host switch (which wiped the visible
//! composer), and in three commands.
//!
//! This file guards the **wiring**: that the ownership rule is consulted where a
//! unit row in one module could miss it (the real key path, the real tab switch,
//! the host's binding hook). The behaviour rows for the settle path live beside
//! the loop (`lca-ui::run::run_635_tests`), because `TurnState` is crate-private
//! and `UiOptions` has no `Default` - rebuilding that fixture here would be a
//! second fixture that drifts.
//!
//! Verifies: gh #635.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::{FORMAT_VERSION, QueueMode, Record};
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_ui::Chat;
use lca_ui::state::UiOptions;

/// Records every session id the host was asked to *display* (switch + replay).
type Switches = Arc<Mutex<Vec<String>>>;
/// Records every session id the host was asked to *write to* (bind only).
type Binds = Arc<Mutex<Vec<String>>>;

/// Two sessions, with both host seams recorded.
fn tabbed_options(switches: Switches, binds: Binds) -> UiOptions {
    let minted = Arc::new(Mutex::new(3u32));
    let mut opts = UiOptions {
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
        hooks: lca_ui::UiHooks::default(),
        fullscreen: false,
        follow_up_mode: QueueMode::OneAtATime,
    };
    let next = minted.clone();
    opts.hooks.new_session = Some(Arc::new(move || {
        let mut n = next.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = format!("s{}", *n);
        *n += 1;
        Some(id)
    }));
    opts.hooks.switch_session = Some(Arc::new(move |id: &str| {
        switches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(id.to_string());
        Some(vec![Record::User {
            v: FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("history of {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
        binds
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(id.to_string());
        true
    }));
    opts.hooks.session_list = Some(Arc::new(|_: lca_ui::resume::ResumeScope| {
        ["s1", "s2", "s3"]
            .into_iter()
            .map(|id| lca_ui::resume::SessionEntry {
                id: id.to_string(),
                title: format!("title {id}"),
                messages: 1,
                age: "now".to_string(),
                labels: Vec::new(),
                modified_ms: 0,
                parent: None,
                project: None,
            })
            .collect()
    }));
    opts.hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
    opts
}

/// Two tabs with Tab 0 owning a running turn and Tab 1 visible - the shipped
/// state machine's exact configuration for the defect.
fn tab_zero_running_tab_one_visible() -> (Chat, Switches, Binds) {
    let switches: Switches = Default::default();
    let binds: Binds = Default::default();
    let mut chat = Chat::new(
        tabbed_options(switches.clone(), binds.clone()),
        Arc::new(KeybindingsManager::new()),
    );
    chat.handle_key("\x14"); // Ctrl+T: two tabs, active = 1
    chat.handle_key("\x1b1"); // Alt+1: tab 0
    chat.begin_turn_pub(lca_protocol::steer_queue());
    chat.handle_key("\x1b2"); // Alt+2: tab 1
    assert_eq!(chat.active_tab_index(), 1);
    assert_eq!(chat.turn_tab_index(), Some(0), "tab 0 owns the turn");
    (chat, switches, binds)
}

// Verifies: gh #635 - **the headline.** A prompt typed in Tab 1 while Tab 0's
// turn runs reaches neither Session A's boundary queue nor Session B twice: it
// waits in Tab 1's own queue.
//
// Pre-fix this row fails on the first assertion with `left: 1, right: 0`.
#[test]
fn submitting_in_one_tab_never_steers_another_tab() {
    let (mut chat, _switches, _binds) = tab_zero_running_tab_one_visible();
    for ch in "text for tab one".chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        chat.steer_queue_len(),
        0,
        "Session A's running turn received nothing"
    );
    assert_eq!(
        chat.visible_pending_texts(),
        vec!["text for tab one".to_string()],
        "it waits in the submitting tab's own queue"
    );
}

// Verifies: gh #635 - a mid-turn switch **shows the incoming tab's history**
// instead of a blank transcript, and restores that tab's own draft.
//
// The shipped `select_tab` returned early while a turn ran, so the incoming tab
// painted an empty transcript and the outgoing tab's draft stayed in the editor.
#[test]
fn a_mid_turn_switch_shows_the_incoming_tabs_history() {
    let switches: Switches = Default::default();
    let binds: Binds = Default::default();
    let mut chat = Chat::new(
        tabbed_options(switches, binds),
        Arc::new(KeybindingsManager::new()),
    );
    chat.handle_key("\x14"); // tab 1 (s3)
    chat.handle_key("\x1b1"); // tab 0
    chat.begin_turn_pub(lca_protocol::steer_queue());
    chat.handle_key("\x1b2"); // back to tab 1, mid-turn
    let frame = chat.rendered_frame();
    assert!(
        frame.contains("history of s3"),
        "the incoming tab replays its own records:\n{frame}"
    );
}

// Verifies: gh #635 - the host's **write target** ends a mid-turn switch on the
// turn's owner, so the running turn keeps writing to its own log; and an idle
// switch leaves it on the tab the reader chose.
//
// This is the seam `TurnState::start` re-asserts before every spawn, and the one
// `/compact`, `!cmd`, and `/attach` read.
#[test]
fn the_host_binding_follows_the_turn_then_the_reader() {
    let (mut chat, switches, binds) = tab_zero_running_tab_one_visible();
    let last_bind = || {
        binds
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last()
            .cloned()
    };
    assert_eq!(
        last_bind().as_deref(),
        Some("s1"),
        "mid-turn, the binding is back on the owner's session"
    );
    // The turn settles; the deferred switch lands on the visible tab.
    chat.settle_owned_turn_for_test();
    chat.apply_deferred_host_switch_for_test();
    assert_eq!(
        last_bind().as_deref(),
        Some("s3"),
        "at settle the binding follows the reader"
    );
    // An idle switch moves it immediately - through `switch_session`, the
    // display operation that binds as part of entering the session.
    chat.handle_key("\x1b1");
    assert_eq!(
        switches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last()
            .cloned()
            .as_deref(),
        Some("s1"),
        "an idle switch enters (and binds) the chosen session at once"
    );
}

// ---------------------------------------------------------------------------
// Gh #635 slice 2: the decomposition
// ---------------------------------------------------------------------------

/// The declared field names of `pub struct <name> { … }`, from a source file.
///
/// Brace-matched rather than regexed (the gh #333 guard's approach, reduced to
/// what this file needs): a field whose type spans lines still yields its name,
/// and a nested generic's comma does not split anything.
fn declared_fields(text: &str, struct_name: &str) -> Vec<String> {
    let start = text
        .find(&format!("pub struct {struct_name} {{"))
        .unwrap_or_else(|| panic!("`{struct_name}` is declared"));
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut seen = false;
    let mut end = start;
    for (offset, byte) in bytes[start..].iter().enumerate() {
        match byte {
            b'{' => {
                depth += 1;
                seen = true;
            }
            b'}' => {
                depth -= 1;
                if seen && depth == 0 {
                    end = start + offset;
                    break;
                }
            }
            _ => {}
        }
    }
    text[start..end]
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let decl = trimmed
                .strip_prefix("pub(crate) ")
                .or_else(|| trimmed.strip_prefix("pub(super) "))
                .or_else(|| trimmed.strip_prefix("pub "))?;
            let (name, _) = decl.split_once(':')?;
            Some(name.trim().to_string())
        })
        .collect()
}

/// The fields that belong to a tab (gh #635 slice 2). One list, used by the two
/// assertions below: the state struct must declare them, and `Chat` must not.
const PER_TAB_FIELDS: &[&str] = &[
    "transcript",
    "pending",
    "separator",
    "turn_status",
    "context_used",
    "meter",
    "turn_usage",
    "usage",
    "turn_error_painted",
    "compaction_queued",
];

// Verifies: gh #635 slice 2 - **the live tab's state lives on the tab.**
// `Chat` declares no per-tab field; `TabState` declares every one of them and
// `Chat` points at exactly one of it (`live`); and the swap is one
// `mem::swap` of that value in each direction, with no per-field swap left.
//
// A later change that adds a 26th field back to `Chat` reddens the first
// assertion by name; one that re-introduces a field-by-field swap reddens the
// last.
#[test]
fn the_live_tabs_state_lives_on_the_tab() {
    let chat = crate::module_text("crates/lca-ui/src/chat.rs");
    let declared = declared_fields(&chat, "Chat");
    let leaked: Vec<&&str> = PER_TAB_FIELDS
        .iter()
        .filter(|field| declared.iter().any(|name| name == *field))
        .collect();
    assert!(
        leaked.is_empty(),
        "these per-tab fields are declared on `Chat` again, so a switch would \
         have to fan out to move them: {leaked:?}\nPut them on `TabState` \
         (crates/lca-ui/src/chat_tabs.rs) and let the one swap carry them."
    );
    assert!(
        declared.iter().any(|name| name == "live"),
        "`Chat` names the one value it swaps: {declared:?}"
    );

    let tabs = crate::module_text("crates/lca-ui/src/chat_tabs.rs");
    let state = declared_fields(&tabs, "TabState");
    let missing: Vec<&&str> = PER_TAB_FIELDS
        .iter()
        .filter(|field| !state.iter().any(|name| name == *field))
        .collect();
    assert!(
        missing.is_empty(),
        "`TabState` is the owner of every per-tab field; these went missing: {missing:?}"
    );

    // The fan-out is gone: the only transitions are whole-value swaps, and no
    // `stream.<field>`-style field swap survives anywhere in the switch pair.
    assert_eq!(
        tabs.matches("std::mem::swap(").count(),
        2,
        "live_into and live_from are the only transitions, one swap each"
    );
    assert!(
        !tabs.contains("stream.transcript") && !tabs.contains("stream.pending"),
        "the field-by-field swap fan-out is still in `chat_tabs.rs`"
    );
}

// Verifies: gh #635 slice 2 - **swapping a tab swaps one value**, observably.
//
// Each piece (transcript replay, draft, queue) has its own row somewhere; this
// one asserts all three travel together in one switch, so a future partial move
// - some fields on the tab, some still on `Chat` - reddens it. The three
// observations are made after the *same* switch, in both directions.
#[test]
fn swapping_a_tab_swaps_one_value() {
    let switches: Switches = Default::default();
    let binds: Binds = Default::default();
    let mut chat = Chat::new(
        tabbed_options(switches, binds),
        Arc::new(KeybindingsManager::new()),
    );
    chat.handle_key("\x14"); // Ctrl+T: tab 1 (s3)
    chat.handle_key("\x1b1"); // Alt+1: back to tab 0 (s1)
    // Tab 0's turn runs, then a message queues into it and a draft stays in the
    // composer - the three things the switch has to carry.
    chat.begin_turn_pub(lca_protocol::steer_queue());
    for ch in "queued zero".chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
    for ch in "draft zero".chars() {
        chat.handle_key(&ch.to_string());
    }
    assert_eq!(
        chat.visible_pending_texts(),
        vec!["queued zero".to_string()],
        "the queued message is tab 0's"
    );

    // One switch: transcript, draft and queue are all tab 1's.
    chat.handle_key("\x1b2");
    assert_eq!(chat.active_tab_index(), 1);
    let frame = chat.rendered_frame();
    assert!(
        frame.contains("history of s3"),
        "the transcript is the incoming tab's:\n{frame}"
    );
    assert_eq!(
        chat.tab_draft(1).as_deref(),
        Some(""),
        "the composer is the incoming tab's (empty) draft"
    );
    assert!(
        chat.visible_pending_texts().is_empty(),
        "the queue is the incoming tab's (empty) one"
    );

    // And one switch back returns all three together.
    chat.handle_key("\x1b1");
    let frame = chat.rendered_frame();
    assert!(
        frame.contains("history of s1"),
        "tab 0's transcript came back:\n{frame}"
    );
    assert_eq!(
        chat.tab_draft(0).as_deref(),
        Some("draft zero"),
        "tab 0's draft came back"
    );
    assert_eq!(
        chat.visible_pending_texts(),
        vec!["queued zero".to_string()],
        "tab 0's queue came back"
    );
}
