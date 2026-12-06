//! Gh #638: **an unterminated bracketed paste does not freeze the keyboard**, in
//! a real pane over a real pty.
//!
//! The unit rows (`lca-tui`'s `stdin_buffer::paste_tests`) prove the parser: an
//! open paste pends a 500 ms window, the window delivers the text, and `Ctrl+C`
//! inside a paste is an interrupt. This row proves the **path**: the reader loop
//! arms its clock because the buffer answers `pending_timeout_ms`, the flush
//! reaches the composer as a paste, and the bytes after it are the user's again.
//!
//! The paste is fed the way a broken terminal feeds one: the start marker and the
//! text, **with the end marker never sent**. The pane writes literal bytes
//! (`send-keys -l`), so what the parser sees is exactly `\x1b[200~hello` - the
//! shape a dropped `\x1b[201~` leaves behind.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failing assertion.
mod common;

#[cfg(unix)]
use common::*;

// Verifies: gh #638 - the headline defect, end to end. Before the fix the text
// never appeared (the paste never expired and `Ctrl+C` was swallowed with it, so
// the only recovery was killing the process); now the text lands after the
// window, `Ctrl+C` clears the composer, and typing works afterwards.
#[cfg(unix)]
#[test]
fn an_unterminated_paste_expires_and_ctrl_c_still_works() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text_with_usage(
        "unused", 20, 0,
    ))]));
    let sandbox = sandbox("paste-638");
    sandbox.approve_loopback_net(serde_json::json!({}));

    let session = Tmux::new("paste-638");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    // One turn first: a session is *pending* until a record lands, and the exit
    // check at the end reads the log for its `session-end` record.
    session.send(&["say hi", "Enter"]);
    session.wait_for("unused", std::time::Duration::from_secs(30));
    session.wait_settled_for("done", std::time::Duration::from_secs(25));

    // The paste, without its end marker. Literal bytes, so the pty carries the
    // marker itself rather than tmux's own paste machinery.
    session.send_raw_fragmented(&["\u{1b}[200~hello"]);

    // The window is PASTE_IDLE_TIMEOUT_MS (500 ms); the wait is generous because
    // the reader loop's clock is the poll timeout, not a timer of its own.
    let pane = session.wait_for("hello", std::time::Duration::from_secs(10));
    assert!(
        pane.contains("hello"),
        "the paste expired into the composer:\n{pane}"
    );

    // **Ctrl+C works**: with text in the editor it clears, which is a response the
    // frozen build could not produce at all.
    session.send(&["C-c"]);
    let cleared = wait_until(&session, 5, |pane| !pane.contains("hello"));
    assert!(
        cleared.is_some(),
        "Ctrl+C cleared the composer after the paste:\n{}",
        session.capture_with_history()
    );

    // And ordinary typing is input again.
    session.send(&["z"]);
    let typed = session.wait_for("z", std::time::Duration::from_secs(5));
    assert!(typed.contains('z'), "typing works:\n{typed}");

    // Leave: clear the editor ("z"), then `/exit` - deterministic, where the
    // ctrl+c pair depends on the double-press window and is not this row's subject.
    session.send(&["C-c"]);
    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}

/// Poll the pane until `done` holds, returning the pane when it does.
#[cfg(unix)]
fn wait_until(session: &Tmux, seconds: u64, done: impl Fn(&str) -> bool) -> Option<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    loop {
        let pane = session.capture_with_history();
        if done(&pane) {
            return Some(pane);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
