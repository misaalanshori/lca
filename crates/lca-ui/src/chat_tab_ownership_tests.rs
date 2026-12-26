//! Tab ownership rows split from `chat_tab_tests.rs` for gate 11 (gh #661/#670/#672/#674/#678).

use super::*;

type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;

// Verifies: gh #661 - a slash command in the visible tab targets that tab's
// session for its own host calls and restores the background turn's owner
// binding afterwards. The shared cell and the thread-local scope both name the
// visible tab during the command, then both name the owner again.
#[test]
fn a_command_in_the_visible_tab_does_not_retarget_a_background_turns_hooks_or_ui_state() {
    use std::sync::Mutex;
    let cell: Arc<Mutex<String>> = Arc::new(Mutex::new("s1".to_string()));
    let seen: Seen = Default::default();
    let mut opts = tabbed_options();
    let read_cell = cell.clone();
    opts.hooks.current_session_id = Some(Arc::new(move || {
        read_cell
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }));
    let write_cell = cell.clone();
    opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
        *write_cell
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = id.to_string();
        true
    }));
    let seen_cell = cell.clone();
    let seen_scope = seen.clone();
    opts.hooks.set_label = Some(Arc::new(move |_index: usize, _name: &str| {
        seen_scope
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((
                seen_cell
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone(),
                lca_tools::current_session_scope(),
            ));
        Ok("rec-1".to_string())
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.handle_key("\x14"); // tab 1 = s3
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    chat.select_tab(1);
    assert_eq!(
        cell.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_str(),
        "s1",
        "the background turn's owner is bound after the switch"
    );
    for c in "/label note".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let observed = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        observed.as_slice(),
        &[("s3".to_string(), Some("s3".to_string()))],
        "the command's host call saw the visible tab in both channels"
    );
    drop(observed);
    assert_eq!(
        cell.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_str(),
        "s1",
        "the background turn's write target is restored after the command"
    );
    assert_eq!(lca_tools::current_session_scope(), None);
}

// Verifies: gh #672 - Ctrl+P in the visible tab pins that tab's session while
// the model cycle runs and restores the background owner binding afterwards.
#[test]
fn cycling_the_model_in_the_visible_tab_records_the_change_in_the_visible_tabs_session_log() {
    use std::sync::Mutex;
    let cell: Arc<Mutex<String>> = Arc::new(Mutex::new("s1".to_string()));
    let seen: Seen = Default::default();
    let mut opts = tabbed_options();
    let read_cell = cell.clone();
    opts.hooks.current_session_id = Some(Arc::new(move || {
        read_cell
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }));
    let write_cell = cell.clone();
    opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
        *write_cell
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = id.to_string();
        true
    }));
    let seen_cell = cell.clone();
    let seen_ref = seen.clone();
    opts.hooks.cycle_model = Some(Arc::new(move |_forward: bool| {
        seen_ref
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((
                seen_cell
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone(),
                lca_tools::current_session_scope(),
            ));
        "model for this session: p/second".to_string()
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.handle_key("\x14");
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    chat.select_tab(1);
    let action = chat.handle_key("\x10"); // Ctrl+P
    assert_eq!(action, crate::state::Action::Continue);
    assert_eq!(
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_slice(),
        &[("s3".to_string(), Some("s3".to_string()))],
        "the cycle saw the visible tab's session"
    );
    assert_eq!(
        cell.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_str(),
        "s1",
        "the background turn's write target is restored"
    );
}

// Verifies: gh #678 - an idle visible tab can fork, clone, jump and resume
// while another tab's turn runs, switching the visible tab without touching
// the background owner; every created artifact is announced with its id, and a
// host with no switch still reports the created artifact plus the resume path.
#[test]
fn an_idle_visible_tab_can_fork_clone_jump_and_resume_while_a_background_turn_runs() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    use std::sync::Mutex;

    fn options_with(
        switches: Arc<Mutex<Vec<String>>>,
        binds: Arc<Mutex<Vec<String>>>,
    ) -> crate::state::UiOptions {
        let mut opts = tabbed_options();
        let next_switch = switches.clone();
        let base = opts.hooks.switch_session.clone().expect("fixture switch");
        opts.hooks.switch_session = Some(Arc::new(move |id: &str| {
            next_switch
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(id.to_string());
            base(id)
        }));
        opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
            binds
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(id.to_string());
            true
        }));
        opts.hooks.fork_at = Some(Arc::new(|n: usize| crate::state::ForkReport {
            id: Some("forked-id".to_string()),
            notice: format!("✓ Forked from turn {n} (session: forked-id)"),
        }));
        opts.hooks.clone_session = Some(Arc::new(|_name: Option<String>| {
            Ok(("clone-id".to_string(), "clone title".to_string()))
        }));
        opts.hooks.list_labels = Some(Arc::new(|| {
            vec![("mark".to_string(), "record-1".to_string())]
        }));
        opts.hooks.fork_record = Some(Arc::new(|record_id: &str| crate::state::ForkReport {
            id: Some("jump-id".to_string()),
            notice: format!("✓ Forked from record {record_id} (session: jump-id)"),
        }));
        opts.hooks.session_list = Some(Arc::new(|_: crate::resume::ResumeScope| {
            vec![crate::resume::SessionEntry {
                id: "s2".to_string(),
                title: "target s2".to_string(),
                messages: 1,
                age: "now".to_string(),
                labels: Vec::new(),
                modified_ms: 0,
                parent: None,
                project: None,
            }]
        }));
        opts
    }

    fn background_chat(opts: crate::state::UiOptions) -> Chat {
        let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
        chat.handle_key("\x14"); // tab 1 = s3 visible
        chat.select_tab(0);
        chat.begin_turn(lca_protocol::steer_queue());
        chat.select_tab(1);
        assert_eq!(chat.turn_tab_index(), Some(0));
        chat
    }

    // /fork 0 switches the idle visible tab to the fork and names it.
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let mut chat = background_chat(options_with(switches.clone(), binds.clone()));
    for c in "/fork 0".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        switches.lock().unwrap().last().map(String::as_str),
        Some("forked-id"),
        "the idle tab switched to the fork"
    );
    assert_eq!(chat.visible_session_id().as_deref(), Some("forked-id"));
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("forked-id")),
        "the fork notice names its id: {:?}",
        chat.last_notice()
    );
    assert_eq!(binds.lock().unwrap().last().map(String::as_str), Some("s1"));
    assert_eq!(
        chat.turn_tab_index(),
        Some(0),
        "the background turn stays owned by tab 0"
    );

    // /clone creates, switches and names the title and id.
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let mut chat = background_chat(options_with(switches.clone(), binds.clone()));
    for c in "/clone feature".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        switches.lock().unwrap().last().map(String::as_str),
        Some("clone-id"),
        "the idle tab switched to the clone"
    );
    assert_eq!(chat.visible_session_id().as_deref(), Some("clone-id"));
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("clone title") && notice.contains("clone-id"),
        "the clone notice names the title and id: {notice}"
    );
    assert_eq!(binds.lock().unwrap().last().map(String::as_str), Some("s1"));

    // /jump branches and announces the branch id.
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let mut chat = background_chat(options_with(switches.clone(), binds.clone()));
    for c in "/jump mark".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        switches.lock().unwrap().last().map(String::as_str),
        Some("jump-id"),
        "the idle tab switched to the jump branch"
    );
    assert_eq!(chat.visible_session_id().as_deref(), Some("jump-id"));
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("jump-id") && notice.contains("mark"),
        "the jump notice names the branch and session: {notice}"
    );
    assert_eq!(binds.lock().unwrap().last().map(String::as_str), Some("s1"));

    // /resume from the idle visible tab selects and switches to the resumed id.
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let mut chat = background_chat(options_with(switches.clone(), binds.clone()));
    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(chat.world.overlays.has::<crate::resume::ResumePicker>());
    chat.handle_key("\r");
    assert_eq!(
        switches.lock().unwrap().last().map(String::as_str),
        Some("s2"),
        "the idle visible tab resumed s2"
    );
    assert_eq!(chat.visible_session_id().as_deref(), Some("s2"));
    assert_eq!(binds.lock().unwrap().last().map(String::as_str), Some("s1"));

    // A host with no switch still names the created clone and the resume path.
    let switches: Arc<Mutex<Vec<String>>> = Default::default();
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let mut opts = options_with(switches, binds);
    opts.hooks.switch_session = None;
    let mut chat = background_chat(opts);
    for c in "/clone feature".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let frame = chat.rendered_frame();
    assert!(
        frame.contains("clone title") && frame.contains("clone-id"),
        "the clone notice names title and id without a switch:\n{frame}"
    );
    assert!(
        frame.contains("resume this branch with: lca --resume clone-id"),
        "and says how to reach the created session:\n{frame}"
    );
}

// Verifies: gh #678 - in the tab that owns the running turn, fork, clone, jump
// and resume refuse before any creating hook runs: no hidden session is made.
#[test]
fn the_owning_tab_refuses_fork_clone_jump_resume_without_creating_a_hidden_session() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let created = Arc::new(AtomicUsize::new(0));
    let switched = Arc::new(AtomicUsize::new(0));
    let mut opts = tabbed_options();
    let c = created.clone();
    opts.hooks.fork_at = Some(Arc::new(move |n: usize| {
        c.fetch_add(1, Ordering::SeqCst);
        crate::state::ForkReport {
            id: Some(format!("fork-{n}")),
            notice: "✓ Forked".to_string(),
        }
    }));
    let c = created.clone();
    opts.hooks.clone_session = Some(Arc::new(move |name: Option<String>| {
        c.fetch_add(1, Ordering::SeqCst);
        Ok(("clone-id".to_string(), name.unwrap_or_default()))
    }));
    let c = created.clone();
    opts.hooks.fork_record = Some(Arc::new(move |id: &str| {
        c.fetch_add(1, Ordering::SeqCst);
        crate::state::ForkReport {
            id: Some(format!("jump-{id}")),
            notice: "✓ Forked".to_string(),
        }
    }));
    opts.hooks.list_labels = Some(Arc::new(|| {
        vec![("mark".to_string(), "record-1".to_string())]
    }));
    let s = switched.clone();
    opts.hooks.switch_session = Some(Arc::new(move |id: &str| {
        s.fetch_add(1, Ordering::SeqCst);
        Some(vec![lca_protocol::Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("history of {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue()); // tab 0 owns the turn and is visible
    chat.transcript.push_user("branch me");
    let switch_baseline = switched.load(Ordering::SeqCst);

    for command in ["/fork 0", "/clone feature", "/jump mark"] {
        for c in command.chars() {
            chat.handle_key(&c.to_string());
        }
        chat.handle_key("\r");
        assert!(
            chat.last_notice()
                .as_deref()
                .is_some_and(|notice| notice.contains("still running")),
            "/{command:?} refusal names the running turn: {:?}",
            chat.last_notice()
        );
    }
    assert_eq!(
        created.load(Ordering::SeqCst),
        0,
        "no fork/clone/branch hook ran from the owning tab"
    );
    assert_eq!(
        switched.load(Ordering::SeqCst),
        switch_baseline,
        "no switch ran for the refused commands"
    );

    // `/resume` may open its picker but the selection must refuse before the
    // host switch runs.
    let mut opts2 = tabbed_options();
    let s2 = switched.clone();
    opts2.hooks.session_list = Some(Arc::new(|_: crate::resume::ResumeScope| {
        vec![crate::resume::SessionEntry {
            id: "s2".to_string(),
            title: "target s2".to_string(),
            messages: 1,
            age: "now".to_string(),
            labels: Vec::new(),
            modified_ms: 0,
            parent: None,
            project: None,
        }]
    }));
    opts2.hooks.switch_session = Some(Arc::new(move |_id: &str| {
        s2.fetch_add(1, Ordering::SeqCst);
        Some(Vec::new())
    }));
    let mut chat = Chat::new(opts2, Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    let switch_baseline = switched.load(Ordering::SeqCst);
    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    chat.handle_key("\r");
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("turn is running")),
        "the resume selection refused: {:?}",
        chat.last_notice()
    );
    assert_eq!(
        switched.load(Ordering::SeqCst),
        switch_baseline,
        "the refusing resume never called the host switch"
    );
    let _ = Mutex::new(());
}

// Verifies: gh #670 - Ctrl+W closes an idle active tab while a background turn
// runs (preserving the turn and its owner), shifts the owner index when an
// earlier idle tab closes, and still refuses closing the tab that owns the turn.
#[test]
fn ctrl_w_closes_an_idle_active_tab_while_another_tab_runs_and_refuses_the_running_tabs_own_close()
{
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    chat.select_tab(1); // tab 1 idle/visible, tab 0 runs
    chat.handle_key("\x17");
    assert_eq!(chat.tabs.len(), 1, "the idle active tab closed");
    assert_eq!(chat.active_tab, 0);
    assert!(chat.turn_running, "the background turn survived");
    assert_eq!(
        chat.turn_tab_index(),
        Some(0),
        "the owner moved with the tab"
    );
    assert!(
        !chat
            .last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("still running")),
        "the idle close refused nothing: {:?}",
        chat.last_notice()
    );
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta(
        "still-lands".to_string(),
    ));
    assert!(
        chat.rendered_frame().contains("still-lands"),
        "turn events still land in the surviving owner tab"
    );

    // Reverse index: owner at index 1, visible idle index 0 closes and shifts
    // the owner down to index 0.
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.begin_turn(lca_protocol::steer_queue()); // tab 1 owns
    chat.select_tab(0); // tab 0 idle/visible, owner background at 1
    chat.handle_key("\x17");
    assert_eq!(chat.tabs.len(), 1, "the earlier idle tab closed");
    assert_eq!(chat.turn_tab_index(), Some(0), "owner index shifted to 0");
    assert!(chat.turn_running);
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta("owner-zero".to_string()));
    assert!(
        chat.rendered_frame().contains("owner-zero"),
        "events for the shifted owner still land"
    );

    // Closing the tab that owns its own turn still refuses with the Ctrl+C path.
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14");
    chat.begin_turn(lca_protocol::steer_queue()); // active tab 1 owns
    chat.handle_key("\x17");
    assert_eq!(chat.tabs.len(), 2, "the owning active tab stayed open");
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("still running") && notice.contains("Ctrl+C")),
        "the owner refusal names Ctrl+C: {:?}",
        chat.last_notice()
    );
}

// Verifies: gh #726 - a `!command` output keeps its tab when a tab to its left
// closes. The run's owner is an id, so the row shift cannot redirect its
// output into the neighbouring tab.
#[test]
fn a_shell_run_keeps_its_tab_when_another_tab_closes() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14"); // tab 1 (s3)
    chat.handle_key("\x14"); // tab 2 (s4)
    chat.handle_key("\x1b2"); // tab 1 visible
    // The card the real path opens in the live tab before the run starts.
    chat.transcript
        .start_manual_tool_excluding("bash", "echo hi", false);
    let (tx, rx) = std::sync::mpsc::channel();
    let tab = chat.tabs[1].id;
    chat.shell = Some(crate::chat_pickers::ShellRun {
        output: rx,
        cancel: Arc::new(|| {}),
        output_bytes: 0,
        command: "echo hi".to_string(),
        excluded: false,
        tab,
    });
    chat.handle_key("\x1b3"); // tab 2 visible; tab 1 owns the shell run
    chat.tab_gesture(lca_tui::widgets::tabs::TabHit::Close(0)); // close tab 0
    assert_eq!(chat.tabs.len(), 2, "the tab to the left closed");
    tx.send(crate::state::ShellEvent::Chunk(
        "OUTPUT-ONLY-IN-OLD-TAB-ONE".into(),
    ))
    .unwrap();
    tx.send(crate::state::ShellEvent::Done(Some(0))).unwrap();
    assert!(chat.poll_shell(), "the run drained");
    let visible = chat.rendered_frame();
    assert!(
        !visible.contains("ran `echo hi`"),
        "the neighbouring tab must not carry the run's completion:\n{visible}"
    );
    chat.handle_key("\x1b1"); // the shell's tab is now index 0
    let owner = chat.rendered_frame();
    assert!(
        owner.contains("ran `echo hi`"),
        "the tab that started the run carries its completion:\n{owner}"
    );
}

// Verifies: gh #726 - a dialog-capable command whose tab was closed drops its
// result with a toast and changes no other tab (the owner is an id, not the
// neighbour that took its place).
#[test]
fn a_dialog_command_whose_tab_closed_changes_no_other_tab() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    let mut chat = Chat::new(tabbed_options(), Arc::new(KeybindingsManager::new()));
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.handle_key("\x1b1"); // tab 0 visible
    let (tx, rx) = std::sync::mpsc::channel();
    let owner = chat.tabs[0].id;
    chat.dialog_command = Some((owner, rx));
    chat.handle_key("\x17"); // close tab 0 while the command runs
    assert_eq!(chat.tabs.len(), 1, "the command's tab closed");
    tx.send(vec![lca_protocol::CommandEffect::ShowWidget(
        "WRONG-TAB-WIDGET".to_string(),
    )])
    .unwrap();
    assert!(chat.poll_dialog_command(), "the result landed");
    let frame = chat.rendered_frame();
    assert!(
        !frame.contains("WRONG-TAB-WIDGET"),
        "the closed tab's command result must not land in its neighbour:\n{frame}"
    );
    assert!(
        chat.toasts.iter().any(|toast| toast
            .text
            .contains("a command finished after its tab was closed; its result was dropped")),
        "and the reader is told it was dropped: {:?}",
        chat.toasts
    );
}
