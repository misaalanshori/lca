//! Ctrl+C's two-stage behavior on the main screen (split from
//! `chat_tests.rs` under the 1,200-line file ceiling).

use super::chat;
use super::*;

// Verifies: the documented Ctrl+C ladder - a non-empty editor clears first,
// and only an empty one exits, so a stray tap never ends a session with text
// still typed.
#[test]
fn ctrl_c_clears_text_first_and_exits_when_empty() {
    let mut chat = chat();
    for c in "scratch-text".chars() {
        chat.handle_key(&c.to_string());
    }
    assert_eq!(chat.editor.text(), "scratch-text");
    assert_eq!(chat.handle_key("\x03"), Action::Continue);
    assert_eq!(chat.editor.text(), "", "the first tap clears");
    assert_eq!(chat.handle_key("\x03"), Action::Continue);
    assert_eq!(chat.handle_key("\x03"), Action::Exit);
}

// ---------------------------------------------------------------------------
// Gh #637: the exit chord is a chord, not a latch
// ---------------------------------------------------------------------------

/// Press the clear key (Ctrl+C) and report the action.
fn ctrl_c(chat: &mut Chat) -> Action {
    chat.handle_key("\x03")
}

/// Arm the chord the way a press does, then report the state.
fn armed(chat: &Chat) -> bool {
    chat.world.exit_chord.is_armed()
}

// Verifies: gh #637 - any other key stands the chord down. Before this the arm
// was a sticky flag, so a stray Ctrl+C followed by a minute of typing turned
// the next deliberate press into an exit.
#[test]
fn a_ctrl_c_chord_expires_on_another_key() {
    let mut chat = chat();
    assert_eq!(ctrl_c(&mut chat), Action::Continue, "first press arms");
    assert!(armed(&chat), "the chord is armed");

    for c in "hello".chars() {
        chat.handle_key(&c.to_string());
    }
    assert!(!armed(&chat), "typing stands it down");

    // Send the text so the editor is empty again: the next press must *arm*,
    // the way a fresh press does, not complete the chord the typing cancelled.
    // (A press with text present clears - the older ladder, unchanged.)
    assert_eq!(chat.handle_key("\r"), Action::Submit, "the prompt sends");
    assert_eq!(
        ctrl_c(&mut chat),
        Action::Continue,
        "so the next press arms rather than exits"
    );
    assert!(armed(&chat));
}

// Verifies: gh #637 - a character typed after Ctrl+C is **text**, and the chord
// does not complete on a later press that finds the editor non-empty anyway.
#[test]
fn a_typed_character_after_ctrl_c_is_text_not_a_chord_completion() {
    let mut chat = chat();
    assert_eq!(ctrl_c(&mut chat), Action::Continue);
    chat.handle_key("a");
    assert_eq!(chat.editor.text(), "a", "the character is text");
    assert!(!armed(&chat), "and it disarmed the chord");

    // Ctrl+C with text present clears (the documented ladder) - never exits.
    assert_eq!(ctrl_c(&mut chat), Action::Continue);
    assert_eq!(chat.editor.text(), "", "the first press with text clears");
    assert!(!armed(&chat), "clearing does not arm");
}

// Verifies: gh #637 - the chord fires once: after it completes, the next press
// arms again instead of exiting a second time.
#[test]
fn the_chord_fires_once_and_disarms() {
    let mut chat = chat();
    assert_eq!(ctrl_c(&mut chat), Action::Continue, "arm");
    assert_eq!(ctrl_c(&mut chat), Action::Exit, "the second press exits");
    assert!(!armed(&chat), "a fired chord is spent");

    // The state is a chord even after firing: the next press only arms.
    assert_eq!(
        ctrl_c(&mut chat),
        Action::Continue,
        "re-armed, not exhausted"
    );
    assert!(armed(&chat));
}

// Verifies: gh #637 - the window. The type is tested at synthetic instants (the
// clock is an argument, so the boundary is exact), and the chat-level row proves
// an arm that is already older than the window does not fire.
#[test]
fn a_ctrl_c_chord_expires_after_its_window() {
    use crate::ui_state::ExitChord;
    let start = std::time::Instant::now();
    let mut chord = ExitChord::Disarmed;
    chord.arm_at(start);
    assert!(chord.is_armed_at(start), "armed at once");
    assert!(
        chord.is_armed_at(start + ExitChord::WINDOW - std::time::Duration::from_millis(1)),
        "still armed just inside the window"
    );
    assert!(
        !chord.is_armed_at(start + ExitChord::WINDOW),
        "and disarmed at the boundary"
    );
    assert!(
        !chord.fire_at(start + ExitChord::WINDOW + std::time::Duration::from_secs(1)),
        "an expired arm never completes the chord"
    );
    assert_eq!(chord, ExitChord::Disarmed, "and it is spent either way");

    // Chat-level: an arm from a minute ago does not exit.
    let mut chat = chat();
    chat.world.exit_chord = ExitChord::Armed {
        at: start - std::time::Duration::from_secs(60),
    };
    assert_eq!(
        ctrl_c(&mut chat),
        Action::Continue,
        "a stale arm arms again instead of exiting"
    );
    assert!(armed(&chat), "and it is armed *now*");
}

// Verifies: gh #637 - a submission stands the chord down too (it is a key that
// is not the clear key, and sending a prompt is as clear a "moved on" as typing).
#[test]
fn submitting_a_prompt_stands_the_chord_down() {
    let mut chat = chat();
    assert_eq!(ctrl_c(&mut chat), Action::Continue);
    assert!(armed(&chat));
    chat.handle_key("hello");
    assert_eq!(chat.handle_key("\r"), Action::Continue, "the prompt sends");
    assert!(
        !armed(&chat),
        "the chord did not survive the turn it started"
    );
}

// Verifies: gh #366 gap 1 - through the reader-path fake terminal, a Ctrl+C
// press followed by its Kitty `:3` release does not exit the empty prompt;
// two presses still do.
#[test]
fn a_ctrl_c_press_and_release_does_not_exit_but_two_presses_do() {
    use lca_tui::engine::terminal::{FakeTerminal, Terminal as _};

    let mut chat = chat();
    let mut term = FakeTerminal::new(80, 24);
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    term.start(
        Box::new(move |seq| {
            let _ = tx.send(seq);
        }),
        Box::new(|| {}),
    );
    fn feed(
        term: &mut FakeTerminal,
        rx: &std::sync::mpsc::Receiver<String>,
        chat: &mut crate::chat::Chat,
        seq: &str,
    ) -> Action {
        term.feed(seq);
        while let Ok(input) = rx.try_recv() {
            let action = chat.handle_key(&input);
            if action != Action::Continue {
                return action;
            }
        }
        Action::Continue
    }
    assert_eq!(
        feed(&mut term, &rx, &mut chat, "\x1b[99;5u"),
        Action::Continue,
        "the first press arms, never exits"
    );
    assert_eq!(
        feed(&mut term, &rx, &mut chat, "\x1b[99;5:3u"),
        Action::Continue,
        "the release is dropped before the chord sees it"
    );
    assert_eq!(
        feed(&mut term, &rx, &mut chat, "\x1b[99;5u"),
        Action::Exit,
        "the second press completes the chord"
    );
}
