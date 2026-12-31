//! The execute-choice's interface rows (gh #409 §4.1 slice 3): when the
//! dialog is offered, what each of the four answers does, and the record a
//! resumed session reads.
//!
//! These drive the real event fold, the real key router, the real overlay
//! table and the real footery composition. The phase vocabulary's own rows live
//! in `lca-protocol`'s `plan` module; the read-only guard's effect on a turn is
//! `lca-core`'s.

use super::options;
use crate::chat::Chat;
use crate::state::Action;
use lca_protocol::plan::{PlanChoice, PlanModeChange, PlanPhase};
use lca_tui::engine::text::strip_terminal_sequences;
use std::sync::Arc;

/// What a plan-mode session's persist hook was asked to record.
type Recorded = Arc<std::sync::Mutex<Vec<PlanModeChange>>>;

fn recorded() -> Recorded {
    Arc::new(std::sync::Mutex::new(Vec::new()))
}

fn changes(sink: &Recorded) -> Vec<PlanModeChange> {
    sink.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// A plain chat (SGR-free text assertions) that records every plan-mode change.
fn chat_recording(sink: Recorded) -> Chat {
    let mut opts = options();
    opts.plain = true;
    opts.hooks.persist_plan_mode = Some(Arc::new(move |change| {
        sink.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(change);
        Ok(())
    }));
    Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    )
}

fn plan_chat() -> Chat {
    chat_recording(recorded())
}

/// The frame a reader sees, as text.
fn painted(chat: &mut Chat) -> String {
    strip_terminal_sequences(&chat.viewport(100, 30, 0).join("\n"))
}

/// Feed one assistant turn that ends cleanly: the plan, then the stop. This is
/// the exact path the live loop uses (`MessageStarted`/`TextDelta`/
/// `MessageEnded`, then `TurnEnded`).
fn run_plan_turn(chat: &mut Chat, text: &str) {
    chat.on_turn_event(lca_protocol::TurnEvent::MessageStarted { role: "assistant" });
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta(text.to_string()));
    chat.on_turn_event(lca_protocol::TurnEvent::MessageEnded { role: "assistant" });
    chat.on_turn_event(lca_protocol::TurnEvent::TurnEnded {
        status: lca_protocol::TurnStatus::Ok,
        stop_reason: lca_protocol::StopReason::Stop,
    });
}

const THREE_STEPS: &str = "Plan:\n1. Inspect the repository\n2. Change the file\n3. Run the check";

/// A chat that is planning, has a plan, and has just been offered the choice.
fn offered() -> Chat {
    let mut chat = plan_chat();
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);
    assert!(
        chat.world
            .overlays
            .has::<crate::chat_plan_choice::PlanChoicePicker>(),
        "the fixture's premise: the dialog is offered"
    );
    chat
}

// Verifies: gh #409 slice 3 - the dialog is offered when it means something,
// paints all four answers in the user's words, and is the surface on top for
// the key path and the pointer alike.
#[test]
fn the_execute_choice_offers_four_answers_when_a_plan_exists() {
    let mut chat = offered();
    assert_eq!(
        chat.top_overlay(),
        Some(crate::overlays::OverlayKind::PlanChoice),
        "the choice is the surface in charge"
    );
    let frame = painted(&mut chat);
    for choice in PlanChoice::ALL {
        assert!(
            frame.contains(choice.label()),
            "the dialog paints `{}`:\n{frame}",
            choice.label()
        );
    }
    assert!(
        frame.contains("Plan ready. What next?"),
        "and it asks the question:\n{frame}"
    );
}

// Verifies: gh #409 slice 3 - **the choice is only offered when it means
// something**: not before a plan parses, not while the read-only mode is off,
// and not after a turn that did not end cleanly.
#[test]
fn no_choice_is_offered_without_a_plan() {
    // Planning, but no plan yet.
    let mut chat = plan_chat();
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, "I am still reading the code");
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_plan_choice::PlanChoicePicker>(),
        "no plan, no question"
    );

    // A plan exists, but the mode is off. The real toggle also closes the
    // dialog it had opened - a question about a plan nobody tracks is noise.
    let mut chat = plan_chat();
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);
    assert!(chat.dispatch_command("/plan") == Action::Continue);
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_plan_choice::PlanChoicePicker>(),
        "turning the mode off closes the choice"
    );
    run_plan_turn(&mut chat, "nothing new");
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_plan_choice::PlanChoicePicker>(),
        "the read-only mode is off, so there is nothing to choose"
    );

    // A cancelled turn with a plan on screen: not a clean stop, no question.
    let mut chat = plan_chat();
    chat.world.options.hooks.plan_mode.set_enabled(true);
    chat.on_turn_event(lca_protocol::TurnEvent::MessageStarted { role: "assistant" });
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta(THREE_STEPS.to_string()));
    chat.on_turn_event(lca_protocol::TurnEvent::MessageEnded { role: "assistant" });
    chat.on_turn_event(lca_protocol::TurnEvent::TurnEnded {
        status: lca_protocol::TurnStatus::Ok,
        stop_reason: lca_protocol::StopReason::Cancelled,
    });
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_plan_choice::PlanChoicePicker>(),
        "a cancelled turn does not ask what to execute"
    );
}

// Verifies: gh #409 slice 3 + gh #462/#635 - a **background** tab's turn ending
// must not take the visible tab's keyboard.
#[test]
fn a_background_tabs_turn_end_does_not_take_the_keyboard() {
    let mut chat = plan_chat();
    chat.world.options.hooks.plan_mode.set_enabled(true);
    chat.world.options.hooks.new_session = Some(Arc::new(|| Some("session-b".to_string())));
    chat.world.options.hooks.switch_session = Some(Arc::new(|_id: &str| {
        Some(Vec::<lca_protocol::Record>::new())
    }));
    chat.open_tab();
    assert_eq!(chat.active_tab, 1);
    // The turn belongs to tab 0, while tab 1 is on screen.
    chat.turn_tab = Some(chat.tabs[0].id);
    run_plan_turn(&mut chat, THREE_STEPS);
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_plan_choice::PlanChoicePicker>(),
        "a background turn's plan does not open a dialog over another tab"
    );
}

// Verifies: gh #409 slice 3 - `track progress` leaves the read-only phase,
// keeps the plan and the HUD, shows `[plan: n/m]`, and starts the execution
// turn with a prompt that names the steps and the marker.
#[test]
fn track_progress_leaves_plan_mode_and_keeps_the_hud() {
    let sink = recorded();
    let mut chat = chat_recording(sink.clone());
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);

    assert_eq!(chat.handle_key("\r"), Action::Submit, "row 0 executes");
    let snapshot = chat.world.options.hooks.plan_mode.snapshot();
    assert_eq!(snapshot.phase, PlanPhase::Executing);
    assert!(!snapshot.enabled(), "the read-only guard is off");
    assert_eq!(snapshot.plan.as_ref().map(|p| p.steps.len()), Some(3));
    assert_eq!(
        changes(&sink).last(),
        Some(&PlanModeChange::Choice(PlanChoice::Track)),
        "the answer is recorded"
    );

    let submitted = chat.take_submitted().expect("the execution turn starts");
    assert!(
        submitted.text.contains("Execute the plan"),
        "{}",
        submitted.text
    );
    assert!(
        submitted.text.contains("2. Change the file"),
        "the remaining steps keep their plan numbers: {}",
        submitted.text
    );
    assert!(
        submitted
            .text
            .contains("Start with step 1: Inspect the repository"),
        "the first remaining step is named: {}",
        submitted.text
    );
    assert!(
        submitted.text.contains("[DONE:n]"),
        "the marker rule travels with the prompt: {}",
        submitted.text
    );

    // The badge and the HUD are still there, and the HUD is still the tracker.
    let frame = strip_terminal_sequences(&chat.footer_lines(80).join("\n"));
    assert!(frame.contains("[plan: 0/3]"), "the badge tracks: {frame}");
    let hud = painted(&mut chat);
    assert!(
        hud.contains("• Inspect the repository"),
        "the HUD stays: {hud}"
    );
    chat.on_turn_event(lca_protocol::TurnEvent::MessageStarted { role: "assistant" });
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta(
        "step one [DONE:1]".to_string(),
    ));
    chat.on_turn_event(lca_protocol::TurnEvent::MessageEnded { role: "assistant" });
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot().progress(),
        Some((1, 3)),
        "executing still folds markers"
    );
}

// Verifies: gh #409 slice 3 - `clear context first` runs the **existing**
// compaction path, keeps the plan (so the HUD still renders and the badge still
// counts), and submits the execution prompt only after the compaction ends.
#[test]
fn clear_context_first_keeps_the_plan_across_compaction() {
    use crate::state::{CompactPoll, CompactState};
    let sink = recorded();
    let mut opts = options();
    opts.plain = true;
    opts.hooks.persist_plan_mode = Some(Arc::new({
        let sink = sink.clone();
        move |change| {
            sink.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(change);
            Ok(())
        }
    }));
    let commands = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
    let seen = commands.clone();
    opts.invoke_command = Arc::new(move |name, argument| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((name.to_string(), argument.to_string()));
        vec![lca_protocol::CommandEffect::None]
    });
    let state = Arc::new(std::sync::Mutex::new(CompactState::Idle));
    let slot = state.clone();
    opts.hooks.poll_compact = Some(Arc::new(move || {
        let mut guard = slot.lock().unwrap_or_else(|p| p.into_inner());
        match guard.clone() {
            CompactState::Done(outcome) => {
                *guard = CompactState::Idle;
                CompactState::Done(outcome)
            }
            ongoing => ongoing,
        }
    }) as CompactPoll);
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);

    // Row 1: clear context first, then execute.
    assert_eq!(chat.handle_key("\x1b[B"), Action::Continue);
    assert_eq!(chat.handle_key("\r"), Action::Continue, "no turn yet");
    assert_eq!(
        *commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        vec![("compact".to_string(), String::new())],
        "the existing compaction command is what ran"
    );
    assert!(chat.take_submitted().is_none(), "nothing submitted yet");
    let snapshot = chat.world.options.hooks.plan_mode.snapshot();
    assert_eq!(snapshot.phase, PlanPhase::Executing);
    assert_eq!(snapshot.choice, Some(PlanChoice::Clear));
    assert_eq!(snapshot.progress(), Some((0, 3)), "the plan survives");
    assert_eq!(
        changes(&sink).last(),
        Some(&PlanModeChange::Choice(PlanChoice::Clear))
    );
    let hud = painted(&mut chat);
    assert!(
        hud.contains("• Inspect the repository"),
        "the HUD still renders while the compaction runs:\n{hud}"
    );

    // The compaction ends (the host's poll hands over `Done`): the queued
    // prompt becomes the execution turn, and the plan is still tracked.
    *state.lock().unwrap_or_else(|p| p.into_inner()) = CompactState::Done(
        crate::state::CompactOutcome::Summary("the summary".to_string(), None),
    );
    assert!(chat.poll_compact(), "the end is a repaint");
    let submitted = chat.take_submitted().expect("the execution turn starts");
    assert!(
        submitted.text.contains("Execute the plan"),
        "{}",
        submitted.text
    );
    let snapshot = chat.world.options.hooks.plan_mode.snapshot();
    assert_eq!(snapshot.phase, PlanPhase::Executing);
    assert_eq!(
        snapshot.progress(),
        Some((0, 3)),
        "compaction kept the plan"
    );
    let frame = strip_terminal_sequences(&chat.footer_lines(80).join("\n"));
    assert!(
        frame.contains("[plan: 0/3]"),
        "the badge still counts after compaction: {frame}"
    );
}

// Verifies: gh #409 slice 3 - `stay` keeps the next turn read-only: the phase
// is still planning, nothing is submitted, and the record says `stay`.
#[test]
fn stay_keeps_the_next_turn_read_only() {
    let sink = recorded();
    let mut chat = chat_recording(sink.clone());
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);
    assert_eq!(chat.handle_key("\x1b[B"), Action::Continue);
    assert_eq!(chat.handle_key("\x1b[B"), Action::Continue);
    assert_eq!(chat.handle_key("\r"), Action::Continue, "stay runs nothing");
    assert!(chat.take_submitted().is_none());
    let snapshot = chat.world.options.hooks.plan_mode.snapshot();
    assert_eq!(snapshot.phase, PlanPhase::Planning);
    assert!(
        snapshot.enabled(),
        "the read-only guard is still on - what the turn config reads"
    );
    assert_eq!(snapshot.progress(), Some((0, 3)));
    assert_eq!(
        changes(&sink).last(),
        Some(&PlanModeChange::Choice(PlanChoice::Stay))
    );
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_plan_choice::PlanChoicePicker>(),
        "the dialog closes"
    );
    // And the plan is still offered next turn, because `stay` is a pause.
    run_plan_turn(&mut chat, "no new plan");
    assert!(
        chat.world
            .overlays
            .has::<crate::chat_plan_choice::PlanChoicePicker>(),
        "the next clean turn asks again"
    );
}

// Verifies: gh #409 slice 3 + gh #397's draft rule - `refine` hands the editor
// back with the plan visible and submits nothing; a draft survives untouched.
#[test]
fn refine_returns_the_editor_with_the_plan_and_submits_nothing() {
    let sink = recorded();
    let mut chat = chat_recording(sink.clone());
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);
    chat.editor.set_text("half-typed refinement");
    for _ in 0..3 {
        assert_eq!(chat.handle_key("\x1b[B"), Action::Continue);
    }
    assert_eq!(
        chat.handle_key("\r"),
        Action::Continue,
        "refine runs nothing"
    );
    assert!(chat.take_submitted().is_none(), "never auto-submit");
    assert_eq!(
        chat.editor.text(),
        "half-typed refinement",
        "the draft is the user's"
    );
    let snapshot = chat.world.options.hooks.plan_mode.snapshot();
    assert_eq!(snapshot.phase, PlanPhase::Planning);
    assert!(snapshot.enabled());
    assert_eq!(
        changes(&sink).last(),
        Some(&PlanModeChange::Choice(PlanChoice::Refine))
    );
    let hud = painted(&mut chat);
    assert!(
        hud.contains("○ Run the check"),
        "the plan is still visible:\n{hud}"
    );
}

// Verifies: gh #409 slice 3's rule 4 - **a dismissed dialog is `stay`**, not
// "execute with the defaults", and it is recorded as one.
#[test]
fn a_dismissed_choice_is_stay() {
    let sink = recorded();
    let mut chat = chat_recording(sink.clone());
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);
    assert_eq!(chat.handle_key("\x1b"), Action::Continue);
    assert!(
        !chat
            .world
            .overlays
            .has::<crate::chat_plan_choice::PlanChoicePicker>(),
        "escape closes it"
    );
    assert!(chat.take_submitted().is_none(), "and executes nothing");
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot().phase,
        PlanPhase::Planning
    );
    assert_eq!(
        changes(&sink).last(),
        Some(&PlanModeChange::Choice(PlanChoice::Stay)),
        "the dismissal is recorded as the safe answer"
    );
}

// Verifies: gh #409 slice 3's rule 3 - the answer is an append-only record, and
// a resumed session restores the phase **and** which answer was chosen.
#[test]
fn the_choice_is_recorded_for_a_resumed_session() {
    let sink = recorded();
    let mut chat = chat_recording(sink.clone());
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);
    assert_eq!(chat.handle_key("\r"), Action::Submit);

    // The records the host would write: the toggle, the plan's assistant
    // message, then the choice - in that order, as the log appends them.
    let data = |change: PlanModeChange, id: &str| lca_protocol::Record::Custom {
        v: lca_protocol::FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        custom_type: lca_protocol::plan::PLAN_MODE_RECORD.to_string(),
        data: change.record_data(),
    };
    let records = vec![
        data(PlanModeChange::Toggle(true), "m1"),
        lca_protocol::Record::Assistant {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: "a1".to_string(),
            parent: None,
            content: vec![lca_protocol::ContentBlock::Text {
                text: THREE_STEPS.to_string(),
            }],
            reasoning: None,
            reasoning_signature: None,
            provider_thinking_level: None,
            model: None,
            provider: None,
            usage: None,
        },
        data(
            *changes(&sink).last().expect("the choice was recorded"),
            "m2",
        ),
    ];
    let restored = lca_protocol::plan::snapshot_from_records(&records);
    assert_eq!(restored.phase, PlanPhase::Executing);
    assert_eq!(restored.choice, Some(PlanChoice::Track));
    assert_eq!(restored.progress(), Some((0, 3)));

    // A fresh chat that restores it paints the same HUD and badge.
    let mut resumed = plan_chat();
    resumed.world.options.hooks.plan_mode.restore(restored);
    let frame = strip_terminal_sequences(&resumed.footer_lines(80).join("\n"));
    assert!(frame.contains("[plan: 0/3]"), "{frame}");
    let hud = painted(&mut resumed);
    assert!(hud.contains("• Inspect the repository"), "{hud}");
}

// Verifies: gh #409 slice 1's record rule, applied to the choice - a session
// that cannot record the answer must not move the mode, or a resume would
// disagree with the badge.
#[test]
fn a_choice_the_log_refused_does_not_move_the_mode() {
    let mut chat = plan_chat();
    chat.world.options.hooks.persist_plan_mode = Some(Arc::new(|_| Err("disk full".to_string())));
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);
    assert_eq!(chat.handle_key("\r"), Action::Continue);
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot().phase,
        PlanPhase::Planning,
        "the mode did not move"
    );
    assert!(chat.take_submitted().is_none(), "and nothing executed");
    assert!(
        chat.transcript
            .notices()
            .iter()
            .any(|line| line.contains("disk full")),
        "the refusal is said: {:?}",
        chat.transcript.notices()
    );
}

// Verifies: gh #409 slice 3 - the execution prompt is one derivation: remaining
// steps keep their plan numbers, the first remaining step is named, and there
// is no prompt when nothing is left.
#[test]
fn the_execution_prompt_numbers_the_remaining_steps() {
    let plan = lca_protocol::plan::PlanSnapshot {
        phase: PlanPhase::Executing,
        plan: Some(Arc::new(lca_protocol::plan::Plan {
            steps: vec![
                lca_protocol::plan::PlanStep {
                    text: "read".to_string(),
                    done: true,
                },
                lca_protocol::plan::PlanStep {
                    text: "edit".to_string(),
                    done: false,
                },
                lca_protocol::plan::PlanStep {
                    text: "test".to_string(),
                    done: false,
                },
            ],
        })),
        choice: Some(PlanChoice::Track),
    };
    let prompt = crate::chat_plan_choice::execution_prompt(&plan).expect("a prompt");
    assert!(
        prompt.contains("2. edit") && prompt.contains("3. test"),
        "{prompt}"
    );
    assert!(
        !prompt.contains("1. read"),
        "done steps are not re-issued: {prompt}"
    );
    assert!(prompt.contains("Start with step 2: edit"), "{prompt}");
    assert!(prompt.contains("[DONE:n]"), "{prompt}");

    let done = lca_protocol::plan::PlanSnapshot {
        phase: PlanPhase::Executing,
        plan: Some(Arc::new(lca_protocol::plan::Plan {
            steps: vec![lca_protocol::plan::PlanStep {
                text: "read".to_string(),
                done: true,
            }],
        })),
        choice: Some(PlanChoice::Track),
    };
    assert_eq!(crate::chat_plan_choice::execution_prompt(&done), None);
    assert_eq!(
        crate::chat_plan_choice::execution_prompt(&lca_protocol::plan::PlanSnapshot::default()),
        None
    );
}

// Verifies: gh #409 slice 3 - the toggle is the way out of **executing** too:
// `/plan` pressed while a plan is being tracked stops the tracking, clears the
// plan, and says so (the badge and HUD go with it), instead of silently
// re-entering the read-only phase with a stale plan.
#[test]
fn the_toggle_stops_tracking_from_the_executing_phase() {
    let sink = recorded();
    let mut chat = chat_recording(sink.clone());
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);
    assert_eq!(chat.handle_key("\r"), Action::Submit, "track progress");
    assert_eq!(
        chat.world.options.hooks.plan_mode.snapshot().phase,
        PlanPhase::Executing
    );

    assert_eq!(chat.dispatch_command("/plan"), Action::Continue);
    let snapshot = chat.world.options.hooks.plan_mode.snapshot();
    assert_eq!(snapshot.phase, PlanPhase::Off);
    assert!(snapshot.plan.is_none(), "the tracker's plan is cleared");
    assert_eq!(snapshot.badge(), None);
    assert_eq!(
        changes(&sink).last(),
        Some(&PlanModeChange::Toggle(false)),
        "the toggle is what was recorded"
    );
    assert!(
        chat.transcript
            .notices()
            .iter()
            .any(|line| line.contains("plan tracking off")),
        "the notice names what stopped: {:?}",
        chat.transcript.notices()
    );
    let frame = strip_terminal_sequences(&chat.footer_lines(80).join("\n"));
    assert!(!frame.contains("[plan:"), "no badge after it: {frame}");
    let hud = painted(&mut chat);
    assert!(
        !hud.contains("• Change the file"),
        "no HUD after it:\n{hud}"
    );
}

// Verifies: gh #45 - a vetoed `clear context first` compaction does not start
// the execution turn; the plan returns to planning and the refusal text is
// shown.
#[test]
fn a_plan_clear_after_a_compaction_veto_does_not_start_the_plan() {
    use crate::state::{CompactOutcome, CompactPoll, CompactState};
    let mut opts = options();
    opts.plain = true;
    let commands = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
    let seen = commands.clone();
    opts.invoke_command = Arc::new(move |name, argument| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((name.to_string(), argument.to_string()));
        vec![lca_protocol::CommandEffect::None]
    });
    let state = Arc::new(std::sync::Mutex::new(CompactState::Idle));
    let slot = state.clone();
    opts.hooks.poll_compact = Some(Arc::new(move || {
        let mut guard = slot.lock().unwrap_or_else(|p| p.into_inner());
        match guard.clone() {
            CompactState::Done(outcome) => {
                *guard = CompactState::Idle;
                CompactState::Done(outcome)
            }
            ongoing => ongoing,
        }
    }) as CompactPoll);
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.world.options.hooks.plan_mode.set_enabled(true);
    run_plan_turn(&mut chat, THREE_STEPS);
    // The clear choice is row 1.
    assert_eq!(chat.handle_key("\x1b[B"), Action::Continue);
    assert_eq!(chat.handle_key("\r"), Action::Continue, "no turn yet");
    assert!(
        chat.take_submitted().is_none(),
        "nothing submitted while compacting"
    );
    *state.lock().unwrap_or_else(|p| p.into_inner()) = CompactState::Done(CompactOutcome::Failed(
        "nothing was compacted: compaction vetoed: not now".to_string(),
    ));
    assert!(chat.poll_compact(), "the failure is a repaint");
    assert!(
        chat.take_submitted().is_none(),
        "a vetoed compaction does not start the plan"
    );
    let snapshot = chat.world.options.hooks.plan_mode.snapshot();
    assert_eq!(
        snapshot.phase,
        PlanPhase::Planning,
        "the plan returns to planning"
    );
    assert_eq!(snapshot.plan.as_ref().map(|p| p.steps.len()), Some(3));
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("compaction vetoed: not now")),
        "the deduction names why: {:?}",
        chat.last_notice()
    );
}
