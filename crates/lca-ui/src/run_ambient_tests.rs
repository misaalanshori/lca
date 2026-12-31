//! Gh #369 rows: the unified working condition (compaction + shell), the
//! compaction settle, the handoff badge re-emit, and the opt-in ambient
//! title/notification signals.
//!
//! Split from `run_tests.rs` for the 1,200-line ceiling (gate 11). Every
//! assertion is on raw emitted bytes where the contract is a terminal
//! sequence, and every ambient row checks privacy (no conversation text).

use super::*;
use crate::chat_pickers::ShellRun;
use crate::separator::CompactionReason;
use crate::state::{CompactOutcome, CompactState, DisplayTuning};
use lca_protocol::{StopReason, TurnOutcome, TurnStatus, Usage};
use lca_tui::engine::handoff::HandoffKind;
use lca_tui::engine::program_status::ProgramState;
use lca_tui::engine::terminal::FakeTerminal;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::tests::{chat, options, test_waker};

fn quiet_turns() -> TurnState {
    let (prompt_tx, prompt_rx) = std::sync::mpsc::sync_channel(4);
    let (_dialog_tx, dialog_rx) = std::sync::mpsc::sync_channel(4);
    TurnState::new(prompt_tx, prompt_rx, dialog_rx, test_waker())
}

/// A chat whose ambient settings and session id are set before construction
/// (the hooks are read at `Chat::new`/each tick).
fn ambient_chat(title_spinner: bool, notify: bool, session_id: &str) -> Chat {
    let mut opts = options();
    opts.workspace = std::path::PathBuf::from("/work/proj");
    let id = session_id.to_string();
    opts.hooks.current_session_id = Some(Arc::new(move || id.clone()));
    opts.hooks.display_tuning = Some(Arc::new(move || DisplayTuning {
        title_spinner,
        notify_on_complete: notify,
        ..DisplayTuning::default()
    }));
    Chat::new(opts, Arc::new(KeybindingsManager::new()))
}

/// A finished turn handle with the given outcome, so `reap` runs for real.
fn reap_with(
    chat: &mut Chat,
    turns: &mut TurnState,
    ok: bool,
    error: Option<&'static str>,
    error_class: Option<&'static str>,
) {
    let error = error.map(str::to_string);
    let error_class = error_class.map(str::to_string);
    let handle = std::thread::spawn(move || TurnOutcome {
        status: if ok {
            TurnStatus::Ok
        } else {
            TurnStatus::Error
        },
        stop_reason: if ok {
            StopReason::Stop
        } else {
            StopReason::Error
        },
        usage: Usage::default(),
        error,
        error_class,
    });
    for _ in 0..200 {
        if handle.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    turns.active = Some(handle);
    assert!(turns.reap(chat), "the finished turn reaps");
}

/// A `poll_compact` hook backed by a cell the row drives.
fn install_compact_hook(chat: &mut Chat) -> Arc<Mutex<CompactState>> {
    let state = Arc::new(Mutex::new(CompactState::Idle));
    let hook = state.clone();
    chat.world.options.hooks.poll_compact = Some(Arc::new(move || {
        let mut guard = hook.lock().unwrap_or_else(|p| p.into_inner());
        match guard.clone() {
            CompactState::Done(outcome) => {
                *guard = CompactState::Idle;
                CompactState::Done(outcome)
            }
            ongoing => ongoing,
        }
    }));
    state
}

// Verifies: gh #369 - a background `/compact` and an inline `!` shell run both
// report OSC 7501 `working` and arm `OSC 9;4;3`, then clear both on settle.
#[test]
fn compaction_and_shell_runs_report_working_and_drive_progress() {
    let mut turns = quiet_turns();
    let mut chat = chat();
    let mut term = FakeTerminal::new(80, 24);

    // ---- background compaction ----
    let state = install_compact_hook(&mut chat);
    *state.lock().unwrap_or_else(|p| p.into_inner()) =
        CompactState::Running(CompactionReason::Manual);
    assert!(turns.poll_compact(&mut chat), "the run starts");
    turns.sync_program_status(&chat, &mut term);
    let out = term.take_output();
    assert!(
        out.contains("\x1b]7501;state=working:app=lca\x1b\\"),
        "a running compaction badges working: {out:?}"
    );
    assert!(
        out.contains("\x1b]9;4;3\x07"),
        "and arms the taskbar progress: {out:?}"
    );
    assert!(term.progress());

    *state.lock().unwrap_or_else(|p| p.into_inner()) =
        CompactState::Done(CompactOutcome::Summary("summary".to_string(), None));
    assert!(turns.poll_compact(&mut chat), "the run finishes");
    turns.sync_program_status(&chat, &mut term);
    let out = term.take_output();
    assert!(
        out.contains("\x1b]7501;state=done:app=lca\x1b\\"),
        "a finished compaction settles done: {out:?}"
    );
    assert!(
        out.contains("\x1b]9;4;0\x07"),
        "and clears taskbar progress: {out:?}"
    );
    assert!(!term.progress());

    // ---- inline `!`/`!!` shell run ----
    let (_tx, rx) = std::sync::mpsc::channel();
    let tab = chat.tabs[0].id;
    chat.shell = Some(ShellRun {
        output: rx,
        cancel: Arc::new(|| {}),
        output_bytes: 0,
        command: "echo hi".to_string(),
        excluded: false,
        tab,
    });
    turns.sync_program_status(&chat, &mut term);
    let out = term.take_output();
    assert!(
        out.contains("\x1b]7501;state=working:app=lca\x1b\\"),
        "a shell run badges working: {out:?}"
    );
    assert!(
        out.contains("\x1b]9;4;3\x07") && term.progress(),
        "and arms taskbar progress: {out:?}"
    );

    chat.shell = None;
    turns.sync_program_status(&chat, &mut term);
    let out = term.take_output();
    assert!(
        out.contains("\x1b]7501;state=idle:app=lca\x1b\\") || out.contains("state=done"),
        "the shell settle leaves working: {out:?}"
    );
    assert!(
        out.contains("\x1b]9;4;0\x07") && !term.progress(),
        "and clears taskbar progress: {out:?}"
    );
}

// Verifies: gh #369 - a finished compaction settles the badge to done on a
// summary and error on a refusal, so the tab never stays stuck working.
#[test]
fn a_finished_compaction_settles_the_badge_to_done_or_error() {
    for (summary, expected_state) in [(true, "done"), (false, "error")] {
        let mut turns = quiet_turns();
        let mut chat = chat();
        let mut term = FakeTerminal::new(80, 24);
        let state = install_compact_hook(&mut chat);
        *state.lock().unwrap_or_else(|p| p.into_inner()) =
            CompactState::Running(CompactionReason::Manual);
        assert!(turns.poll_compact(&mut chat));
        turns.sync_program_status(&chat, &mut term);
        assert!(
            term.take_output().contains("state=working"),
            "the run is working before it settles"
        );

        *state.lock().unwrap_or_else(|p| p.into_inner()) = CompactState::Done(if summary {
            CompactOutcome::Summary("the summary".to_string(), None)
        } else {
            CompactOutcome::Failed("nothing was compacted: refused".to_string())
        });
        assert!(turns.poll_compact(&mut chat));
        turns.sync_program_status(&chat, &mut term);
        let out = term.take_output();
        assert!(
            out.contains(&format!("\x1b]7501;state={expected_state}:app=lca\x1b\\")),
            "the settle rests the badge {expected_state}: {out:?}"
        );
        assert!(out.contains("\x1b]9;4;0\x07"));
    }
}

// Verifies: gh #369 - a terminal handoff (`$EDITOR`) cleared the badge on
// stop; the cached badge state is forgotten so the next tick re-emits the
// live OSC 7501 state instead of thinking it already reported it.
#[test]
fn returning_from_external_editor_reemits_the_badge_state() {
    let mut turns = quiet_turns();
    let mut chat = chat();
    let mut term = FakeTerminal::new(80, 24);
    chat.turn_running = true;
    turns.sync_program_status(&chat, &mut term);
    assert!(
        term.take_output()
            .contains("\x1b]7501;state=working:app=lca\x1b\\"),
        "working is reported before the editor"
    );

    // `terminal.stop()` writes the clear badge.
    term.set_program_status(ProgramState::Clear);
    assert_eq!(term.take_output(), "\x1b]7501;state=clear\x1b\\");

    chat.note_handoff(HandoffKind::ExternalEditor);
    turns.apply_terminal_handoff(&mut chat);
    assert!(
        turns.program_status.is_none(),
        "the cached badge state is forgotten across the handoff"
    );
    turns.sync_program_status(&chat, &mut term);
    assert_eq!(
        term.take_output(),
        "\x1b]7501;state=working:app=lca\x1b\\",
        "the next tick re-emits the live badge state"
    );
}

// Verifies: gh #369 - the ambient title spinner and completion notification
// are off by default, land raw bytes when enabled (title advances on the
// existing 125 ms gated pulse, settles back to the idle title, notification
// picks OSC 777 on the fake), and never carry conversation or error text.
#[test]
fn ambient_title_and_notifications_default_off_and_carry_no_conversation_text() {
    // ---- default off: neither signal fires ----
    let mut chat = ambient_chat(false, false, "1792785800000-deadbeef");
    chat.say("SECRET-CONVERSATION-TEXT");
    let mut turns = quiet_turns();
    let mut term = FakeTerminal::new(80, 24);
    let t0 = Instant::now();
    chat.turn_running = true;
    turns.sync_program_status_at(&chat, &mut term, t0);
    let out = term.take_output();
    assert!(
        out.contains("lca — /work/proj — deadbeef"),
        "the idle title carries the short session id: {out:?}"
    );
    assert!(
        !out.contains("working…"),
        "off means the working title never replaces it: {out:?}"
    );
    assert!(
        !out.contains("]777;notify;") && !out.contains("]99;i=") && !out.contains("]9;lca:"),
        "no notification protocol bytes: {out:?}"
    );
    reap_with(&mut chat, &mut turns, true, None, None);
    turns.sync_program_status_at(&chat, &mut term, t0 + Duration::from_millis(250));
    let out = term.take_output();
    assert!(
        !out.contains("]777;notify;") && !out.contains("]99;i=") && !out.contains("]9;lca:"),
        "default off drops the completion notice: {out:?}"
    );

    // ---- enabled: animate the working title, freeze behind an overlay,
    // restore the idle title and notify on settle ----
    let mut chat = ambient_chat(true, true, "1792785800000-deadbeef");
    chat.say("SECRET-CONVERSATION-TEXT");
    let mut turns = quiet_turns();
    let mut term = FakeTerminal::new(80, 24);
    let t0 = Instant::now();
    chat.turn_running = true;
    turns.sync_program_status_at(&chat, &mut term, t0);
    let out = term.take_output();
    assert!(
        out.contains("\x1b]0;⠋ lca — /work/proj — working…\x07"),
        "the working title starts on the first pulse frame: {out:?}"
    );

    turns.sync_program_status_at(&chat, &mut term, t0 + Duration::from_millis(125));
    let out = term.take_output();
    assert!(
        out.contains("⠙ lca — /work/proj — working…"),
        "the next 125 ms pulse advances the braille frame: {out:?}"
    );

    // An overlay hides the surface behind it: the pulse freezes rather than
    // animating off screen (the animation budget's fail-closed rule).
    chat.world.overlays.set(crate::overlays::ExtensionModal);
    turns.sync_program_status_at(&chat, &mut term, t0 + Duration::from_millis(250));
    let out = term.take_output();
    assert!(
        !out.contains("working…"),
        "an overlaid surface does not advance the title spinner: {out:?}"
    );
    chat.world
        .overlays
        .clear::<crate::overlays::ExtensionModal>();

    reap_with(&mut chat, &mut turns, true, None, None);
    turns.sync_program_status_at(&chat, &mut term, t0 + Duration::from_millis(500));
    let out = term.take_output();
    assert!(
        out.contains("\x1b]0;lca — /work/proj — deadbeef\x07"),
        "settle restores the idle title with the short session id: {out:?}"
    );
    assert!(
        out.contains("\x1b]777;notify;lca;Turn finished — session deadbeef\x07"),
        "a completed turn emits the notification: {out:?}"
    );
    assert!(
        !out.contains("SECRET-CONVERSATION-TEXT"),
        "neither title nor notification carries conversation text: {out:?}"
    );

    // A provider auth failure maps to /login and never leaks its message.
    chat.turn_running = true;
    reap_with(
        &mut chat,
        &mut turns,
        false,
        Some("SECRET-PROVIDER-ERROR-BODY"),
        Some("auth"),
    );
    turns.sync_program_status_at(&chat, &mut term, t0 + Duration::from_millis(750));
    let out = term.take_output();
    assert!(
        out.contains("\x1b]777;notify;lca;Turn failed: run /login — session deadbeef\x07"),
        "auth failure maps to /login: {out:?}"
    );
    assert!(
        !out.contains("SECRET-PROVIDER-ERROR-BODY"),
        "the provider error text never reaches the notification: {out:?}"
    );
}

// Verifies: gh #388 - spinner frames configured to one static glyph show that
// glyph without mounting a timer; an empty list hides the glyph and runs zero
// animation timers while the border still says `Working`; OSC 9;4 progress
// honours `terminal.show_progress = false`.
#[test]
fn spinner_frames_can_be_static_or_empty_with_no_timer_and_progress_obeys_show_progress() {
    // Static one-glyph frame: readable, no timer.
    let mut opts = options();
    opts.hooks.display_tuning = Some(Arc::new(|| DisplayTuning {
        spinner_frames: "●".to_string(),
        show_progress: false,
        ..DisplayTuning::default()
    }));
    let mut static_chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    static_chat.tick();
    static_chat.begin_turn(Default::default());
    let static_frame = static_chat
        .sections(80)
        .1
        .iter()
        .map(|row| lca_tui::engine::text::strip_terminal_sequences(row))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        static_frame.contains("● Working"),
        "static glyph shows: {static_frame}"
    );
    assert_eq!(
        static_chat.separator.effect_ticks(),
        0,
        "no timer for one frame"
    );
    for _ in 0..12 {
        static_chat.tick();
    }
    assert_eq!(static_chat.separator.effect_ticks(), 0, "still no timer");

    // Empty frame list: no glyph, no timer, the state words survive.
    let mut opts = options();
    opts.hooks.display_tuning = Some(Arc::new(|| DisplayTuning {
        spinner_frames: String::new(),
        show_progress: false,
        ..DisplayTuning::default()
    }));
    let mut silent = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    silent.tick();
    silent.begin_turn(Default::default());
    let silent_frame = silent
        .sections(80)
        .1
        .iter()
        .map(|row| lca_tui::engine::text::strip_terminal_sequences(row))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        silent_frame.contains("Working"),
        "the state still reads: {silent_frame}"
    );
    assert!(
        !silent_frame.contains('⠋') && !silent_frame.contains('⠙'),
        "no spinner glyph: {silent_frame}"
    );
    assert_eq!(silent.separator.effect_ticks(), 0, "empty runs zero timers");
    for _ in 0..12 {
        silent.tick();
    }
    assert_eq!(silent.separator.effect_ticks(), 0, "still zero timers");

    // terminal.show_progress = false silences OSC 9;4 while working.
    let mut turns = quiet_turns();
    let mut term = FakeTerminal::new(80, 24);
    turns.sync_program_status(&silent, &mut term);
    let out = term.take_output();
    assert!(
        !term.progress(),
        "show_progress=false disarms the taskbar spinner"
    );
    assert!(
        !out.contains("\x1b]9;4;3"),
        "and emits no progress sequence: {out:?}"
    );

    // A retry countdown still repaints each second without a spinner timer.
    let barrier = std::sync::Arc::new(std::sync::Mutex::new(DisplayTuning {
        spinner_frames: String::new(),
        ..DisplayTuning::default()
    }));
    let hook = barrier.clone();
    let mut opts = options();
    opts.hooks.display_tuning = Some(Arc::new(move || {
        hook.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }));
    let mut retry = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    retry.tick();
    retry.on_turn_event(lca_protocol::TurnEvent::RetryScheduled {
        attempt: 1,
        max: 3,
        delay_ms: 2_000,
        error: "provider returned HTTP 429: slow down".to_string(),
    });
    assert_eq!(retry.separator.effect_ticks(), 0);
    let before = std::time::Instant::now();
    assert!(
        retry.separator.tick_at(
            before + Duration::from_millis(1_100),
            lca_tui::engine::effect::EffectGate::open(),
        ),
        "the countdown ticks without a spinner timer"
    );
    assert_eq!(retry.separator.effect_ticks(), 0);
}
