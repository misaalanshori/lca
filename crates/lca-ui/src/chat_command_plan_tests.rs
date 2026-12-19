//! Rows for a command's **ordered plan** (gh #123): the executor's stop rule, each
//! new effect reaching the seam it reuses, and the confirm gate.
//!
//! The frame-level rows live beside their surfaces (the notice, the editor, the
//! picker); these are about the executor itself, so they drive `Chat` directly and
//! assert the observable outcome rather than which branch ran.

use std::sync::Arc;

use lca_protocol::CommandEffect;

use crate::chat::Chat;
use crate::chat::tests_support::{chat, options};
use crate::state::Action;
use crate::state::CommandConfirm;

/// A chat whose "host" answers `/model` with `answer`, and whose plan under test is
/// fed straight to the executor.
fn chat_answering() -> Chat {
    chat()
}

/// A chat whose model command reports the id it was given, and records the call.
fn chat_recording_models(calls: Arc<std::sync::Mutex<Vec<String>>>) -> Chat {
    let mut opts = options();
    opts.slash_commands = vec!["/model".into()];
    opts.invoke_command = Arc::new(move |name, argument| {
        calls
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(format!("{name}:{argument}"));
        vec![CommandEffect::ShowWidget(format!("model now {argument}"))]
    });
    Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    )
}

/// Every notice line this chat has painted, oldest first.
fn notices(chat: &Chat) -> Vec<String> {
    chat.transcript.notices()
}

/// The text the chat is ready to submit, if any.
fn submitted(chat: &mut Chat) -> Option<String> {
    chat.take_submitted().map(|submitted| submitted.text)
}

// Verifies: gh #123 - **two effects apply, in order.** The order is observable
// because the second writes after the first, so a reversed or short-circuited
// executor produces different text.
#[test]
fn a_two_effect_command_applies_both_in_order() {
    let mut chat = chat_answering();
    let action = chat.run_command_effects(vec![
        CommandEffect::InsertText("first ".to_string()),
        CommandEffect::InsertText("second".to_string()),
    ]);
    assert_eq!(action, Action::Continue, "editor edits do not start a turn");
    assert_eq!(
        chat.editor.text(),
        "first second",
        "both applied, in the order given"
    );

    // Insert then submit: the submitted text is what the editor held.
    let mut chat = chat_answering();
    let action = chat.run_command_effects(vec![
        CommandEffect::InsertText("draft: ".to_string()),
        CommandEffect::SubmitPrompt("go".to_string()),
    ]);
    assert_eq!(action, Action::Submit);
    assert_eq!(
        submitted(&mut chat).as_deref(),
        Some("go"),
        "submit-prompt submits its own text, replacing the draft"
    );
    assert_eq!(chat.editor.text(), "", "and takes the buffer it submitted");
}

// Verifies: gh #123's stop rule - **`submit-prompt` and `send-message` end the
// plan**, because a turn is starting and the rest of the plan was written for a
// state that no longer exists.
#[test]
fn a_submitting_effect_stops_the_rest_of_the_plan() {
    let mut chat = chat_answering();
    let action = chat.run_command_effects(vec![
        CommandEffect::SendMessage("sent".to_string()),
        CommandEffect::ShowWidget("never".to_string()),
    ]);
    assert_eq!(action, Action::Submit);
    assert_eq!(submitted(&mut chat).as_deref(), Some("sent"));
    assert!(
        notices(&chat).iter().all(|notice| notice != "never"),
        "the effect after the submit never ran: {:?}",
        chat.transcript.notices()
    );
}

// Verifies: gh #123 - **`send-message` leaves the editor alone**, which is the one
// thing that distinguishes it from `submit-prompt`.
#[test]
fn send_message_submits_without_touching_the_editors_draft() {
    let mut chat = chat_answering();
    chat.editor.set_text("a draft the user is typing");
    let action = chat.run_command_effects(vec![CommandEffect::SendMessage(
        "from the command".to_string(),
    )]);
    assert_eq!(action, Action::Submit);
    assert_eq!(
        submitted(&mut chat).as_deref(),
        Some("from the command"),
        "the command's own text is what was sent"
    );
    let mut chat = chat_answering();
    chat.editor.set_text("a draft the user is typing");
    chat.run_command_effects(vec![CommandEffect::SendMessage("x".to_string())]);
    assert_eq!(
        chat.editor.text(),
        "a draft the user is typing",
        "and the draft is exactly where it was"
    );
}

// Verifies: gh #123 - **`confirm` parks the rest of the plan** and runs it only on
// yes. A decline stops the command and is not an error.
#[test]
fn a_declined_confirm_stops_the_plan_and_an_accepted_one_runs_it() {
    let plan = || {
        vec![
            CommandEffect::ShowWidget("before the gate".to_string()),
            CommandEffect::Confirm("deploy?".to_string()),
            CommandEffect::SendMessage("deployed".to_string()),
        ]
    };

    // Declined.
    let mut chat = chat_answering();
    assert_eq!(chat.run_command_effects(plan()), Action::Continue);
    assert!(
        notices(&chat).iter().any(|n| n == "before the gate"),
        "the effects before the gate ran: {:?}",
        chat.transcript.notices()
    );
    let prompt = chat
        .world
        .overlays
        .get::<CommandConfirm>()
        .expect("the gate is up");
    assert_eq!(prompt.prompt, "deploy?");
    assert_eq!(prompt.rest.len(), 1, "the rest of the plan is parked");
    // The user says no.
    chat.handle_key("n");
    assert!(
        !chat.world.overlays.has::<CommandConfirm>(),
        "the gate closed on the answer"
    );
    assert_eq!(submitted(&mut chat), None, "and nothing was sent");
    assert!(
        !notices(&chat).iter().any(|n| n == "deployed"),
        "the continuation never ran: {:?}",
        chat.transcript.notices()
    );

    // Accepted.
    let mut chat = chat_answering();
    chat.run_command_effects(plan());
    chat.handle_key("y");
    assert!(!chat.world.overlays.has::<CommandConfirm>());
    assert_eq!(
        submitted(&mut chat).as_deref(),
        Some("deployed"),
        "yes runs what the gate parked"
    );
}

// Verifies: gh #123 - **`switch-session` goes through the seam that already
// exists** (`SwitchSession`, the one `/resume` and `/tabs` use), not a second
// path: the hook is called with the id and the records it returns are replayed.
#[test]
fn switch_session_reuses_the_existing_seam() {
    let mut opts = options();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = seen.clone();
    opts.hooks.switch_session = Some(Arc::new(move |id: &str| {
        record
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(id.to_string());
        Some(Vec::new())
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.run_command_effects(vec![CommandEffect::SwitchSession("session-42".to_string())]);
    assert_eq!(
        seen.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
        ["session-42"],
        "the host's switch seam was called with the id"
    );
    assert!(
        chat.transcript
            .notices()
            .iter()
            .any(|notice| notice.contains("switched to session session-42")),
        "and the interface said what happened: {:?}",
        chat.transcript.notices()
    );
}

// Verifies: gh #123 - **`set-model` reuses `/model`** rather than opening a second
// path to the model cell: the invoker is asked for the built-in command, with the
// id as its argument, and its own effects are what run.
#[test]
fn set_model_reuses_the_model_command() {
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut chat = chat_recording_models(calls.clone());
    chat.run_command_effects(vec![CommandEffect::SetModel("beta".to_string())]);
    assert_eq!(
        calls.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
        ["model:beta"],
        "the built-in model command was asked, with the id"
    );
    assert!(
        notices(&chat)
            .iter()
            .any(|notice| notice == "model now beta"),
        "and its answer reached the reader: {:?}",
        chat.transcript.notices()
    );
}

// Verifies: gh #123's `none` member - **a no-op is stated, not omitted.** An empty
// plan and a plan of `none` both do nothing, and neither is an error.
#[test]
fn an_empty_plan_and_a_none_member_do_nothing() {
    let mut chat = chat_answering();
    assert_eq!(chat.run_command_effects(Vec::new()), Action::Continue);
    assert_eq!(
        chat.run_command_effects(vec![CommandEffect::None]),
        Action::Continue
    );
    assert!(
        chat.transcript.notices().is_empty(),
        "{:?}",
        chat.transcript.notices()
    );
    assert_eq!(submitted(&mut chat), None);
}

// Verifies: the plan is guest-authored data, so the executor has a ceiling. A guest
// that returns thousands of notices must not be able to paint thousands of lines
// from one keypress, and the stop is *said* rather than silent.
#[test]
fn a_plan_longer_than_the_ceiling_stops_with_a_notice() {
    let mut chat = chat_answering();
    let plan: Vec<CommandEffect> = (0..(crate::chat_ext_commands::MAX_EFFECTS + 5))
        .map(|index| CommandEffect::ShowWidget(format!("line {index}")))
        .collect();
    assert_eq!(chat.run_command_effects(plan), Action::Continue);
    assert_eq!(
        chat.transcript.notices().len(),
        crate::chat_ext_commands::MAX_EFFECTS + 1,
        "the ceiling's worth of effects, then the notice that says it stopped"
    );
    assert!(
        chat.transcript
            .notices()
            .last()
            .is_some_and(|notice| notice.contains("more than")),
        "{:?}",
        chat.transcript.notices()
    );
}

// Verifies: gh #123 - **the gate is painted**, not only held: the question is on
// screen with its two answers, and it is what the frame treats as a modal.
#[test]
fn the_gate_paints_as_a_modal() {
    let mut chat = chat_answering();
    chat.run_command_effects(vec![
        CommandEffect::Confirm("deploy?".to_string()),
        CommandEffect::SendMessage("deployed".to_string()),
    ]);
    let frame = chat.viewport(80, 24, 0);
    let text = frame.join("\n");
    assert!(text.contains("deploy?"), "the question paints:\n{text}");
    assert!(
        // Gh #407 §4.6: the keys are the frame's **legend**, in the same
        // `key action` compass the pickers use.
        text.contains("y yes · n no"),
        "with its answers:\n{text}"
    );
    assert!(
        chat.world.modal_active(),
        "and it is a modal, so the frame reserves it"
    );
}

// Verifies: gh #224 - a command declared dialog-capable runs off the interface
// thread (where `ui-dialogs` is allowed) and its plan lands through the poll;
// an ordinary extension command still runs synchronously under the loop-thread
// gate, exactly as gh #124 requires.
#[test]
fn a_dialog_capable_command_runs_off_the_loop_thread_and_its_plan_lands() {
    let mut opts = options();
    opts.slash_commands = vec!["/inspect".to_string(), "/sync".to_string()];
    opts.dialog_commands = vec!["inspect".to_string()];
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = seen.clone();
    opts.invoke_command = Arc::new(move |name, _argument| {
        record
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((name.to_string(), lca_tools::dialogs_forbidden()));
        vec![CommandEffect::ShowWidget(format!("ran {name}"))]
    });
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );

    // The ordinary command: synchronous, and the gate is shut on its thread.
    assert_eq!(chat.dispatch_command("/sync"), Action::Continue);
    assert_eq!(
        seen.lock().unwrap_or_else(|p| p.into_inner()).as_slice(),
        &[("sync".to_string(), true)],
        "a sync command runs under the loop-thread gate"
    );
    assert_eq!(chat.last_notice().as_deref(), Some("ran sync"));

    // The dialog-capable command: async, and the guest thread may ask.
    assert_eq!(chat.dispatch_command("/inspect"), Action::Continue);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !chat.poll_dialog_command() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(chat.last_notice().as_deref(), Some("ran inspect"));
    let calls = seen.lock().unwrap_or_else(|p| p.into_inner());
    assert_eq!(
        calls.last(),
        Some(&("inspect".to_string(), false)),
        "the dialog-capable command ran off the loop thread: {calls:?}"
    );
}
