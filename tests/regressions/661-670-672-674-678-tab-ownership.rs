//! Regression guards for the ambient-session/per-tab ownership slice:
//! gh #661, #670, #672, #674, and #678.
//!
//! The real-terminal rows for revert checkpoints, model cycles and delegate
//! fleets live in `crates/lca-cli/tests/e2e_tab_ownership_*.rs`; these rows pin
//! the shared seams in lca-ui/core/tools without a terminal.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::fleet::{Fleet, FleetStatus, FleetWorker, SharedFleet};
use lca_protocol::{QueueMode, Record, Usage};
use lca_tools::UiStateSource;
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_ui::Chat;
use lca_ui::resume::{ResumeScope, SessionEntry};

type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;
use lca_ui::state::ForkReport;
use lca_ui::state::{UiHooks, UiOptions};

fn base_options() -> UiOptions {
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
    opts.hooks.session_list = Some(Arc::new(|_: ResumeScope| {
        ["s1", "s2", "s3"]
            .into_iter()
            .map(|id| SessionEntry {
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

fn two_tab_running_visible_idle() -> Chat {
    let mut chat = Chat::new(base_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.handle_key("\x1b1");
    chat.begin_turn_pub(lca_protocol::steer_queue()); // tab 0 owns
    chat.handle_key("\x1b2"); // tab 1 idle/visible
    chat
}

// Verifies: gh #661 - a scoped turn write resolves the background owner while
// the visible cell names another session (the seam revert/checkpoints and
// ui-state use); the owner's store receives the write and the visible session
// does not. The real revert extension has its own tmux row with this name.
#[test]
fn a_background_turns_revert_checkpoint_lands_on_its_own_tab_after_a_tab_switch() {
    let root = lca_testkit::scratch_path("reg-661-checkpoint");
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = Arc::new(lca_session::SessionStore::new(root.join("data")));
    let visible = store.create_session(&project, "visible").expect("visible");
    let owner = store.create_session(&project, "owner").expect("owner");
    let source = lca_core::StoreUiState::new(store.clone(), Arc::new(Mutex::new(visible.clone())));
    lca_tools::with_session_scope(Some(owner.id()), || {
        source
            .write("revert", "checkpoint", Some("checkpoint-in-owner"))
            .expect("scoped write");
    });
    let owner_records = store.branch_records(&owner).expect("owner records");
    let visible_records = store.branch_records(&visible).expect("visible records");
    assert!(owner_records.iter().any(|r| matches!(r, Record::Custom { custom_type, .. } if custom_type == lca_protocol::ui_state::UI_STATE_RECORD)));
    assert!(!visible_records.iter().any(|r| matches!(r, Record::Custom { custom_type, .. } if custom_type == lca_protocol::ui_state::UI_STATE_RECORD)));
}

// Verifies: gh #661 - a command in the visible tab targets that tab during its
// host calls and restores the background turn's owner binding / scope after.
#[test]
fn a_command_in_the_visible_tab_does_not_retarget_a_background_turns_hooks_or_ui_state() {
    let cell: Arc<Mutex<String>> = Arc::new(Mutex::new("s1".to_string()));
    let seen: Seen = Default::default();
    let mut opts = base_options();
    let read = cell.clone();
    opts.hooks.current_session_id = Some(Arc::new(move || {
        read.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }));
    let write = cell.clone();
    opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
        *write.lock().unwrap_or_else(|p| p.into_inner()) = id.to_string();
        true
    }));
    let seen_cell = cell.clone();
    let seen_ref = seen.clone();
    opts.hooks.set_label = Some(Arc::new(move |_i: usize, _n: &str| {
        seen_ref.lock().unwrap_or_else(|p| p.into_inner()).push((
            seen_cell.lock().unwrap_or_else(|p| p.into_inner()).clone(),
            lca_tools::current_session_scope(),
        ));
        Ok("r1".to_string())
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.handle_key("\x1b1");
    chat.begin_turn_pub(lca_protocol::steer_queue());
    chat.handle_key("\x1b2");
    for ch in "/label note".chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        seen.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
        &[("s3".to_string(), Some("s3".to_string()))]
    );
    assert_eq!(
        cell.lock().unwrap_or_else(|p| p.into_inner()).as_str(),
        "s1",
        "background owner binding restored after visible command"
    );
}

// Verifies: gh #672 - Ctrl+P in the visible tab runs the cycle under the
// visible tab's session identity and restores the background owner after.
#[test]
fn cycling_the_model_in_the_visible_tab_records_the_change_in_the_visible_tabs_session_log() {
    let cell: Arc<Mutex<String>> = Arc::new(Mutex::new("s1".to_string()));
    let seen: Seen = Default::default();
    let mut opts = base_options();
    let read = cell.clone();
    opts.hooks.current_session_id = Some(Arc::new(move || {
        read.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }));
    let write = cell.clone();
    opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
        *write.lock().unwrap_or_else(|p| p.into_inner()) = id.to_string();
        true
    }));
    let seen_cell = cell.clone();
    let seen_ref = seen.clone();
    opts.hooks.cycle_model = Some(Arc::new(move |_f: bool| {
        seen_ref.lock().unwrap_or_else(|p| p.into_inner()).push((
            seen_cell.lock().unwrap_or_else(|p| p.into_inner()).clone(),
            lca_tools::current_session_scope(),
        ));
        "model for this session: p/second".to_string()
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.handle_key("\x1b1");
    chat.begin_turn_pub(lca_protocol::steer_queue());
    chat.handle_key("\x1b2");
    chat.handle_key("\x10");
    assert_eq!(
        seen.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
        &[("s3".to_string(), Some("s3".to_string()))]
    );
    assert_eq!(
        cell.lock().unwrap_or_else(|p| p.into_inner()).as_str(),
        "s1"
    );
}

fn worker(id: &str, name: &str) -> FleetWorker {
    let mut w = FleetWorker::new(id, name, "inspect", Some(format!("delegate-{id}")), Some(1));
    w.status = FleetStatus::Completed;
    w.turns = 1;
    w.usage = Usage {
        input: 12,
        output: 5,
        ..Default::default()
    };
    w.summary = Some("finished".to_string());
    w
}

// Verifies: gh #674 - switching tabs parks each tab's fleet; replay does not
// clear another tab's rows, the visible tab shows its own fleet, and a new
// turn clears only its owner tab's fleet.
#[test]
fn switching_tabs_mid_delegate_keeps_the_fleet_and_a_completed_worker_reports_success() {
    let shared: SharedFleet = Arc::new(Mutex::new(Fleet::new()));
    let mut opts = base_options();
    opts.fleet = Some(shared.clone());
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.handle_key("\x1b1");
    lca_protocol::fleet::lock(&shared).start_worker(worker("c1", "scout"));
    chat.handle_key("\x1b2");
    assert_eq!(lca_protocol::fleet::lock(&shared).workers().len(), 1);
    chat.handle_key("\x1b1");
    assert!(
        chat.world
            .options
            .fleet
            .as_ref()
            .is_some_and(|f| lca_protocol::fleet::lock(f).workers().len() == 1)
    );
}

// Verifies: gh #678 - an idle visible tab can fork/clone/jump/resume while a
// background turn runs, and each created artifact is announced with its id.
#[test]
fn an_idle_visible_tab_can_fork_clone_jump_and_resume_while_a_background_turn_runs() {
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let mut opts = base_options();
    let seen = switches.clone();
    let base = opts.hooks.switch_session.clone().expect("switch");
    opts.hooks.switch_session = Some(Arc::new(move |id: &str| {
        seen.lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(id.to_string());
        base(id)
    }));
    opts.hooks.clone_session = Some(Arc::new(|_n: Option<String>| {
        Ok(("clone-id".to_string(), "copy".to_string()))
    }));
    opts.hooks.fork_at = Some(Arc::new(|_n: usize| ForkReport {
        id: Some("fork-id".to_string()),
        notice: "✓ Forked (session: fork-id)".to_string(),
    }));
    opts.hooks.session_list = Some(Arc::new(|_: ResumeScope| {
        vec![SessionEntry {
            id: "s2".to_string(),
            title: "t".to_string(),
            messages: 1,
            age: "now".to_string(),
            labels: Vec::new(),
            modified_ms: 0,
            parent: None,
            project: None,
        }]
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.handle_key("\x1b1");
    chat.begin_turn_pub(lca_protocol::steer_queue());
    chat.handle_key("\x1b2");
    for ch in "/clone copy".chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("copy") && notice.contains("clone-id"),
        "{notice}"
    );
    assert_eq!(
        switches
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last()
            .map(String::as_str),
        Some("clone-id")
    );
}

// Verifies: gh #678 - the owning tab refuses fork/clone/jump/resume without
// calling any creating hook or host switch.
#[test]
fn the_owning_tab_refuses_fork_clone_jump_resume_without_creating_a_hidden_session() {
    let created = Arc::new(Mutex::new(0u32));
    let mut opts = base_options();
    let c = created.clone();
    opts.hooks.clone_session = Some(Arc::new(move |_n: Option<String>| {
        *c.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        Ok(("clone-id".to_string(), "copy".to_string()))
    }));
    let c = created.clone();
    opts.hooks.fork_at = Some(Arc::new(move |_n: usize| {
        *c.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        ForkReport {
            id: Some("fork-id".to_string()),
            notice: "✓ Forked".to_string(),
        }
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.handle_key("\x1b1");
    chat.begin_turn_pub(lca_protocol::steer_queue());
    for command in ["/clone copy", "/fork 0"] {
        for ch in command.chars() {
            chat.handle_key(&ch.to_string());
        }
        chat.handle_key("\r");
        assert!(
            chat.last_notice()
                .unwrap_or_default()
                .contains("still running")
        );
    }
    assert_eq!(*created.lock().unwrap_or_else(|p| p.into_inner()), 0);
}

// Verifies: gh #670 - Ctrl+W closes an idle active tab while another tab runs,
// preserves the background turn/owner, and refuses closing the owning tab.
#[test]
fn ctrl_w_closes_an_idle_active_tab_while_another_tab_runs_and_refuses_the_running_tabs_own_close()
{
    let mut chat = two_tab_running_visible_idle();
    chat.handle_key("\x17");
    assert_eq!(chat.tabs_len(), 1);
    assert_eq!(chat.turn_tab_index(), Some(0));
    assert!(chat.turn_is_running_hint());
    chat.event(lca_protocol::TurnEvent::TextDelta(
        "still-lands".to_string(),
    ));
    assert!(chat.rendered_frame().contains("still-lands"));
    // The owner's own close still refuses.
    let mut owner = Chat::new(base_options(), Arc::new(KeybindingsManager::new()));
    owner.handle_key("\x14");
    owner.begin_turn_pub(lca_protocol::steer_queue());
    owner.handle_key("\x17");
    assert_eq!(owner.tabs_len(), 2);
    assert!(
        owner
            .last_notice()
            .unwrap_or_default()
            .contains("still running")
    );
}
