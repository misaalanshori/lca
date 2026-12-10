//! Gh #407 slice 2, in a real pane: an interactive `!` command takes the terminal
//! and gives it back, and a streamed one still streams.
//!
//! The handoff's *bytes* are already pinned by gh #638's rows
//! (`run_handoff_tests.rs`: the cursor is shown, the mouse released, the frame
//! repaints without moving up; `e2e_handoff.rs`: the child's rows survive the next
//! frame for `$EDITOR`). The brief's rule is to reuse those, not re-test them, so
//! these rows assert what only a pane can: **the child really had a terminal**, its
//! output reached the screen, the interface came back, and the card says what
//! happened.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// A fixture *named* `vim` so the detector classifies it by its program name
/// (gh #407's list), recording what it can see of the terminal.
///
/// **The probes must not run inside a command substitution.** `x=$([ -t 1 ] && …)`
/// gives the subshell a *pipe* for stdout, so the test measures the substitution's
/// stdout rather than the script's - the first version of this fixture reported
/// `stdout-tty=no` for a child whose fds were the pty on all three (measured from
/// outside with `/proc/<pid>/fd`). Assign in `if` statements, then write the group to
/// the marker file.
#[cfg(unix)]
fn tty_program(sandbox: &Sandbox) -> std::path::PathBuf {
    let path = sandbox.root.join("vim");
    std::fs::write(
        &path,
        "#!/bin/sh\n\
         if [ -t 0 ]; then in_tty=yes; else in_tty=no; fi\n\
         if [ -t 1 ]; then out_tty=yes; else out_tty=no; fi\n\
         if [ -t 2 ]; then err_tty=yes; else err_tty=no; fi\n\
         {\n\
           printf 'stdin-tty=%s\\n' \"$in_tty\"\n\
           printf 'stdout-tty=%s\\n' \"$out_tty\"\n\
           printf 'stderr-tty=%s\\n' \"$err_tty\"\n\
         } > \"$MARKER\"\n\
         printf 'INTERACTIVE-CHILD-RAN\\n'\n",
    )
    .expect("write the fixture program");
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("make it executable");
    path
}

/// Open the interface and wait for its resting state.
///
/// **No `remain_on_exit`**: these rows read the card while the interface is running
/// and then end it with `wait_for_pane_end`, which waits for the pane to be reaped -
/// a kept pane never is, and the row would report "the interface never exited" for a
/// clean exit (measured on the first run of these rows).
#[cfg(unix)]
fn pane(sandbox: &Sandbox, tag: &str, marker: &str) -> Tmux {
    let session = Tmux::new(tag);
    session.spawn(sandbox, None, false, &[("MARKER", marker)], &[]);
    // No provider is configured, so the interface settles on `no model` - none of
    // these rows needs a turn.
    session.wait_for("no model", std::time::Duration::from_secs(20));
    session
}

// Verifies: gh #407 slice 2 - **a command the detector names gets the real
// terminal.** `vim notes.md` here is a fixture *called* `vim`, so the row runs the
// production detector (`needs_tty` by program name) rather than the `!i` opt-in.
// The child records what it saw, and the pane shows its output: both say the
// handoff happened, and the notice after it says the interface came back.
#[cfg(unix)]
#[test]
fn an_interactive_command_takes_the_terminal() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let sandbox = sandbox("interactive-407");
    let program = tty_program(&sandbox);
    let marker = sandbox.root.join("marker.txt");
    let session = pane(&sandbox, "interactive-407", &marker.display().to_string());

    session.paste_text(&format!("! {} notes.md", program.display()));
    session.send(&["Enter"]);
    // The child's own line on the terminal proves it wrote to the tty the interface
    // had handed over (a piped child's output would have gone into the card instead).
    session.wait_for("INTERACTIVE-CHILD-RAN", std::time::Duration::from_secs(30));
    // And the interface is back, with the notice the handoff guard leaves. Settled,
    // not merely present: on macOS the frame the notice first appears in is still the
    // post-handoff repaint (CI `48485518321` failed the sibling row that used
    // `wait_for`), and this row asserts on the transcript *after* it.
    let frame = session.wait_settled_for(
        "ran an interactive command - exit 0",
        std::time::Duration::from_secs(25),
    );

    let recorded = std::fs::read_to_string(&marker).unwrap_or_default();
    assert!(
        recorded.contains("stdin-tty=yes")
            && recorded.contains("stdout-tty=yes")
            && recorded.contains("stderr-tty=yes"),
        "the child had the terminal on all three ends, which is what a fullscreen \
         program checks before it will draw: {recorded:?}"
    );
    assert!(
        frame.contains("INTERACTIVE-CHILD-RAN"),
        "the child's output stayed on screen after the repaint:\n{frame}"
    );
    assert!(
        frame.contains("handed the terminal to an interactive command")
            || frame.contains("ran an interactive command"),
        "the transcript says the terminal went away and came back:\n{frame}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}

// Verifies: gh #407 slice 2 - **the ordinary command still streams.** The easy way
// to pass the row above is to hand the terminal to everything, which would break
// `!ls`'s reason for existing: its output belongs in the transcript where the model
// and the reader can both see it.
#[cfg(unix)]
#[test]
fn a_non_interactive_command_still_streams() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let sandbox = sandbox("streamed-407");
    let marker = sandbox.root.join("marker.txt");
    let session = pane(&sandbox, "streamed-407", &marker.display().to_string());

    session.paste_text("! printf 'STREAMED-ROW-ONE\\nSTREAMED-ROW-TWO\\n'");
    session.send(&["Enter"]);
    let frame = session.wait_for("ran `printf", std::time::Duration::from_secs(30));
    for row in ["STREAMED-ROW-ONE", "STREAMED-ROW-TWO"] {
        assert!(
            frame.contains(row),
            "the command's output is in the transcript card: {row} missing\n{frame}"
        );
    }
    assert!(
        !frame.contains("handed the terminal"),
        "and nothing was handed over:\n{frame}"
    );
    assert!(
        !std::fs::read_to_string(&marker)
            .unwrap_or_default()
            .contains("tty"),
        "the fixture never ran, because nothing was detected"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}

// Verifies: gh #407 slice 2 - **the card after an interactive run says what
// happened, in the same shape as every other card.** It holds the command, its
// status, and how long it held the terminal - and no output rows, because the output
// went to the terminal the user was watching, which is the honest summary rather
// than a second copy nobody watched.
#[cfg(unix)]
#[test]
fn an_interactive_run_deposits_a_collapsed_card() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let sandbox = sandbox("interactive-card-407");
    let program = tty_program(&sandbox);
    let marker = sandbox.root.join("marker.txt");
    let session = pane(
        &sandbox,
        "interactive-card-407",
        &marker.display().to_string(),
    );

    session.paste_text(&format!("! {} notes.md", program.display()));
    session.send(&["Enter"]);
    session.wait_settled_for(
        "ran an interactive command - exit 0",
        std::time::Duration::from_secs(30),
    );
    // The card is read from the pane **with its history**: the handoff's own repaint
    // re-appends the transcript below the child's lines, and on macOS the sandbox
    // path makes that transcript taller than the pane, so the card scrolls off the
    // visible window (CI `48499313580`). The transcript is the record; the window is
    // just what is on screen at that moment.
    let frame = session.capture_with_history();

    // The card row is clipped at the pane width with a trailing `…`, and the macOS
    // sandbox path (`/private/var/folders/q2/…`, plus the test's own long tag) is long
    // enough that the *program's file name* is off the right edge by the time the row
    // is measured - CI `48506191711`'s frame ends `…/lca-test-…-0/… ok`. So the
    // assertion is on the two parts that survive every platform: the card is a `bash`
    // card (`!bash`) and it settled `ok` (exit 0). The command's identity is the only
    // `!bash` card in the pane, and the notice above it names the run.
    let card_row = frame
        .lines()
        .find(|row| row.contains("!bash") && row.contains("ok"))
        .unwrap_or_else(|| panic!("the card names the command:\n{frame}"));
    assert!(
        !card_row.contains("error"),
        "the interactive run succeeded: {card_row:?}"
    );
    assert!(
        frame.contains("Took ") || frame.contains("Elapsed "),
        "and the card has a clock:\\n{frame}"
    );
    // Collapsed: the card is a few rows, not the child's transcript.
    assert!(
        !frame.contains("INTERACTIVE-CHILD-RAN\\nINTERACTIVE-CHILD-RAN"),
        "the child's output is not duplicated into the card:\\n{frame}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}

// Verifies: gh #407 slice 2, the uncertain case - **a streamed run that showed
// nothing and failed names both ways forward.** This is the residual the detector's
// conservative list cannot classify: a command that refused a pipe or waited for a
// terminal leaves zero output and a non-zero exit, and the hint is the only place
// the opt-in is offered at the moment it is needed.
//
// `sh -c 'exit 1'` is the fixture *because* the detector would otherwise call it
// interactive: a shell is on the list (a bare `sh` is a prompt), and `-c` is what
// says "run this and exit". The pane found that false positive first, which is why
// `a_shell_running_a_command_is_not_a_prompt` exists.
#[cfg(unix)]
#[test]
fn an_uncertain_command_warns_and_names_both_ways() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let sandbox = sandbox("uncertain-407");
    let marker = sandbox.root.join("marker.txt");
    let session = pane(&sandbox, "uncertain-407", &marker.display().to_string());

    session.paste_text("! sh -c 'exit 1'");
    session.send(&["Enter"]);
    let frame = session.wait_for(
        "if it needed the terminal",
        std::time::Duration::from_secs(30),
    );
    assert!(
        frame.contains("rerun it as `!i sh -c 'exit 1'`"),
        "the hint names the exact command with the opt-in:\n{frame}"
    );
    // The notice wraps at the 140-column pane, so the phrase is asserted in halves
    // rather than as one row (a `contains` of the whole sentence fails on a wrap that
    // is correct).
    assert!(
        frame.contains("plain `!` streams the") && frame.contains("output into the card"),
        "and names the other way forward:\n{frame}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}

// Verifies: gh #407 slice 2 - **the inverse, and the property that makes the hint
// safe: a failure that said something gets no advice.** The host routes stderr into
// the same card as stdout, so a missing file's message is in front of the user and
// the run is not uncertain at all. The row asserts the stderr row in the expanded
// card (a card collapses when the transcript outgrows the viewport) and the absence
// of the hint.
#[cfg(unix)]
#[test]
fn a_failed_command_that_said_something_gets_no_hint() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let sandbox = sandbox("no-hint-407");
    let marker = sandbox.root.join("marker.txt");
    let session = pane(&sandbox, "no-hint-407", &marker.display().to_string());

    session.paste_text("! cat /definitely-missing-file-407");
    session.send(&["Enter"]);
    session.wait_for(
        "ran `cat /definitely-missing-file-407`",
        std::time::Duration::from_secs(30),
    );
    session.send(&["C-o"]);
    let frame = session.wait_until_painted(std::time::Duration::from_secs(15));
    assert!(
        frame.contains("No such file"),
        "stderr reached the card, which is why this run is not uncertain:\n{frame}"
    );
    assert!(
        !frame.contains("if it needed the terminal"),
        "so it gets no hint:\n{frame}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}

// Verifies: gh #407 slice 2 item 4 - **a run with no interface never tries a
// handoff.** In this tree a `!` line exists only in the interactive composer, which
// requires a tty; `--mode json -p '!vim'` therefore sends the text to the **model**
// (and the mock records it), and the stream carries no cursor-restore sequence
// because no screen was ever torn down.
#[test]
fn a_headless_bang_run_never_tries_a_handoff() {
    let runtime = common::rt();
    let mock = runtime.block_on(common::start_mock(vec![common::Reply::Sse(
        common::sse_text("headless ack"),
    )]));
    let sandbox = common::sandbox("headless-bang-407");
    let output = sandbox.run(Some(&mock), &["--mode", "json", "-p", "!vim notes.md"]);
    let stdout = common::stdout(&output);
    let stderr = common::stderr(&output);
    assert!(
        stdout.contains("headless ack"),
        "the run happened: {stdout}"
    );
    for stream in [&stdout, &stderr] {
        assert!(
            !stream.contains("\x1b[?25h") && !stream.contains("\u{1b}[?25h"),
            "no handoff means no cursor restore in the stream:\n{stream}"
        );
        assert!(
            !stream.contains("handed the terminal"),
            "and no handoff notice:\n{stream}"
        );
    }
    // The bang line is a **prompt**: the model received it, and no shell ran it.
    let bodies = mock.bodies();
    assert!(
        bodies.iter().any(|body| body.contains("!vim notes.md")),
        "the text reached the model as a prompt: {bodies:?}"
    );
}
