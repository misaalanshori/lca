//! Gh #635: a settling turn's per-turn objects belong to the tab that owned the
//! turn, not to whichever tab is visible.
//!
//! The defect this pins: `TurnState::reap` drained `take_next_pending` and
//! `restore_pending` on the **visible** tab. With Tab 0's turn finishing while
//! Tab 1 was on screen, Tab 0's `Alt+Enter` follow-ups sat in `tabs[0].stream`
//! forever (the dock never ran them) and Tab 1's leaked steer - the injection's
//! second copy - auto-submitted a turn the user never asked for in Session B.
//!
//! Split from `run_tests.rs` for gate 11; the harness (`chat`, `test_waker`) is
//! the parent's.

use std::sync::Arc;

use super::tests::{chat, test_waker};
use crate::run::TurnState;
use lca_protocol::{QueueMode, SubmitMode};

/// The parent's fixture plus the tab hooks a second tab needs, set **before**
/// construction: the seed tab's session id is captured by `Chat::new`.
fn tabbed_chat() -> crate::chat::Chat {
    let mut opts = super::tests::options();
    opts.hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
    let minted = Arc::new(std::sync::Mutex::new(3u32));
    let next = minted.clone();
    opts.hooks.new_session = Some(Arc::new(move || {
        let mut n = next.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = format!("s{}", *n);
        *n += 1;
        Some(id)
    }));
    opts.hooks.switch_session = Some(Arc::new(|id: &str| {
        Some(vec![lca_protocol::Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{id}-u"),
            parent: None,
            content: format!("hello from {id}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    crate::chat::Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    )
}

/// A `TurnState` holding a finished turn handle, so `reap` runs for real.
fn turns_with_a_finished_turn() -> TurnState {
    let (prompt_tx, prompt_rx) = std::sync::mpsc::sync_channel(4);
    let (_dialog_tx, dialog_rx) = std::sync::mpsc::sync_channel(4);
    let mut turns = TurnState::new(prompt_tx, prompt_rx, dialog_rx, test_waker());
    let handle = std::thread::spawn(|| lca_protocol::TurnOutcome {
        status: lca_protocol::TurnStatus::Ok,
        stop_reason: lca_protocol::StopReason::Stop,
        usage: lca_protocol::Usage::default(),
        error: None,
        error_class: None,
    });
    for _ in 0..200 {
        if handle.is_finished() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    turns.active = Some(handle);
    turns
}

/// Two tabs, Tab 0 owning a running turn, Tab 1 visible (the shipped state
/// machine's exact configuration for the defect).
fn tab_zero_running_tab_one_visible() -> crate::chat::Chat {
    let mut chat = tabbed_chat();
    chat.handle_key("\x14"); // Ctrl+T: two tabs, active = 1
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    chat.select_tab(1);
    assert_eq!(chat.active_tab, 1);
    assert_eq!(chat.turn_tab_index(), Some(0));
    chat
}

// Verifies: gh #635 - **a finishing turn drains its own pending queue.** Tab 0
// queues a follow-up, the reader moves to Tab 1, Tab 0's turn ends: the prompt
// the loop is handed belongs to **Tab 0**, and Tab 1's queue and draft are
// untouched.
//
// Pre-fix: `submitted_for_test()` was `None` (the follow-up stayed marooned in
// `tabs[0].stream.pending`) and Tab 1's queue was the one drained.
#[test]
fn a_finishing_turn_drains_its_own_pending_queue() {
    let mut chat = tab_zero_running_tab_one_visible();
    chat.select_tab(0);
    chat.queue_submit("tab zero follow up".into(), SubmitMode::FollowUp);
    chat.select_tab(1);
    assert_eq!(chat.visible_pending_len(), 0, "Tab 1 queued nothing");

    let mut turns = turns_with_a_finished_turn();
    assert!(turns.reap(&mut chat), "the turn reaped");

    assert_eq!(
        chat.submitted_for_test(),
        Some(("tab zero follow up".to_string(), 0)),
        "the drained prompt names its owner: Tab 0"
    );
    assert_eq!(chat.visible_pending_len(), 0, "Tab 1's queue is untouched");
}

// Verifies: gh #635 - the mirror direction: with **Tab 1** visible and its own
// text queued while Tab 0 ran, Tab 0's settle starts Tab 1's turn, attributed to
// Tab 1. This is what "queued until the turn ends" promised the tab the user was
// actually typing in.
#[test]
fn a_visible_tabs_queue_runs_when_the_owners_turn_ends() {
    let mut chat = tab_zero_running_tab_one_visible();
    chat.editor.set_text("tab one prompt");
    chat.handle_key("\r");
    assert_eq!(chat.visible_pending_len(), 1, "Tab 1 parked it");

    let mut turns = turns_with_a_finished_turn();
    assert!(turns.reap(&mut chat), "the turn reaped");

    assert_eq!(
        chat.submitted_for_test(),
        Some(("tab one prompt".to_string(), 1)),
        "the visible tab's queued text starts its own turn"
    );
}

// Verifies: gh #635 - an aborted background turn restores **its own** queue into
// **its own** draft. The abort path had the same active-tab read as the drain
// path: `restore_pending` merged the owner's queue into the visible tab's
// composer, so one tab's cancelled work landed in another tab's input box.
#[test]
fn an_aborted_background_turn_restores_into_its_own_draft() {
    let mut chat = tab_zero_running_tab_one_visible();
    chat.select_tab(0);
    chat.queue_submit("tab zero queued".into(), SubmitMode::FollowUp);
    chat.select_tab(1);
    chat.editor.set_text("tab one typing");
    chat.save_tab();

    let mut turns = turns_with_a_finished_turn();
    turns.aborted = true;
    assert!(turns.reap(&mut chat), "the aborted turn reaped");

    assert_eq!(
        chat.tab_draft(1).as_deref(),
        Some("tab one typing"),
        "the visible tab's draft is byte-identical"
    );
    assert_eq!(
        chat.tab_draft(0).as_deref(),
        Some("tab zero queued"),
        "the owner's queue came back to the owner's composer"
    );
    assert_eq!(
        chat.submitted_for_test(),
        None,
        "nothing was auto-submitted by an abort"
    );
}

/// The follow-up mode is per session, so a drain must not read the visible
/// tab's mode either; this keeps the fixture honest about the default.
#[test]
fn the_fixture_uses_one_at_a_time() {
    let chat = chat();
    assert_eq!(chat.follow_up_mode, QueueMode::OneAtATime);
}

// Verifies: gh #635 - **a background turn finishing does not touch an inactive
// tab's editor.** Type in Tab 1, let Tab 0's turn finish: the draft is
// byte-identical.
//
// Pre-fix the settle called `enter_tab_session`, whose draft restore wrote
// `tabs[active].editor` over the live buffer - so the moment Tab 0 finished, the
// text the user was typing in Tab 1 vanished. The quiet rebind at settle cannot
// do that: it moves the host's write target and nothing else.
#[test]
fn a_background_turn_does_not_touch_an_inactive_editor() {
    let mut chat = tab_zero_running_tab_one_visible();
    for ch in "typing in tab one".chars() {
        chat.handle_key(&ch.to_string());
    }
    let draft = chat.editor.text();
    assert_eq!(draft, "typing in tab one");

    let mut turns = turns_with_a_finished_turn();
    assert!(turns.reap(&mut chat), "the turn reaped");

    assert_eq!(
        chat.editor.text(),
        draft,
        "the settle left the visible tab's draft byte-identical"
    );
    assert_eq!(
        chat.active_tab, 1,
        "and the reader is still on the tab they chose"
    );
}

// ---------------------------------------------------------------------------
// Gh #635: the tab-blind commands.
//
// `/compact`, `!cmd`, and `/attach` all reach the host through its
// current-session cell, and all three used to act on whatever that cell named -
// which a background turn could have pointed at another session. Two halves:
// the **binding** is re-asserted before any command or shell run, and the
// **result** (a summary card, a shell card's output) lands on the tab that
// started it.
// ---------------------------------------------------------------------------

/// Two idle tabs with Tab 0 visible, plus a `poll_compact` hook the test drives.
fn two_idle_tabs_with_compaction(
    state: std::sync::Arc<std::sync::Mutex<crate::state::CompactState>>,
) -> crate::chat::Chat {
    let mut chat = tabbed_chat();
    chat.world.options.hooks.poll_compact = Some(std::sync::Arc::new(move || {
        state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }));
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.select_tab(0);
    chat
}

// Verifies: gh #635 - **`/compact` follows the tab that asked for it.** Start a
// compaction in Tab 0, move to Tab 1 while it runs, and its summary card lands on
// Tab 0 - never in the transcript the reader is looking at.
//
// Pre-fix the `Done` arm painted into the live transcript unconditionally, so
// Session 0's summary appeared in Tab 1 (and vanished from Tab 0).
#[test]
fn a_compaction_summary_lands_on_the_tab_that_started_it() {
    use crate::state::{CompactOutcome, CompactState};
    use std::sync::{Arc, Mutex};
    let state = Arc::new(Mutex::new(CompactState::Idle));
    let mut chat = two_idle_tabs_with_compaction(state.clone());
    *state.lock().unwrap() = CompactState::Running(lca_ui_reason());
    assert!(chat.poll_compact(), "the run starts");
    chat.select_tab(1); // the reader moves away mid-run
    // The refusal arm rather than the summary arm: both go through the same
    // owner-scoped paint (`paint_compaction_outcome`), and a refusal's text is
    // the dock line a frame can be asserted on, where a summary is a folded
    // card's hidden body.
    *state.lock().unwrap() =
        CompactState::Done(CompactOutcome::Failed("COMPACTION-REFUSED-IN-TAB-0".into()));
    assert!(chat.poll_compact(), "the run finishes");
    let visible = chat.rendered_frame();
    assert!(
        !visible.contains("COMPACTION-REFUSED-IN-TAB-0"),
        "Tab 1 must not carry Tab 0's compaction result:\n{visible}"
    );
    chat.select_tab(0);
    let owner = chat.rendered_frame();
    assert!(
        owner.contains("COMPACTION-REFUSED-IN-TAB-0"),
        "Tab 0's own transcript carries it:\n{owner}"
    );
}

/// The reason a manual compaction reports (the vocabulary is the host's).
fn lca_ui_reason() -> crate::CompactionReason {
    crate::CompactionReason::Manual
}

// Verifies: gh #635 - **`!cmd` output follows the tab that ran it.** A shell
// card opened in Tab 0 finishes there after the reader switches away: its chunk
// and its completion line land on Tab 0, and Tab 1 never shows them.
//
// Pre-fix `poll_shell` appended to the live transcript, so a chunk arriving after
// a switch continued the card in Tab 1 - "entry k of the wrong transcript".
#[test]
fn a_shell_runs_output_lands_on_the_tab_that_started_it() {
    let mut chat = tabbed_chat();
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.select_tab(0);
    // The card the real path opens before the run starts (`run_shell_mode`).
    chat.transcript
        .start_manual_tool_excluding("bash", "echo hi", false);
    let (tx, rx) = std::sync::mpsc::channel();
    let tab = chat.tabs[0].id;
    chat.shell = Some(crate::chat_pickers::ShellRun {
        output: rx,
        cancel: std::sync::Arc::new(|| {}),
        output_bytes: 0,
        command: "echo hi".to_string(),
        excluded: false,
        tab,
    });
    chat.select_tab(1); // the reader moves away mid-run
    tx.send(crate::state::ShellEvent::Chunk(
        "OUTPUT-ONLY-IN-TAB-0".into(),
    ))
    .unwrap();
    tx.send(crate::state::ShellEvent::Done(Some(0))).unwrap();
    assert!(chat.poll_shell(), "the run drained");
    // The completion line is the run's visible receipt (`say`), so a frame can
    // be asserted on it; the card's own output folds, as every tool card's does.
    let visible = chat.rendered_frame();
    assert!(
        !visible.contains("ran `echo hi`"),
        "Tab 1 must not carry Tab 0's shell result:\n{visible}"
    );
    chat.select_tab(0);
    let owner = chat.rendered_frame();
    assert!(
        owner.contains("ran `echo hi`"),
        "Tab 0's own transcript carries it:\n{owner}"
    );
}

// Verifies: gh #635 - **every command re-asserts the host's write target.**
// This is the half `/attach` and `/compact` depend on: the host stages the
// image, or summarizes the log, of the session its cell names, and a background
// turn may have moved that cell.
#[test]
fn a_command_rebinds_the_host_to_the_visible_tabs_session() {
    use std::sync::{Arc, Mutex};
    let binds: Arc<Mutex<Vec<String>>> = Default::default();
    let seen = binds.clone();
    let mut chat = tabbed_chat();
    chat.world.options.hooks.bind_session = Some(Arc::new(move |id: &str| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(id.to_string());
        true
    }));
    chat.handle_key("\x14"); // two tabs, active = 1
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue()); // tab 0 runs, binding stays s1
    chat.select_tab(1); // mid-turn switch: binding is put back on the owner
    assert_eq!(
        binds.lock().unwrap().last().map(String::as_str),
        Some("s1"),
        "the running turn's binding is untouched by the switch"
    );
    // Gh #661: the command names the visible tab while its own host calls
    // run, then restores the background turn's write target. The old contract
    // left the cell on s3 after the command, which is the defect #661 fixes.
    chat.dispatch_command("/help");
    let log = binds.lock().unwrap().clone();
    assert!(
        log.windows(2).any(|pair| pair == ["s3", "s1"]),
        "the command bound the visible tab then restored the owner: {log:?}"
    );
    assert_eq!(
        log.last().map(String::as_str),
        Some("s1"),
        "the running turn's write target is the last binding after the command"
    );
}

// ---------------------------------------------------------------------------
// Gh #635: the exit deadlock.
//
// `TurnState::shutdown` used to cancel and join while the worker was blocked in
// a modal whose answer only the joining thread could give. The order is now
// answer-first: refuse the modal (`Denied`, which the worker records), release
// anything waiting that the loop never showed, then cancel and join.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Gh #635: the exit deadlock.
//
// `TurnState::shutdown` used to cancel and join while the worker was blocked in
// a modal whose answer only the joining thread could give. The order is now
// answer-first: refuse the modal (`Denied`, which the worker records), release
// anything waiting that the loop never showed, then cancel and join.
// ---------------------------------------------------------------------------

// Verifies: gh #635 - **an open permission modal is answered before the join.**
// A worker blocked on the modal's response gets `Denied` and the teardown
// returns; the shipped order hung here forever.
#[test]
fn a_teardown_answers_an_open_permission_modal_before_joining() {
    use crate::state::{PermissionModal, PromptRequest};
    use std::sync::mpsc::sync_channel;
    let (prompt_tx, prompt_rx) = sync_channel(4);
    let (_dialog_tx, dialog_rx) = sync_channel(4);
    let mut turns = TurnState::new(prompt_tx, prompt_rx, dialog_rx, test_waker());
    let mut chat = chat();
    // The modal the loop would be showing, with its responder.
    let (respond, response) = sync_channel(1);
    chat.world.overlays.set(PermissionModal {
        action: "run `cat /etc/hostname`".to_string(),
        public_site: false,
        respond: Some(respond),
        remaining_auto_approve: None,
        countdown_seen: None,
        ask_deadline: None,
    });
    // The worker, blocked exactly as `UiPrompt::ask` blocks.
    let worker = std::thread::spawn(move || response.recv());

    let started = std::time::Instant::now();
    turns.shutdown(&mut chat);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the teardown must not wait on a modal it could answer"
    );
    assert_eq!(
        worker.join().expect("the worker finished"),
        Ok(lca_permissions::Decision::Denied),
        "the modal's waiter is answered `Denied`, the decision the worker records"
    );
    // And the loop owns no modal afterwards.
    assert!(
        !chat.world.overlays.has::<PermissionModal>(),
        "the modal is dismissed"
    );

    // The same for a request that reached the channel and was never shown: the
    // worker is blocked on *its* response, and no loop is left to show it.
    let (respond, response) = sync_channel(1);
    let tx = {
        // A second `TurnState` whose sender the test keeps.
        let (tx, rx) = sync_channel(4);
        let (_dtx, drx) = sync_channel(4);
        turns = TurnState::new(tx.clone(), rx, drx, test_waker());
        tx
    };
    tx.send(PromptRequest {
        action: "run `cat /etc/hostname`".to_string(),
        respond,
        public_site: false,
        ask_deadline: None,
    })
    .expect("the request is queued");
    let worker = std::thread::spawn(move || response.recv());
    turns.shutdown(&mut chat);
    assert_eq!(
        worker.join().expect("the worker finished"),
        Ok(lca_permissions::Decision::Denied),
        "a queued request the loop never showed is answered too"
    );
}

// ---------------------------------------------------------------------------
// Gh #737: the free worker takes the oldest waiting prompt, from any tab.
// ---------------------------------------------------------------------------

/// A prompt typed into `tab` while another tab's turn is running waits in that
/// tab's own queue.
fn queue_in_tab(chat: &mut crate::chat::Chat, tab: usize, text: &str) {
    chat.select_tab(tab);
    chat.editor.set_text(text);
    chat.handle_key("\r");
}

/// Start the prompt the loop has been handed, owned by its own tab, and return
/// a `TurnState` with a finished turn ready to reap.
fn start_submitted_turn(chat: &mut crate::chat::Chat) -> TurnState {
    let submitted = chat.take_submitted().expect("a submitted prompt");
    let _ = chat.with_tab_state(submitted.tab, |chat| {
        chat.begin_turn(lca_protocol::steer_queue());
    });
    turns_with_a_finished_turn()
}

// Verifies: gh #737 - a prompt queued in a hidden third tab runs when the
// worker is free, even while a different tab is visible.
#[test]
fn a_prompt_queued_in_a_hidden_tab_runs_when_the_worker_is_free() {
    let mut chat = tabbed_chat();
    chat.handle_key("\x14"); // tab 1
    chat.handle_key("\x14"); // tab 2
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    queue_in_tab(&mut chat, 2, "prompt in tab two");
    chat.select_tab(1);

    let mut turns = turns_with_a_finished_turn();
    assert!(turns.reap(&mut chat), "the turn reaped");
    assert_eq!(
        chat.submitted_for_test(),
        Some(("prompt in tab two".to_string(), 2)),
        "the hidden tab's queued prompt was handed to the free worker"
    );
}

// Verifies: gh #737 - the owner's queue goes first, then the oldest waiting
// prompt across the other tabs runs before newer ones.
#[test]
fn waiting_prompts_run_in_the_order_they_were_sent() {
    let mut chat = tabbed_chat();
    chat.handle_key("\x14"); // tab 1
    chat.handle_key("\x14"); // tab 2
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    queue_in_tab(&mut chat, 2, "from tab two");
    queue_in_tab(&mut chat, 1, "from tab one");
    queue_in_tab(&mut chat, 0, "from tab zero");
    chat.select_tab(1);

    let mut turns = turns_with_a_finished_turn();
    assert!(turns.reap(&mut chat), "the first turn reaped");
    assert_eq!(
        chat.submitted_for_test(),
        Some(("from tab zero".to_string(), 0)),
        "the finished turn's own queue goes first"
    );

    turns = start_submitted_turn(&mut chat);
    assert!(turns.reap(&mut chat), "the second turn reaped");
    assert_eq!(
        chat.submitted_for_test(),
        Some(("from tab two".to_string(), 2)),
        "the older of the two other tabs' prompts runs next"
    );

    turns = start_submitted_turn(&mut chat);
    assert!(turns.reap(&mut chat), "the third turn reaped");
    assert_eq!(
        chat.submitted_for_test(),
        Some(("from tab one".to_string(), 1)),
        "the newer prompt runs last"
    );
}

// Verifies: gh #737 - a cancelled turn returns its own queue to its composer
// and lets the prompts waiting in other tabs run.
#[test]
fn a_cancelled_turn_lets_the_other_tabs_go_on() {
    let mut chat = tabbed_chat();
    chat.handle_key("\x14"); // tab 1
    chat.handle_key("\x14"); // tab 2
    chat.select_tab(0);
    chat.begin_turn(lca_protocol::steer_queue());
    queue_in_tab(&mut chat, 0, "owner queued");
    queue_in_tab(&mut chat, 2, "prompt in tab two");
    chat.select_tab(1);

    let mut turns = turns_with_a_finished_turn();
    turns.aborted = true;
    assert!(turns.reap(&mut chat), "the aborted turn reaped");
    assert_eq!(
        chat.submitted_for_test(),
        Some(("prompt in tab two".to_string(), 2)),
        "another tab's prompt runs after the cancel"
    );
    assert_eq!(
        chat.tab_draft(0).as_deref(),
        Some("owner queued"),
        "the cancelled tab's own queue went back to its composer"
    );
}

// Verifies: gh #737 - a compacting tab is skipped while its compaction runs,
// and its waiting prompt runs once the compaction is Done.
#[test]
fn a_compacting_tab_is_not_given_a_turn() {
    use crate::state::{CompactOutcome, CompactState};
    use std::sync::{Arc, Mutex};
    let state = Arc::new(Mutex::new(CompactState::Idle));
    let mut chat = tabbed_chat();
    let hook_state = state.clone();
    chat.world.options.hooks.poll_compact = Some(Arc::new(move || {
        hook_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }));
    chat.queue_submit(
        "wait for compaction".into(),
        lca_protocol::SubmitMode::FollowUp,
    );
    *state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = CompactState::Running(lca_ui_reason());
    assert!(chat.poll_compact(), "the compaction started");
    let owner = chat.tabs[0].id;
    assert!(
        !chat.submit_next_waiting(Some(owner)),
        "nothing starts while its tab compacts"
    );
    assert!(chat.submitted_for_test().is_none());

    *state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        CompactState::Done(CompactOutcome::Failed("done".into()));
    assert!(chat.poll_compact(), "the compaction finished");
    assert_eq!(
        chat.submitted_for_test(),
        Some(("wait for compaction".to_string(), 0)),
        "the waiting prompt runs once the compaction is Done"
    );
}
