//! Gh #407 §4.4: the main-screen renderer must never emit an explicit
//! `ESC[0A`/`ESC[0B` cursor move.
//!
//! The defect (found on a real pane while typing into an `editor-component`
//! override after a submit): when a frame shrank and the clear pass already
//! covered the vacated rows, the shrink arm still wrote `ESC[0A`. Real
//! terminals (tmux included) treat an explicit `0` as `1`, so the cursor moved
//! one row up, the recorded hardware-cursor row went out of step with the
//! screen, and the next frame painted one row high - the composer's draft row
//! overwrote the row above it and a stale `draft:` row stayed behind.
//!
//! The root-cause unit row lives beside the renderer
//! (`a_covered_shrink_never_emits_a_zero_line_move` in
//! `crates/lca-tui/src/engine/main_screen/tests.rs`); this guard pins the
//! byte-level rule on the renderer's output directly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_tui::engine::main_screen::MainScreenRenderer;
use lca_tui::engine::terminal::FakeTerminal;

// Verifies: gh #407 §4.4 - a covered shrink emits no zero cursor movement,
// so the recorded hardware-cursor row stays equal to the screen row of the
// last painted line and the following frame's differential repaint lands on
// its own row.
#[test]
fn a_covered_shrink_never_emits_a_zero_cursor_move() {
    let mut renderer = MainScreenRenderer::new();
    let mut term = FakeTerminal::new(40, 10);
    renderer.render(
        &mut term,
        vec!["one".into(), "two".into(), "three".into(), "four".into()],
        40,
        10,
    );
    let _ = term.take_output();
    renderer.render(
        &mut term,
        vec!["one".into(), "TWO".into(), "three".into()],
        40,
        10,
    );
    let out = term.take_output();
    for zero in ["\x1b[0A", "\x1b[0B", "\x1b[0C", "\x1b[0D", "\x1b[0G"] {
        assert!(
            !out.contains(zero),
            "a zero cursor move ({zero:?}) desyncs real terminals: {out:?}"
        );
    }
}
