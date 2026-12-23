//! GitHub #403 gap 1: a transcript replacement must not keep the previous
//! transcript's selection.
//!
//! The bug: `clear_selection` fired on a picker press only, so every path
//! that replaces the transcript - a `/resume` switch, a `/tree` branch jump,
//! a fork, a clone, an import - left the previous transcript's selection
//! rectangles painted over rows that now hold different text. A selection is
//! in *content* coordinates, so a copy after the replacement handed back
//! bytes from a transcript that no longer existed: a wrong-data path, not
//! just a stale highlight.
//!
//! The fix is a seam rather than five call sites: `Transcript::generation`
//! moves only when the transcript is *cleared*, and the run loop resets the
//! selection whenever it sees a new value. Appends (streaming deltas),
//! resizes, and marker repaints leave the generation alone, so a selection
//! over unchanged rows survives - the mirror-image bug the brief warns about.
//!
//! This file pins the mechanism from outside the crates: the seam exists, it
//! is the only thing that clears, and the reset clears the multi-click run as
//! well as the rectangles. The behavioural bite-proof lives beside the logic
//! in `crates/lca-ui/src/run_selection_tests.rs` (removing the reset fails
//! five of seven rows by name); this one guards against the fix being
//! refactored away while those rows are moved or renamed.

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

#[test]
fn the_only_transcript_replacement_bumps_a_generation() {
    let transcript = read("crates/lca-ui/src/transcript/mod.rs");

    // `clear` is the replacement, and it is the only thing that bumps.
    let clear_start = transcript
        .find("pub fn clear(&mut self) {")
        .expect("Transcript::clear exists");
    let clear_body = &transcript[clear_start..];
    let clear_end = clear_body.find("\n    }\n").expect("clear has a body");
    assert!(
        clear_body[..clear_end].contains("self.generation = self.generation"),
        "Transcript::clear must bump the generation: that bump is what tells \
         the run loop a selection no longer addresses live rows (gh #403)"
    );

    // And the accessor the loop reads exists.
    assert!(
        transcript.contains("pub fn generation(&self) -> u64"),
        "Transcript::generation() is the seam's reader"
    );

    // Appends must NOT bump it: a streaming delta keeps the earlier rows
    // exactly where they were, so the user's selection over them stays
    // valid. This is the mirror-image half of the contract.
    for append in ["fn push_notice", "fn push_raw", "fn push_user"] {
        if let Some(at) = transcript.find(&format!("pub fn {append}"))
            && let Some(end) = transcript[at..].find("\n    }\n")
            && transcript[at..at + end].contains("self.generation =")
        {
            panic!("{append} must not bump the generation: an append does not replace rows");
        }
    }
}

#[test]
fn the_reset_clears_the_click_run_too() {
    let alt = crate::module_text("crates/lca-tui/src/engine/alt_screen.rs");
    let start = alt
        .find("pub fn reset_text_selection(&mut self) {")
        .expect("AltScreenRenderer::reset_text_selection exists (gh #403 gap 1)");
    let body = &alt[start..];
    let end = body.find("\n    }\n").expect("the reset has a body");
    let reset = &body[..end];

    // pi's `resetTextSelection()` drops the selection *and* `lastClick`.
    // Leaving `click_count` at 2 or 3 lets the next single click continue the
    // old run and select a word or a whole line the user never asked for.
    for required in [
        "self.selection.clear()",
        "self.click_count = 0",
        "self.last_click = None",
    ] {
        assert!(
            reset.contains(required),
            "the reset must include `{required}`; a selection is more than \
             rectangles, and a stale click run corrupts the next gesture"
        );
    }
}

#[test]
fn the_run_loop_resets_at_one_seam_not_at_call_sites() {
    let run = read("crates/lca-ui/src/run.rs");
    let selection = read("crates/lca-ui/src/run_selection.rs");

    // The decision is a function, so the loop and the tests answer it the
    // same way, and the comparison is not buried in the loop body.
    assert!(
        selection.contains("fn reset_selection_if_replaced("),
        "the seam decision must be one function (gh #403 gap 1)"
    );
    assert!(
        run.contains("reset_selection_if_replaced("),
        "the run loop must call the seam"
    );

    // The seam compares a generation rather than being sprinkled over the
    // five replacement paths: four call sites is how the fifth gets missed.
    assert!(
        selection.contains("chat.transcript.generation()"),
        "the seam decides on the transcript generation, not on which command ran"
    );
}

// ---------------------------------------------------------------------------
// gh #403 gap 2: every exit tells you how to come back.
//
// The fullscreen-exit path already named the session id (gh #82), but a user who
// quit any other way got nothing - so "how do I get back to this?" had no answer
// in the transcript. The fix prints a pasteable resume command on exit.
//
// The whole difficulty is **conditional honesty**: a hint shown when the command
// would fail is worse than no hint, because it teaches the user the tool lies. So
// the formatter is one function with three gates, and these rows pin the gates
// rather than the wording:
//
//   1. a TTY (a piped/headless run must gain zero bytes - scripted users parse it)
//   2. a session that was actually saved (a run that died before `session-start`
//      has no id to resume)
//   3. a non-default session dir gets shell-quoted, so the printed line is
//      pasteable on a path with spaces
//
// One formatter, not two: the fullscreen hint and the exit hint call the same
// function, which is the #456 one-copy rule.
// ---------------------------------------------------------------------------

// Verifies: gh #403 gap 2 - **one formatter.** The fullscreen-exit hint (gh #82)
// and the new exit hint must come from the same function; two `format!`s drift.
#[test]
fn the_resume_hint_has_exactly_one_formatter() {
    let ui_run = read("crates/lca-ui/src/run_screen.rs");

    // The formatter lives in the interface (its own module, split for the file
    // ceiling), which both crates can reach.
    let formatter = read("crates/lca-ui/src/resume_command.rs");
    assert!(
        formatter.contains("pub fn resume_command("),
        "the one formatter is `lca_ui::resume_command::resume_command`"
    );
    // The gh #82 fullscreen hint must call it rather than spell its own line.
    let fullscreen = ui_run
        .find("fn exit_hint(")
        .expect("the gh #82 hint exists");
    let body = &ui_run[fullscreen..];
    let end = body.find("\n}\n").unwrap_or(body.len());
    assert!(
        body[..end].contains("resume_command("),
        "the fullscreen hint reuses the one formatter"
    );
    // Neither call site builds the line itself.
    let cli_close = read("crates/lca-cli/src/tui/close.rs");
    for (name, source) in [
        ("lca-ui/src/run_screen.rs", &ui_run),
        ("lca-cli/src/tui/close.rs", &cli_close),
    ] {
        assert!(
            !source.contains("resume with: lca"),
            "{name} must not spell the hint itself - it calls the one formatter"
        );
    }
    assert!(
        cli_close.contains("exit_resume_hint("),
        "the CLI exit path calls the shared formatter"
    );
    // Gh #403 gap 5 (item 3 of the slice-4 audit): the crash notice is the third
    // caller. It existed as a slot with no copy until the next-launch notice, so the
    // question was "does the crash path use this formatter or its own string?" - the
    // answer must be this one, and the row is the receipt.
    let crash = read("crates/lca-cli/src/crash_notice.rs");
    assert!(
        crash.contains("lca_ui::resume_command::resume_command("),
        "the crash notice calls the one formatter, not a second format!"
    );
    assert!(
        !crash.contains("\"lca --resume") && !crash.contains("resume with: lca"),
        "lca-cli/src/crash_notice.rs must not spell the command itself"
    );
}

// Verifies: gh #403 gap 2 - **gate 1: a TTY.** A piped run must gain no bytes.
// The CLI exit path asks `IsTerminal` on stdout before printing anything.
#[test]
fn the_exit_hint_requires_a_tty_stdout() {
    let close = read("crates/lca-cli/src/tui/close.rs");
    assert!(
        close.contains("is_terminal()"),
        "the exit path checks that stdout is a terminal before building the hint"
    );
    // The check and the formatter call are in the same function, so the guard
    // cannot drift away from the print it protects.
    let seam = close
        .find("fn exit_resume_hint(")
        .expect("the hint builder exists");
    let body = &close[seam..];
    let end = body.find("\n    }\n").unwrap_or(body.len());
    assert!(
        body[..end].contains("is_terminal()"),
        "the TTY check is inside the builder, beside the call it guards"
    );
    // Gate 2 is a filesystem question, not "does an id exist": a lazy session
    // has an id from the moment the interface opens but no log until the first
    // record, and `SessionStore::close` uses this same test. It lives in the
    // named helper rather than inline, because "which session does this name?"
    // is a rule with two answers (the ended one, else the newest written tab) and
    // a rule inside an `if` chain can only be tested by driving a whole terminal.
    assert!(
        body[..end].contains("exit_session("),
        "the builder asks the named helper which session to name"
    );
    let helper = close
        .find("fn exit_session(")
        .expect("the session-choice helper exists");
    let helper_body = &close[helper..];
    let helper_end = helper_body.find("\n}\n").unwrap_or(helper_body.len());
    assert!(
        helper_body[..helper_end].contains("log_path().is_file()"),
        "the hint asks whether the session was actually written"
    );
}

// Verifies: gh #403 gap 2 - **gate 3: shell quoting.** The formatter quotes a
// non-default session dir, and leaves the default alone so the common command
// stays clean.
#[test]
fn a_non_default_session_dir_is_shell_quoted() {
    let source = read("crates/lca-ui/src/resume_command.rs");
    assert!(
        source.contains("fn shell_quote("),
        "the quoting helper exists"
    );
    let start = source
        .find("pub fn resume_command(")
        .expect("the formatter exists");
    let body = &source[start..];
    let end = body.find("\n}\n").unwrap_or(body.len());
    let body = &body[..end];
    assert!(
        body.contains("shell_quote"),
        "the formatter routes the dir through a quoting helper: {body}"
    );
}

// Verifies: gh #403 gap 2 - **gate 2: the session was really saved.** The exit
// hint is printed after `close()`, which is what actually persists; printing
// before it would advertise sessions that a failed close never wrote.
#[test]
fn the_hint_is_printed_after_the_session_is_closed() {
    let close = read("crates/lca-cli/src/tui/close.rs");
    let body = close
        .find("pub(super) fn close(&self)")
        .expect("the close-out exists");
    let tail = &close[body..];
    let written = tail
        .find("self.store.close(&session)")
        .expect("close persists each opened session");
    let hint = tail
        .find("exit_resume_hint()")
        .expect("the hint is built in this seam");
    assert!(
        written < hint,
        "the hint follows the save: a session that failed to write must not be advertised"
    );
    // And nothing else prints it, so the seam cannot be bypassed by a call site.
    //
    // Gh #543: the row now reads the whole `tui` module, because a partition
    // (`cells.rs`, `open.rs`) is a call site too and a check against one
    // *filename* would read as health while a print sat next door. The file that
    // legitimately owns the print is `close.rs`, so it is the one file excluded -
    // the property is exactly "every other file in the entry path is silent",
    // which is what the original single-file check meant with one file in the
    // module. (`close.rs` is asserted to hold it, positively, just above: the
    // hint is built and printed through `exit_resume_hint`.)
    let others: Vec<String> = crate::module_sources("crates/lca-cli/src/tui/mod.rs")
        .into_iter()
        .filter(|(path, _)| !path.ends_with("/close.rs"))
        .map(|(_, text)| text)
        .collect();
    assert!(!others.is_empty(), "the walk found the entry path's files");
    for text in &others {
        assert!(
            !text.contains("println!(\"{hint}\")"),
            "the print lives in close(), not at the exit call sites"
        );
    }
}

// Verifies: gh #403 gap 2 - **the id comes from the save, not the launcher.** The
// hint names the session that was actually written, reached through the opened
// set, so a `/tree` branch switch or a `/resume` inside the session names the
// session the user was last in rather than the one they started in.
#[test]
fn the_hint_names_the_session_that_was_saved() {
    let source = read("crates/lca-cli/src/tui/close.rs");
    let seam = source
        .find("fn exit_resume_hint(")
        .expect("the hint builder exists");
    let body = &source[seam..];
    let end = body.find("\n    }\n").unwrap_or(body.len());
    // `self` and the field are on separate lines (rustfmt splits a long
    // method chain), so match the field name rather than one spelling of the
    // access.
    assert!(
        body[..end].contains("current_session"),
        "the exit hint reads the session the run ended in, not the launch argument"
    );
    assert!(
        !body[..end].contains("resume:"),
        "and not the launch argument, which may name a session already left"
    );
}

// Verifies: gh #403 gap 2 - **and a tab that was never written does not silence
// the hint.** `Ctrl+T` mints a pending session (gh #122 writes nothing until the
// first record), so "the session the run ended in" fails the written-gate while
// the tab the user came from is on disk. Measured on a pane before the fix: a
// turn, `Ctrl+T`, `Ctrl+C` twice printed nothing at all. The builder must consult
// the sessions this run opened, newest first, so the rule is the walked set and
// not just the live one.
#[test]
fn a_pending_ended_session_still_names_the_saved_tab() {
    let source = read("crates/lca-cli/src/tui/close.rs");
    let seam = source
        .find("fn exit_resume_hint(")
        .expect("the hint builder exists");
    let body = &source[seam..];
    let end = body.find("\n    }\n").unwrap_or(body.len());
    assert!(
        body[..end].contains("opened_sessions"),
        "the builder walks the sessions this run opened: a pending tab must not \
         silence a hint for work that was saved"
    );
    assert!(
        body[..end].contains(".rev()"),
        "newest first: the most recent tab is the one a user means"
    );
    assert!(
        body[..end].contains("exit_session("),
        "and the choice itself is the named helper, so its rule is unit-tested"
    );
}
