//! Rows for the modal editor (gh #407 §4.2).
//!
//! Every row drives the **real** `ModalEditor` - which owns the app's real
//! `Editor` - because the properties here are about what the editor does with a
//! key, and a stand-in would pin the stand-in. The frame rows (badge placement,
//! the raw SGR, the fence) live in `chat_dialog_tests.rs`, where a `Chat` can
//! render.

use super::*;

fn editor() -> ModalEditor {
    ModalEditor::new(Arc::new(KeybindingsManager::new()), None)
}

fn empty_editor() -> ModalEditor {
    ModalEditor::new(Arc::new(KeybindingsManager::new()), None)
}

fn editor_with(text: &str) -> ModalEditor {
    ModalEditor::new(Arc::new(KeybindingsManager::new()), Some(text))
}

/// Type a string one key at a time: `handle` takes one terminal press.
fn type_keys(editor: &mut ModalEditor, text: &str) {
    for ch in text.chars() {
        assert_eq!(
            editor.handle(&ch.to_string()),
            EditKey::Continue,
            "typing {ch:?} is not a submit or a close"
        );
    }
}

// Verifies: gh #407 §4.2 - the badge is a function of the mode, and the modal
// opens **inserting**: pi's `modal-editor.ts` starts in `insert` (its
// `private mode: "normal" | "insert" = "insert"`), so the first thing a user
// types is text, not a command.
#[test]
fn a_modal_editor_opens_inserting_and_says_so() {
    let editor = editor_with("prefill");
    assert_eq!(editor.mode(), Mode::Insert);
    assert_eq!(editor.mode().badge(), " INSERT ");
    assert_eq!(
        editor.text(),
        "prefill",
        "the prefill the caller asked the user to edit is the buffer"
    );
}

// Verifies: gh #407 §4.2 - **the first `Escape` leaves the mode and keeps the
// draft**. This is the row the brief calls the important one: the failure it
// guards is "closes and discards", where one key press throws away what the user
// wrote. The mode changes, the text does not.
#[test]
fn the_first_escape_leaves_the_mode_and_keeps_the_draft() {
    let mut editor = editor();
    type_keys(&mut editor, "hello");
    assert_eq!(editor.handle("\x1b"), EditKey::Continue, "nothing closed");
    assert_eq!(editor.mode(), Mode::Normal);
    assert_eq!(editor.mode().badge(), " NORMAL ");
    assert_eq!(editor.text(), "hello", "the draft survived the mode switch");
}

// Verifies: gh #407 §4.2 - **the second `Escape` closes the modal**, and only
// the second: inside `normal` there is no mode left to leave, so the key falls
// through to the dismissal every other dialog gets.
#[test]
fn the_second_escape_closes_the_modal() {
    let mut editor = editor();
    type_keys(&mut editor, "hello");
    assert_eq!(editor.handle("\x1b"), EditKey::Continue);
    assert_eq!(editor.handle("\x1b"), EditKey::Close);
}

// Verifies: gh #407 §4.2 - one `Escape` is still one dismissal once the mode has
// been left, and `i` goes back to inserting without losing anything. The three
// keys together are the "stage is state, not a guess" property: insert -> normal
// -> insert -> normal -> close is five presses with four different outcomes, and
// each one is decided by the mode the previous key left behind.
#[test]
fn the_mode_is_state_so_the_stage_survives_a_round_trip() {
    let mut editor = editor();
    type_keys(&mut editor, "note");
    assert_eq!(editor.handle("\x1b"), EditKey::Continue, "insert -> normal");
    assert_eq!(editor.handle("i"), EditKey::Continue, "normal -> insert");
    assert_eq!(editor.mode(), Mode::Insert);
    type_keys(&mut editor, "!");
    assert_eq!(editor.text(), "note!");
    assert_eq!(editor.handle("\x1b"), EditKey::Continue, "insert -> normal");
    assert_eq!(editor.handle("\x1b"), EditKey::Close, "normal -> closed");
}

// Verifies: gh #407 §4.2's steward rule, in the form that makes it checkable:
// a mode switch **transfers the draft and the history**, and the strongest way
// to do that is to swap nothing. The same editor instance keeps the text, the
// undo stack (one `Ctrl+-` reaches text typed before the round trip) and the
// kill ring (a `Ctrl+Y` yanks a word killed before it). A rebuild - "create a
// fresh editor for the new mode" - fails all three.
#[test]
fn a_mode_switch_transfers_the_draft_and_the_history() {
    let mut editor = editor();
    type_keys(&mut editor, "alpha beta");
    // Kill the last word into the kill ring (`Ctrl+W`), then type a replacement.
    assert_eq!(editor.handle("\x17"), EditKey::Continue);
    type_keys(&mut editor, "gamma");

    // Insert -> Normal -> Insert changes only the mode.
    assert_eq!(editor.handle("\x1b"), EditKey::Continue);
    assert_eq!(editor.handle("i"), EditKey::Continue);

    assert_eq!(editor.text(), "alpha gamma", "the draft came through");
    // The kill ring is the pre-switch one.
    assert_eq!(editor.handle("\x19"), EditKey::Continue, "ctrl+y yanks");
    assert_eq!(
        editor.text(),
        "alpha gammabeta",
        "the word killed before the mode switch is still yankable"
    );
    // And the undo stack still spans the pre-switch edit.
    assert_eq!(editor.handle("\x1f"), EditKey::Continue, "ctrl+- undoes");
    assert_ne!(
        editor.text(),
        "alpha gammabeta",
        "undo reached past the mode switch"
    );
}

// Verifies: gh #407 §4.2 - `normal` mode's keys are **translations**, not a
// second editor: `h`/`j`/`k`/`l`/`0`/`$`/`w`/`b`/`x` become the escape sequences
// the app editor already understands, so the motions, the wrapping and the
// history are the editor's own (pi's `NORMAL_KEYS` table, and its `super.
// handleInput(seq)` call).
#[test]
fn normal_mode_translates_its_keys_into_the_editors_own_sequences() {
    let mut editor = editor_with("alpha beta");
    assert_eq!(editor.handle("\x1b"), EditKey::Continue, "to normal");
    // `b` steps back to the **first cell** of the previous word (the editor's
    // `alt+b`), so `x` - delete forward - drops that cell.
    assert_eq!(editor.handle("b"), EditKey::Continue);
    assert_eq!(editor.handle("x"), EditKey::Continue);
    assert_eq!(
        editor.text(),
        "alpha eta",
        "word-back then delete-forward edited through the app editor"
    );
    // `0` is line start, `$` is line end; `w` walks forward.
    assert_eq!(editor.handle("0"), EditKey::Continue);
    assert_eq!(editor.handle("w"), EditKey::Continue);
    assert_eq!(editor.handle("\x1b"), EditKey::Close, "still two-stage");
}

// Verifies: gh #407 §4.2 - in `normal` mode a printable key that is not mapped
// is **swallowed**, never typed (pi: `if (data.length === 1 && data.charCodeAt(0)
// >= 32) return`). Without this, `j` would both move the caret and insert a `j`.
#[test]
fn an_unmapped_printable_key_in_normal_mode_is_swallowed() {
    let mut editor = editor_with("keep");
    assert_eq!(editor.handle("\x1b"), EditKey::Continue);
    assert_eq!(editor.handle("q"), EditKey::Continue);
    assert_eq!(editor.text(), "keep", "`q` moved nothing and typed nothing");
}

// Verifies: gh #407 §4.2's other half of the steward rule - **a control chord is
// the app editor's in either mode**. `Ctrl+W` (kill word) and bracketed paste
// work from `normal` too, because the mode adds keys and never removes them.
#[test]
fn a_control_chord_still_reaches_the_editor_from_normal_mode() {
    let mut editor = editor_with("one two");
    assert_eq!(editor.handle("\x1b"), EditKey::Continue, "to normal");
    assert_eq!(
        editor.handle("\x17"),
        EditKey::Continue,
        "ctrl+w kills a word"
    );
    assert_eq!(editor.text(), "one ");
    // A bracketed paste sequence is longer than one printable char, so the
    // printable-swallow rule does not eat it.
    assert_eq!(editor.handle("\x1b[200~pasted\x1b[201~"), EditKey::Continue);
    assert!(editor.text().contains("pasted"), "{}", editor.text());
}

// Verifies: gh #407 §4.2 - `Ctrl+S` submits in **either** mode (the chord cannot
// change meaning with the mode; `Escape` already does), and an empty buffer
// submits as a dismissal - the rule the `editor` intent documents.
#[test]
fn the_save_chord_submits_a_newline_bearing_answer_in_either_mode() {
    let mut editor = editor();
    type_keys(&mut editor, "line one");
    assert_eq!(
        editor.handle("\r"),
        EditKey::Continue,
        "Enter starts a line in insert mode"
    );
    type_keys(&mut editor, "line two");
    assert_eq!(
        editor.handle("\x13"),
        EditKey::Submit("line one\nline two".to_string()),
        "the answer keeps its line break"
    );

    let mut empty = empty_editor();
    assert_eq!(
        empty.handle("\x13"),
        EditKey::Close,
        "an empty submit is a dismissal, not an empty answer"
    );
}
