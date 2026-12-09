//! Lazy session creation (gh #122, EFG-034): launch-and-quit
//! writes no session directory; the first user record creates it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

// Verifies: gh #122 - opening the TUI and quitting without a message
// leaves no session directory behind.
#[cfg(unix)]
#[test]
fn launch_and_quit_writes_no_session_directory() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let sandbox = sandbox("lazy-quit");
    let session = Tmux::new("lazy-quit");
    session.spawn(&sandbox, None, false, &[], &[]);
    // The orientation header shows from the working directory even
    // with nothing replayed (gh #122).
    session.wait_for("[session in", std::time::Duration::from_secs(30));
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));

    let sessions = sandbox.state_dir().join("sessions");
    let mut logs = Vec::new();
    if sessions.is_dir() {
        let mut stack = vec![sessions];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("read dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.file_name().is_some_and(|name| name == "log.jsonl") {
                    logs.push(path);
                }
            }
        }
    }
    assert!(logs.is_empty(), "no session log was written: {logs:?}");
}

// Verifies: gh #403 gap 4 (item 5 of the audit) - **a `/reload` that lands before
// the session's first record must not rebuild against a session that does not
// exist yet.**
//
// Gh #122 made the session *lazy*: it has an id from the moment the interface
// opens and no log until the first record. `/reload` rebuilds the extension
// registry, the compaction backend and the provider binding for
// `current_session`'s id, so the pending state is what it has to survive. The
// two observable halves: the reload reports success (it did not fail on a
// missing session), and it does not materialize one - a reload that wrote a log
// would hand the user an empty session in their resume list.
#[cfg(unix)]
#[test]
fn a_reload_before_the_first_record_writes_no_session() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let sandbox = sandbox("lazy-reload");
    let session = Tmux::new("lazy-reload");
    session.spawn(&sandbox, None, false, &[], &[]);
    session.wait_for("[session in", std::time::Duration::from_secs(30));

    // Nothing has been submitted, so no `session-start` record exists.
    session.send(&["/reload", "Enter"]);
    let frame = session.wait_for("reloaded:", std::time::Duration::from_secs(20));
    assert!(
        !frame.contains("reload failed"),
        "a pending session is a session it can rebuild against:\n{frame}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));

    let sessions = sandbox.state_dir().join("sessions");
    let mut logs = Vec::new();
    let mut stack = vec![sessions];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|name| name == "log.jsonl") {
                logs.push(path);
            }
        }
    }
    assert!(
        logs.is_empty(),
        "the reload wrote no session log either: {logs:?}"
    );
}
