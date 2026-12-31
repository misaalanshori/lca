//! Regression guards for gh #726: work that outlives one call belongs to the
//! tab that started it, by a tab number rather than a bar position or the
//! interface-wide `compacting` flag.
//!
//! The shipped defect: `/compact` in tab A, switch to tab B and send a prompt;
//! when the compaction finishes, B's prompt is flushed inside A and starts a
//! turn in A's conversation. Each row drives a real `Chat` with `poll_compact`
//! over a shared state, and asserts the owner at the seam the loop uses.
//!
//! Verifies: gh #726.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::{QueueMode, Record};
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_ui::resume::{ResumeScope, SessionEntry};
use lca_ui::state::UiOptions;
use lca_ui::{Chat, CompactOutcome, CompactState, CompactionReason};

type Log = Arc<Mutex<Vec<String>>>;

/// Options with `new_session` counting `s1`, `s2`, ... (the seed tab is `s1`)
/// and both host seams recorded, matching the tab-ownership fixtures.
fn options_with(switches: Log, binds: Log, session_ids: Vec<&'static str>) -> UiOptions {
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
        slash_commands: vec!["/compact".to_string()],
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
    let minted = Arc::new(Mutex::new(2u32));
    let next = minted.clone();
    opts.hooks.new_session = Some(Arc::new(move || {
        let mut n = next.lock().unwrap_or_else(|p| p.into_inner());
        let id = format!("s{}", *n);
        *n += 1;
        Some(id)
    }));
    opts.hooks.switch_session = Some(Arc::new(move |id: &str| {
        switches
            .lock()
            .unwrap_or_else(|p| p.into_inner())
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
    opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
        binds
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(id.to_string());
        true
    }));
    opts.hooks.session_list = Some(Arc::new(move |_: ResumeScope| {
        session_ids
            .iter()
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

/// One driven chat plus its shared compaction cell and host seams.
struct Fixture {
    chat: Chat,
    compact: Arc<Mutex<CompactState>>,
    switches: Log,
}

impl Fixture {
    fn new(session_ids: Vec<&'static str>) -> Fixture {
        let switches: Log = Default::default();
        let binds: Log = Default::default();
        let compact = Arc::new(Mutex::new(CompactState::Idle));
        let mut opts = options_with(switches.clone(), binds.clone(), session_ids);
        let state = compact.clone();
        opts.hooks.poll_compact = Some(Arc::new(move || {
            let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
            match guard.clone() {
                CompactState::Done(outcome) => {
                    *guard = CompactState::Idle;
                    CompactState::Done(outcome)
                }
                ongoing => ongoing,
            }
        }));
        let state_for_command = compact.clone();
        opts.invoke_command = Arc::new(move |name, _argument| {
            if name == "compact" {
                *state_for_command.lock().unwrap_or_else(|p| p.into_inner()) =
                    CompactState::Running(CompactionReason::Manual);
            }
            vec![]
        });
        let chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
        let _ = binds;
        Fixture {
            chat,
            compact,
            switches,
        }
    }

    /// Start a manual compaction in the visible tab, as the poll does after the
    /// command ran there.
    fn start_compaction(&mut self) {
        *self.compact.lock().unwrap_or_else(|p| p.into_inner()) =
            CompactState::Running(CompactionReason::Manual);
        assert!(self.chat.poll_compact(), "the compaction run starts");
    }

    fn finish_compaction(&mut self, outcome: CompactOutcome) {
        *self.compact.lock().unwrap_or_else(|p| p.into_inner()) = CompactState::Done(outcome);
        assert!(self.chat.poll_compact(), "the compaction run finishes");
    }
}

fn type_line(chat: &mut Chat, text: &str) {
    for ch in text.chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
}

// Verifies: gh #726 - a prompt typed in tab B while tab A compacts starts its
// own turn in B and never joins A's conversation when the compaction ends.
#[test]
fn a_prompt_typed_beside_another_tabs_compaction_stays_in_its_own_tab() {
    let mut f = Fixture::new(vec!["s1", "s2", "s3"]);
    f.start_compaction(); // tab 0
    f.chat.handle_key("\x14"); // Ctrl+T: tab 1 opens
    assert_eq!(f.chat.tabs_len(), 2);
    type_line(&mut f.chat, "prompt in tab two");
    assert_eq!(
        f.chat.submitted_for_test(),
        Some(("prompt in tab two".to_string(), 1)),
        "the prompt belongs to tab 1 and starts at once"
    );
    f.finish_compaction(CompactOutcome::Summary(
        "summary for tab zero".to_string(),
        None,
    ));
    assert_eq!(
        f.chat.submitted_for_test().map(|(text, _)| text),
        Some("prompt in tab two".to_string()),
        "finishing the compaction does not re-route the prompt"
    );
    f.chat.handle_key("\x1b1"); // Alt+1: tab 0
    let owner = f.chat.rendered_frame();
    assert!(
        !owner.contains("prompt in tab two"),
        "tab 0's transcript must not carry tab 1's prompt:\n{owner}"
    );
}

// Verifies: gh #726 (the brief's named row) - the same defect as the headline,
// stated as the acceptance criterion: the text never reaches the compacting
// tab's conversation, and the other tab keeps it.
#[test]
fn a_prompt_in_another_tab_does_not_join_a_compacting_tabs_conversation() {
    let mut f = Fixture::new(vec!["s1", "s2", "s3"]);
    f.start_compaction();
    f.chat.handle_key("\x14");
    type_line(&mut f.chat, "only in tab one");
    assert_eq!(
        f.chat.submitted_for_test().map(|(_, tab)| tab),
        Some(1),
        "the prompt's owner is tab 1"
    );
    f.finish_compaction(CompactOutcome::Failed(
        "COMPACTION-REFUSED-IN-TAB-0".to_string(),
    ));
    f.chat.handle_key("\x1b1");
    let owner = f.chat.rendered_frame();
    assert!(
        owner.contains("COMPACTION-REFUSED-IN-TAB-0"),
        "tab 0 carries its own compaction outcome:\n{owner}"
    );
    assert!(
        !owner.contains("only in tab one"),
        "tab 0 never receives the prompt typed in tab 1:\n{owner}"
    );
    f.chat.handle_key("\x1b2");
    let other = f.chat.rendered_frame();
    assert!(
        other.contains("only in tab one"),
        "tab 1's own transcript keeps it:\n{other}"
    );
}

// Verifies: gh #726 - a prompt typed in the compacting tab waits for it, both
// with nothing else running and while another tab's turn runs.
#[test]
fn a_prompt_typed_in_the_compacting_tab_waits_for_it() {
    let mut f = Fixture::new(vec!["s1", "s2", "s3"]);
    f.start_compaction();
    type_line(&mut f.chat, "wait for tab zero");
    assert_eq!(
        f.chat.submitted_for_test(),
        None,
        "nothing is submitted while the tab compacts"
    );
    assert!(
        f.chat
            .notice_log()
            .iter()
            .any(|line| line.contains("Queued message for after compaction")),
        "the dock says it is queued: {:?}",
        f.chat.notice_log()
    );
    f.finish_compaction(CompactOutcome::Summary("summary".to_string(), None));
    assert_eq!(
        f.chat.submitted_for_test(),
        Some(("wait for tab zero".to_string(), 0)),
        "after the compaction it runs in the tab that typed it"
    );

    // Same, while another tab's turn is running.
    let mut f = Fixture::new(vec!["s1", "s2", "s3"]);
    f.chat.handle_key("\x14"); // two tabs, active = 1
    f.chat.begin_turn_pub(lca_protocol::steer_queue()); // tab 1 runs
    f.chat.handle_key("\x1b1"); // tab 0 visible
    f.start_compaction();
    type_line(&mut f.chat, "wait with tab one running");
    assert_eq!(
        f.chat.submitted_for_test(),
        None,
        "tab 0's compaction parks its prompt even while tab 1 runs"
    );
    f.finish_compaction(CompactOutcome::Summary("summary".to_string(), None));
    assert!(
        f.chat
            .visible_pending_texts()
            .contains(&"wait with tab one running".to_string()),
        "after the compaction the prompt waits in tab 0's own queue: {:?}",
        f.chat.visible_pending_texts()
    );
}

// Verifies: gh #726 - closing a tab to the left of the compacting one leaves
// the compaction's outcome in the tab that started it.
#[test]
fn closing_a_tab_keeps_the_compaction_owner() {
    let mut f = Fixture::new(vec!["s1", "s2", "s3", "s4"]);
    f.chat.handle_key("\x14");
    f.chat.handle_key("\x14"); // three tabs
    assert_eq!(f.chat.tabs_len(), 3);
    f.chat.handle_key("\x1b2"); // tab 1 (the middle one) is visible
    f.start_compaction();
    f.chat.click_tab_close(0); // close tab 0, to the left
    assert_eq!(f.chat.tabs_len(), 2, "tab 0 closed");
    // Look at the other remaining tab while the compaction finishes.
    f.chat.handle_key("\x1b2");
    f.finish_compaction(CompactOutcome::Failed(
        "COMPACTION-FAILED-IN-THE-OWNER".to_string(),
    ));
    let other = f.chat.rendered_frame();
    assert!(
        !other.contains("COMPACTION-FAILED-IN-THE-OWNER"),
        "the neighbouring tab does not receive the outcome:\n{other}"
    );
    f.chat.handle_key("\x1b1");
    let owner = f.chat.rendered_frame();
    assert!(
        owner.contains("COMPACTION-FAILED-IN-THE-OWNER"),
        "the outcome lands in the tab that started it:\n{owner}"
    );
}

// Verifies: gh #726 - the owner is recorded when the compaction command runs,
// so a compacting tab refuses Ctrl+W, a background `×` and `/resume` with the
// documented texts and calls no host switch.
#[test]
fn a_compacting_tab_does_not_close_or_change_its_session() {
    let mut f = Fixture::new(vec!["s9"]);
    f.chat.handle_key("\x14"); // two tabs
    f.chat.handle_key("\x1b1"); // tab 0 visible
    f.start_compaction();

    f.chat.handle_key("\x17"); // Ctrl+W
    assert_eq!(
        f.chat.tabs_len(),
        2,
        "Ctrl+W leaves the compacting tab open"
    );
    assert!(
        f.chat
            .last_notice()
            .as_deref()
            .is_some_and(|line| line.contains("this tab is compacting; wait until it finishes")),
        "Ctrl+W names the compaction: {:?}",
        f.chat.last_notice()
    );

    f.chat.handle_key("\x1b2"); // tab 1 visible so the compacting tab is background
    f.chat.click_tab_close(0);
    assert_eq!(f.chat.tabs_len(), 2, "the × leaves the compacting tab open");
    assert!(
        f.chat
            .notice_log()
            .iter()
            .any(|line| line.contains("that tab is compacting; wait until it finishes")),
        "the × names the compaction: {:?}",
        f.chat.notice_log()
    );

    f.chat.handle_key("\x1b1"); // back to the compacting tab
    let before = f.switches.lock().unwrap_or_else(|p| p.into_inner()).len();
    type_line(&mut f.chat, "/resume");
    f.chat.handle_key("\r"); // choose s9
    assert_eq!(f.chat.tabs_len(), 2, "the tab stayed open");
    assert_eq!(
        f.switches.lock().unwrap_or_else(|p| p.into_inner()).len(),
        before,
        "no host switch ran from the compacting tab"
    );
    assert!(
        f.chat
            .last_notice()
            .as_deref()
            .is_some_and(|line| line.contains("this tab is compacting; wait until it finishes")),
        "the session change names the compaction: {:?}",
        f.chat.last_notice()
    );
}

// Verifies: gh #726 - a `/compact` queued behind a turn belongs to the tab it
// was typed in, even when another tab is visible as the turn ends, and the
// prompt behind it waits for `Done`.
#[test]
fn a_queued_compact_belongs_to_the_tab_it_was_typed_in() {
    let mut f = Fixture::new(vec!["s1", "s2", "s3"]);
    f.chat.handle_key("\x14"); // tab 1 exists
    f.chat.handle_key("\x1b1"); // tab 0 visible
    f.chat.begin_turn_pub(lca_protocol::steer_queue()); // tab 0 runs
    type_line(&mut f.chat, "/compact");
    type_line(&mut f.chat, "next after compact");
    assert_eq!(
        f.chat.visible_pending_len(),
        2,
        "both wait in tab 0's queue"
    );
    f.chat.handle_key("\x1b2"); // look at tab 1 as the turn ends
    f.chat.end_turn_for_test();
    assert_eq!(
        f.chat.submitted_for_test(),
        None,
        "the prompt behind /compact is not submitted before the compaction finishes"
    );
    f.finish_compaction(CompactOutcome::Failed("COMPACTED-IN-TAB-0".to_string()));
    f.chat.handle_key("\x1b1");
    let frame = f.chat.rendered_frame();
    assert!(
        frame.contains("COMPACTED-IN-TAB-0"),
        "the compaction's outcome belongs to tab 0, not the visible tab 1:\n{frame}"
    );
}
