//! Rows for the terminal handoff (gh #638 §2), asserted on **raw bytes**: the
//! defects are a cursor mode, a mouse mode and a relative cursor move, and none of
//! them is visible in a rendered row (docs/testing-plan.md).

use lca_tui::engine::alt_screen::AltScreenRenderer;
use lca_tui::engine::handoff::HandoffKind;
use lca_tui::engine::main_screen::MainScreenRenderer;
use lca_tui::engine::terminal::FakeTerminal;

use super::*;
use crate::run::switch_screen;

/// A marker the painter recognises as the caret, so a frame can park the hardware
/// cursor somewhere other than the last row - which is what makes a stale
/// `hardware_cursor_row` produce an upward move.
const MARKER: &str = "\u{1f5b1}";

/// Whether the stream contains **any** cursor-up (`CSI n A`).
///
/// A specific `\x1b[1A` would let the bug back in as `\x1b[3A` on a taller frame;
/// the question is the direction, not the distance.
fn has_cursor_up(stream: &str) -> bool {
    let bytes = stream.as_bytes();
    let mut i = 0;
    while let Some(found) = stream[i..].find("\x1b[") {
        let mut j = i + found + 2;
        let start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > start && bytes.get(j) == Some(&b'A') {
            return true;
        }
        i = start;
    }
    false
}

fn main_screen() -> (Screen, FakeTerminal) {
    (
        Screen::Main(MainScreenRenderer::new()),
        FakeTerminal::new(40, 10),
    )
}

/// Paint one frame into the screen and return the bytes it wrote, so a row starts
/// from "the interface is on screen" rather than from an empty terminal.
fn paint(screen: &mut Screen, term: &mut FakeTerminal) -> String {
    if let Screen::Main(r) = screen {
        r.render(
            term,
            vec![
                "first row".to_string(),
                format!("{MARKER}> prompt"),
                "footer".to_string(),
            ],
            40,
            10,
        );
    }
    term.take_output()
}

/// Verifies: gh #638 §2 - the child starts with a **visible** cursor.
///
/// The frame parks the caret with `?25l` (gh #371's painted caret), and the main
/// screen's handoff used to be a no-op, so an editor or a REPL opened with an
/// invisible caret.
#[test]
fn a_handoff_shows_the_cursor_before_the_child_runs() {
    let (mut screen, mut term) = main_screen();
    let _ = paint(&mut screen, &mut term);

    {
        let mut handoff = screen.hand_off(&mut term, HandoffKind::ExternalEditor);
        handoff.terminal().write("child-first-line");
    }
    let out = term.output();
    let cursor = out.find("\x1b[?25h").expect("the cursor is shown");
    let child = out.find("child-first-line").expect("the child wrote");
    assert!(
        cursor < child,
        "the cursor is shown before the child's first write: {out:?}"
    );
}

/// Verifies: gh #638 §2 - the handoff releases mouse capture and focus reporting.
#[test]
fn a_handoff_releases_mouse_capture() {
    let (mut screen, mut term) = main_screen();
    let _ = paint(&mut screen, &mut term);
    drop(screen.hand_off(&mut term, HandoffKind::InteractiveCommand));
    let away = term.output();
    for seq in [
        "\x1b[?1000l",
        "\x1b[?1002l",
        "\x1b[?1003l",
        "\x1b[?1006l",
        "\x1b[?1004l",
    ] {
        assert!(
            away.contains(seq),
            "the child must not receive mouse/focus reports ({seq}): {away:?}"
        );
    }
}

/// Verifies: gh #638 §2 - the alt screen takes the mouse **back** on return.
///
/// The alt screen is the mode that captures the mouse, so its restore is "re-enter",
/// and re-entering is what re-enables `?1000h` and friends.
#[test]
fn returning_from_a_handoff_recaptures_it() {
    let mut term = FakeTerminal::new(40, 10);
    let mut screen = Screen::Alt(AltScreenRenderer::new());
    screen.enter(&mut term);
    let _ = term.take_output();

    drop(screen.hand_off(&mut term, HandoffKind::ExternalEditor));
    let all = term.take_output();
    assert!(
        all.contains("\x1b[?1000l"),
        "the away released the mouse: {all:?}"
    );
    assert!(
        all.contains("\x1b[?1049l"),
        "and left the alt screen: {all:?}"
    );
    assert!(
        all.contains("\x1b[?1049h") && all.contains("\x1b[?1000h"),
        "the return re-enters it with the mouse: {all:?}"
    );
    assert!(
        screen.ownership().is_ours(),
        "and the interface owns the terminal again"
    );
}

/// Verifies: gh #638 §2 - **the overwrite bug**: the first frame after a child
/// does not move the cursor up onto the child's output.
///
/// The control is in the row: the *same* paint sequence without a handoff does emit
/// an upward move (the renderer's bookkeeping says the cursor is on our last row),
/// so a passing assertion here is the handoff's invalidation, not a renderer that
/// never moves.
#[test]
fn the_frame_after_a_handoff_does_not_move_the_cursor_up() {
    // The control: two frames with no handoff - the second one moves up.
    let (mut control, mut control_term) = main_screen();
    paint(&mut control, &mut control_term);
    if let Screen::Main(r) = &mut control {
        r.render(
            &mut control_term,
            vec![
                "first row".to_string(),
                format!("{MARKER}CHANGED> prompt"),
                "footer".to_string(),
            ],
            40,
            10,
        );
    }
    let control_out = control_term.take_output();
    assert!(
        has_cursor_up(&control_out),
        "the control really moves the cursor up, or the row proves nothing: {control_out:?}"
    );

    // The handoff: the child prints several lines, then the interface repaints.
    let (mut screen, mut term) = main_screen();
    let _ = paint(&mut screen, &mut term);
    {
        let mut handoff = screen.hand_off(&mut term, HandoffKind::ExternalEditor);
        for line in 1..=5 {
            handoff.terminal().write(&format!("\r\nchild line {line}"));
        }
    }
    // The child's output is still in the stream, in order, before the repaint.
    let after_child = term.take_output();
    assert!(after_child.contains("child line 5"), "{after_child:?}");

    let frame = paint(&mut screen, &mut term);
    assert!(
        !has_cursor_up(&frame),
        "the frame after a handoff appends instead of moving up: {frame:?}"
    );
    assert!(
        frame.contains("first row"),
        "and it repaints from scratch: {frame:?}"
    );
}

/// Verifies: gh #638 §2 - a child that exits **non-zero** still restores.
///
/// The child failing is the ordinary error path; the restore must not depend on the
/// child having succeeded (the `$EDITOR` that exits 1 leaves the composer text
/// alone *and* the terminal usable).
#[test]
fn a_child_that_exits_non_zero_still_restores() {
    let (mut screen, mut term) = main_screen();
    let _ = paint(&mut screen, &mut term);
    {
        let mut handoff = screen.hand_off(&mut term, HandoffKind::ExternalEditor);
        handoff.terminal().write("child failed");
        assert!(
            !handoff.ownership().is_ours(),
            "the child owns the terminal inside the block"
        );
        // The closure returns "non-zero" by simply returning early; the guard's
        // `Drop` is the only restore there is.
    }
    assert!(screen.ownership().is_ours(), "the guard restored ownership");
    let out = term.take_output();
    assert!(out.contains("child failed"), "{out:?}");
    assert!(out.ends_with("\r\n"), "and parked below the child: {out:?}");
}

/// Verifies: gh #638 §2 - a **panic in the child's wait** still restores.
///
/// This is the path an explicit restore call at the end of the block skips, and the
/// reason the restore is a `Drop`.
#[test]
fn a_child_whose_wait_panics_still_restores() {
    let (mut screen, mut term) = main_screen();
    let _ = paint(&mut screen, &mut term);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _handoff = screen.hand_off(&mut term, HandoffKind::ExternalEditor);
        panic!("the child's wait panicked");
    }));
    assert!(panicked.is_err(), "the fixture panicked as intended");
    assert!(
        screen.ownership().is_ours(),
        "an unwinding handoff still gives the terminal back"
    );
    let out = term.take_output();
    assert!(
        out.contains("\x1b[?25h") && out.ends_with("\r\n"),
        "the child's panic did not cost the restore: {out:?}"
    );
}

/// Verifies: gh #638 §2 - the transcript names the child that had the terminal.
#[test]
fn the_handoff_is_named_in_the_transcript() {
    let mut chat = crate::chat::tests_support::chat();
    chat.note_handoff(HandoffKind::ExternalEditor);
    chat.note_handoff(HandoffKind::InteractiveCommand);
    let text = chat
        .viewport(100, 30, 0)
        .iter()
        .map(|line| lca_tui::engine::text::strip_terminal_sequences(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("handed the terminal to $EDITOR; restored"),
        "the editor is named:\n{text}"
    );
    assert!(
        text.contains("handed the terminal to an interactive command; restored"),
        "the shell child is named:\n{text}"
    );
}

/// Verifies: gh #638 §2 - an alt↔main switch **during a pointer gesture** drops the
/// gesture and repaints.
///
/// Dropping rather than restoring is the deliberate answer: a drag's grab offset is
/// a row index against the renderer that was on screen, and the other renderer's
/// geometry (scrollbar, scroll offset, whether the terminal owns selection at all)
/// is different. Restoring it would aim the next motion at a row nothing paints;
/// the honest state is "the gesture ended when the screen changed".
#[test]
fn an_alt_screen_switch_mid_drag_drops_the_gesture_and_repaints() {
    let mut chat = crate::chat::tests_support::chat();
    chat.scroll_drag = Some(3);
    chat.scrollbar_hover = true;
    chat.drawer_hover = true;
    chat.picker_press = Some((Some(1), 0));
    chat.last_scroll = 12;
    let mut term = FakeTerminal::new(40, 10);
    let mut screen = Screen::Main(MainScreenRenderer::new());
    let _ = paint(&mut screen, &mut term);

    switch_screen(&mut screen, true, &mut term, &mut chat);
    assert!(screen.is_fullscreen(), "the switch happened");
    assert_eq!(
        chat.scroll_drag, None,
        "the drag did not survive the switch"
    );
    assert!(!chat.scrollbar_hover && !chat.drawer_hover);

    // Back to main: a fresh renderer, so the first frame appends (no upward move).
    let _ = term.take_output();
    switch_screen(&mut screen, false, &mut term, &mut chat);
    let frame = paint(&mut screen, &mut term);
    assert!(
        !has_cursor_up(&frame),
        "the new renderer repaints instead of moving: {frame:?}"
    );
}
