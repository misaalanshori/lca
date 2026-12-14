//! The launch gate's rows (gh #636 §2): trust is answered before anything else
//! opens, and the launch's own asks wait behind the answer.
//!
//! Each row builds the `Chat` a launch would build and then performs the *next
//! step of the sequence*, because the defect these replace lived in that step:
//! two pickers raised at once by two call sites, each of which looked correct.

use super::*;
use crate::chat::tests_support::options;
use crate::chat_pickers::{ModelPicker, TrustPicker};
use crate::resume::ResumePicker;
use crate::state::TrustChoice;
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::text::strip_terminal_sequences;
use std::sync::{Arc, Mutex};

/// What a host's `trust_apply` hook was asked, and what it said.
///
/// The hook is the one place a trust answer reaches the outside world, so a row
/// that asserts "the folder was not trusted" reads it rather than the picker's
/// state: the picker closing proves nothing about what was written.
fn recorded_trust() -> (Arc<Mutex<Vec<TrustChoice>>>, crate::state::TrustApply) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let apply = Arc::new(move |choice: TrustChoice| {
        sink.lock().unwrap_or_else(|p| p.into_inner()).push(choice);
        format!("trust answer recorded: {choice:?}")
    });
    (seen, apply)
}

/// A launch in an untrusted folder that also asked for `-r`.
fn untrusted_launch_with_resume(with_resume: bool) -> (Chat, Arc<Mutex<Vec<TrustChoice>>>) {
    let (seen, apply) = recorded_trust();
    let mut opts = options();
    opts.hooks.trust_needed = Some(Arc::new(|| true));
    opts.hooks.trust_apply = Some(apply);
    opts.hooks.session_list = Some(Arc::new(|_: crate::resume::ResumeScope| {
        vec![crate::resume::SessionEntry {
            id: "s1".into(),
            title: "a previous session".into(),
            messages: 4,
            age: "now".into(),
            labels: Vec::new(),
            modified_ms: 1,
            parent: None,
            project: None,
        }]
    }));
    opts.open_resume_picker = with_resume;
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    // What `run` does next, in the same order it does it.
    if chat.world.options.open_resume_picker {
        chat.open_resume_picker_or_defer();
    }
    (chat, seen)
}

fn painted(chat: &mut Chat) -> String {
    strip_terminal_sequences(&chat.viewport(100, 30, 0).join("\n"))
}

/// Verifies: gh #636 §2 - `lca -r` in an untrusted folder shows the trust
/// question and nothing else, and the keys reach the surface that is painted.
///
/// The pre-fix launch raised both pickers; the paint chain drew the session list
/// while the key chain reached the trust picker, so what a reader saw and what
/// their keystrokes did were different questions. Here both are the trust one.
#[test]
fn lca_r_in_an_untrusted_folder_shows_trust_before_any_session_list() {
    let (mut chat, seen) = untrusted_launch_with_resume(true);

    assert!(
        chat.world.overlays.has::<TrustPicker>(),
        "the trust question is asked"
    );
    assert!(
        !chat.world.overlays.has::<ResumePicker>(),
        "and the session list is not raised behind it"
    );
    assert_eq!(
        chat.top_overlay(),
        Some(crate::overlays::OverlayKind::Trust),
        "the pointer and the paint agree on whose question this is"
    );
    let frame = painted(&mut chat);
    assert!(
        frame.contains("Trust this project folder?"),
        "the question is what the reader sees:\n{frame}"
    );
    // Gh #407 §4.4: the question names both consequences of the answer, so the
    // command half and the resource half are decided with the reader informed.
    // Found by the pi side-by-side, whose prompt names what trusting unlocks.
    assert!(
        frame.contains("run in-workspace commands without a prompt")
            && frame.contains("loads the project's memory, skills and extensions"),
        "the body says what trust actually unlocks:\n{frame}"
    );
    assert!(
        !frame.contains("a previous session"),
        "and no session row is painted under it:\n{frame}"
    );

    // Keys too: `k` walks the trust rows, so the selection moves while the
    // session list does not open. Nothing has been answered yet.
    let before = chat
        .world
        .overlays
        .get::<TrustPicker>()
        .expect("open")
        .selected;
    chat.handle_key("k");
    assert_eq!(
        chat.world
            .overlays
            .get::<TrustPicker>()
            .expect("still open")
            .selected,
        before - 1,
        "the keystroke belongs to the trust picker"
    );
    assert!(seen.lock().unwrap_or_else(|p| p.into_inner()).is_empty());
}

/// Verifies: gh #636 §2 - the exact race. Pressing the key that opens a
/// session must not answer the trust question, and must not persist trust.
///
/// The startup prompt opens on **do not trust (this session only)**, so the key
/// a reader presses to get past an unexpected prompt (`Enter`) writes nothing,
/// neither a durable trust nor a session one. The hook is the receipt: the
/// pre-fix build asked it for `Persist(true)`.
#[test]
fn pressing_enter_to_resume_does_not_trust_the_folder() {
    let (mut chat, seen) = untrusted_launch_with_resume(true);

    chat.handle_key("\r");

    let answers = seen.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert_eq!(
        answers,
        vec![TrustChoice::Session(false)],
        "Enter answers the question it was shown, and answers it safely"
    );
    assert!(
        !chat.world.overlays.has::<ResumePicker>(),
        "and the refused folder's session list does not open"
    );
    assert!(
        !chat.startup.is_awaiting(),
        "the question is answered, so the launch is not stuck behind it"
    );
}

/// Verifies: gh #636 §2 - the deferred resume runs once trust is answered, and
/// the answer that opens it is the *session* one, so nothing is persisted.
#[test]
fn a_deferred_resume_opens_after_trust_is_answered() {
    let (mut chat, seen) = untrusted_launch_with_resume(true);

    // The startup default is row 3; two `k`s walk up to row 1, "Trust this
    // project (this session only)".
    chat.handle_key("k");
    chat.handle_key("k");
    chat.handle_key("\r");

    assert_eq!(
        seen.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        vec![TrustChoice::Session(true)],
        "the session-only answer, so no decision is written to the trust file"
    );
    assert!(
        chat.world.overlays.has::<ResumePicker>(),
        "the launch's `-r` opens now that the question is answered"
    );
    let frame = painted(&mut chat);
    assert!(
        frame.contains("a previous session"),
        "and it is the list the user asked for:\n{frame}"
    );
}

/// Verifies: gh #636 §2 - "do not trust" leaves the session unopened and says
/// how to get it, rather than dropping the launch's `-r` silently.
#[test]
fn answering_do_not_trust_leaves_the_session_unopened_and_says_why() {
    let (mut chat, seen) = untrusted_launch_with_resume(true);

    // Row 3: do not trust, remember nothing (the startup default).
    chat.handle_key("\r");

    assert_eq!(
        seen.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        vec![TrustChoice::Session(false)]
    );
    assert!(
        !chat.world.overlays.has::<ResumePicker>(),
        "the session is not opened"
    );
    let frame = painted(&mut chat);
    assert!(
        frame.contains("not resuming: this folder was not trusted"),
        "the refusal is stated:\n{frame}"
    );
    assert!(
        frame.contains("/resume") && frame.contains("/trust"),
        "and names both ways forward:\n{frame}"
    );
}

/// Verifies: gh #636 §2 - no other surface can be raised while the trust
/// question is unanswered, whichever door it arrives through.
///
/// The gate asks at the *open* site ([`Chat::open_resume_picker_or_defer`]), so
/// the command path and the launch path are one path; this row drives the
/// command door and the fields a host poll could set.
#[test]
fn no_other_picker_can_open_while_trust_is_unanswered() {
    let (mut chat, _seen) = untrusted_launch_with_resume(false);
    assert!(chat.startup.is_awaiting());

    // `/resume` typed at the gate (unreachable by keyboard, but the command is
    // a public entry point an embedder can call).
    chat.open_resume_picker_or_defer();
    assert!(
        !chat.world.overlays.has::<ResumePicker>(),
        "the gate holds the list back"
    );

    // A background poll that lands a model list (gh #232) must not outrank the
    // question either: the pointer answers with trust while the gate is up.
    chat.world
        .overlays
        .set(crate::chat_pickers::ModelPicker::new(vec![
            crate::chat_model_search::ModelEntry::without_provider("p/m", "p/m"),
        ]));
    assert_eq!(
        chat.top_overlay(),
        Some(crate::overlays::OverlayKind::Trust),
        "the gate is the top question even if a field is set"
    );
    chat.world.overlays.clear::<ModelPicker>();

    // And once the question is answered the same call opens the list: the gate
    // delays, it does not disable.
    chat.handle_key("\r");
    assert!(!chat.startup.is_awaiting());
    chat.open_resume_picker_or_defer();
    assert!(
        chat.world.overlays.has::<ResumePicker>(),
        "answered, so the door is open"
    );
}

/// Verifies: gh #636 §2 - a launch prompt waits for the trust answer, so the
/// question is never answered under a turn the user cannot see it through.
#[test]
fn a_launch_prompt_waits_for_the_trust_answer() {
    let (mut chat, _seen) = untrusted_launch_with_resume(false);
    let before = chat.transcript.entries().len();

    chat.start_launch_prompts("do the thing".into(), vec!["and then this".into()]);
    assert_eq!(
        chat.transcript.entries().len(),
        before,
        "the prompt's band is not painted while the question is up"
    );

    // Trust it for this session (row 1), and the launch's prompt runs.
    chat.handle_key("k");
    chat.handle_key("k");
    chat.handle_key("\r");
    assert!(
        chat.transcript.entries().len() > before,
        "the queued prompt starts once the question is answered"
    );
    let frame = painted(&mut chat);
    assert!(frame.contains("do the thing"), "{frame}");
}

/// Verifies: gh #636 §2 - Escape is an answer, not a dismissal.
///
/// Before, Escape closed the trust picker and left the launch holding a question
/// nobody could see (with `-r` queued behind it forever). It now means the
/// non-trusting, non-persisting row, which is also the row Enter picks.
#[test]
fn escape_answers_the_startup_question_without_trust() {
    let (mut chat, seen) = untrusted_launch_with_resume(true);

    chat.handle_key("\u{1b}");

    assert_eq!(
        seen.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        vec![TrustChoice::Session(false)]
    );
    assert!(!chat.startup.is_awaiting(), "the question is answered");
    assert!(!chat.world.overlays.has::<TrustPicker>());
    assert!(!chat.world.overlays.has::<ResumePicker>());
}

/// Verifies: gh #407 §4.4 - **the highlight is on the option the keys act on.**
///
/// The picker's body carries its own furniture (the question, two explanatory
/// sentences, a blank line), so the option rows start at an offset the painter
/// has to count - and the counted number goes to the painter as the row to put
/// the selected background on, while the `>` marker comes from the body text.
/// A painter that is off by one therefore highlights a *sentence*: the reader
/// sees the marker on one row and the highlight on another. The row asserts the
/// two agree, with a selection that is not zero, so an offset that only happens
/// to be right at row 0 cannot pass.
#[test]
fn the_trust_highlight_lands_on_the_selected_option() {
    let mut opts = options();
    opts.plain = false;
    let mut chat = chat_from(opts);
    let selected = 2;
    chat.world.overlays.set(TrustPicker { selected });

    let strip = strip_terminal_sequences;
    let frame = chat.viewport(100, 30, 0);
    let marked: Vec<&String> = frame
        .iter()
        .filter(|row| strip(row).contains('>'))
        .collect();
    assert_eq!(marked.len(), 1, "exactly one option row is marked");
    assert!(
        marked[0].contains("48;"),
        "the marked row is the one the selected background is painted on: {:?}",
        marked[0]
    );
    assert!(
        strip(marked[0]).contains(crate::chat_pickers::TRUST_OPTIONS[selected]),
        "and it is the option at `selected` ({selected}): {:?}",
        strip(marked[0])
    );
    // No other option row carries the highlight, so the two cannot both be
    // "selected" on different rows.
    let highlighted: Vec<&String> = frame
        .iter()
        .filter(|row| {
            row.contains("48;")
                && crate::chat_pickers::TRUST_OPTIONS
                    .iter()
                    .any(|label| strip(row).contains(label))
        })
        .collect();
    assert_eq!(
        highlighted.len(),
        1,
        "one highlighted option row, not a pile: {highlighted:?}"
    );
}

/// Verifies: gh #636 §2 - the startup prompt's default row is the
/// non-trusting one, while a deliberate `/trust` still offers "remember"
/// first.
#[test]
fn the_startup_question_opens_on_the_do_not_trust_row() {
    let (chat, _seen) = untrusted_launch_with_resume(false);
    assert_eq!(
        chat.world
            .overlays
            .get::<TrustPicker>()
            .expect("open")
            .selected,
        crate::chat_pickers::TRUST_STARTUP_DEFAULT
    );
    assert_eq!(
        crate::chat_pickers::TRUST_OPTIONS[crate::chat_pickers::TRUST_STARTUP_DEFAULT],
        "Do not trust (this session only)"
    );

    // The command is the user's own act, so it still opens on `Trust`.
    let mut deliberate = chat_with_trust();
    for c in "/trust".chars() {
        deliberate.handle_key(&c.to_string());
    }
    deliberate.handle_key("\r");
    assert_eq!(
        deliberate
            .world
            .overlays
            .get::<TrustPicker>()
            .expect("open")
            .selected,
        0
    );
}

fn chat_with_trust() -> Chat {
    let mut opts = options();
    opts.hooks.trust_apply = Some(Arc::new(|_| "recorded".to_string()));
    chat_from(opts)
}

fn chat_from(opts: crate::state::UiOptions) -> Chat {
    Chat::new(opts, Arc::new(KeybindingsManager::new()))
}

/// Verifies: gh #636 §2 - a *trusted* launch gates nothing: `-r` opens the list
/// immediately, exactly as before, so the gate costs nothing on the common path.
#[test]
fn a_trusted_launch_opens_the_resume_picker_immediately() {
    let mut opts = options();
    opts.hooks.trust_needed = Some(Arc::new(|| false));
    opts.hooks.session_list = Some(Arc::new(|_: crate::resume::ResumeScope| {
        vec![crate::resume::SessionEntry {
            id: "s1".into(),
            title: "a previous session".into(),
            messages: 1,
            age: "now".into(),
            labels: Vec::new(),
            modified_ms: 1,
            parent: None,
            project: None,
        }]
    }));
    opts.open_resume_picker = true;
    let mut chat = chat_from(opts);
    assert!(!chat.startup.is_awaiting());
    assert!(!chat.world.overlays.has::<TrustPicker>());
    chat.open_resume_picker_or_defer();
    assert!(
        chat.world.overlays.has::<ResumePicker>(),
        "no gate, no wait"
    );
}
