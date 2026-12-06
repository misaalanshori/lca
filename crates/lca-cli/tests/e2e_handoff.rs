//! The terminal handoff in a real pane (gh #638 §2): the child's output must still
//! be on screen when the interface takes the terminal back.
//!
//! # The defect
//!
//! `$EDITOR` and `!cmd` stop the interface and hand the tty to a child. For the
//! **main screen** the away/back pair was a no-op, so the renderer kept its
//! bookkeeping: the next frame computed its cursor move from "the cursor is on our
//! last painted row" and emitted `\x1b[nA`, painting over the child's output in the
//! scrollback. Unit rows pin the bytes (`the_frame_after_a_handoff_does_not_move_the_cursor_up`);
//! this row pins the **effect**, because the bytes are only interesting if the
//! marker a user was reading is still there afterwards.
//!
//! Unix-only: the fixture is a `sh` script and the row drives tmux.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

#[cfg(unix)]
mod common;

#[cfg(unix)]
use common::*;

/// Verifies: gh #638 §2 - an editor that writes to the terminal leaves text the
/// next frame does not paint over.
#[cfg(unix)]
#[test]
fn a_handoff_leaves_the_editors_output_on_screen() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let sandbox = sandbox("handoff-638");
    // The editor prints several lines (the shape that overwrote before: one frame's
    // worth of text below the cursor) and appends a marker to the buffer so the row
    // can tell the handoff finished.
    let script = sandbox.root.join("marker-editor.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         printf 'CHILD-LINE-1\\nCHILD-LINE-2\\nCHILD-LINE-3\\nCHILD-LINE-4\\n'\n\
         printf 'CHILD-LINE-5\\nCHILD-LINE-6\\n'\n\
         printf '%s' \"$(cat \"$1\")[edited]\" > \"$1\"\n",
    )
    .expect("write the editor script");
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("make it executable");
    let editor = script.display().to_string();

    let session = Tmux::new("handoff-638");
    session.spawn(&sandbox, None, false, &[("EDITOR", &editor)], &[]);
    // No provider is configured here, so the interface settles on `no model` - the
    // handoff needs no turn.
    session.wait_for("no model", std::time::Duration::from_secs(20));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));

    session.send(&["hello", "C-x", "C-e"]);
    // The buffer came back edited, so the child ran and the interface returned.
    session.wait_for("[edited]", std::time::Duration::from_secs(25));

    // The next frame has repainted by now (the loop renders on wake). What the
    // child wrote must still be readable in the pane.
    let pane = session.capture();
    for line in 1..=6 {
        let needle = format!("CHILD-LINE-{line}");
        // **The row, not just the text.** Pre-fix the child was started *at* the
        // hardware cursor - on the caret row, inside the frame - so its lines were
        // written over the frame's own rows and the frame's remaining text stayed to
        // the right of them (`CHILD-LINE-1───────╯`). A `contains` would pass on that;
        // requiring the row to be the child's line and nothing else is what pins the
        // parking.
        let row = pane
            .lines()
            .find(|row| row.contains(&needle))
            .unwrap_or_else(|| panic!("the editor's `{needle}` is gone:\n{pane}"));
        assert_eq!(
            row.trim(),
            needle,
            "the editor's line owns its row, with no frame left beside it:\n{pane}"
        );
    }
    assert!(
        pane.contains("[edited]"),
        "and the composer kept the edited prompt:\n{pane}"
    );

    // Submit the edited prompt to clear the composer (no model, so the turn
    // refuses and the composer frees up), then leave - the gh #121 row's shape.
    session.send(&["Enter"]);
    session.wait_for("No model is active", std::time::Duration::from_secs(10));
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
