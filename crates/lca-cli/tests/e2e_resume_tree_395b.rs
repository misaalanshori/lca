//! Gh #395 slice 2 on a real pane: `/resume` threads a real fork under its
//! parent, a query flattens the list, and clearing the query restores the tree
//! with the cursor still on the session it was on.
//!
//! The fork is a **real** one, made by the product (`--fork` clones the parent's
//! tip and records the `fork-point`), so the linkage the picker reads is the one
//! a user's `/fork` writes - not a fixture's idea of it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
#[test]
fn a_fork_threads_under_its_parent_and_a_query_flattens_then_restores_it() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text("parent turn")),
        Reply::Sse(sse_text("fork turn")),
    ]));
    let sandbox = sandbox("resume-tree-395b");

    // The parent, named so the fork's default title is readable
    // (`Fork of <parent>`), then a real fork of its tip. Both ids are fixed so
    // the row can assert the cursor's session without walking the store.
    let parent = sandbox.run(
        Some(&mock),
        &[
            "--model",
            "zen-free",
            "--session-id",
            "parent-395b",
            "--name",
            "Parser work",
            "-p",
            "start",
        ],
    );
    assert_eq!(
        parent.status.code(),
        Some(0),
        "parent stderr: {}",
        String::from_utf8_lossy(&parent.stderr)
    );
    let child = sandbox.run(
        Some(&mock),
        &[
            "--model",
            "zen-free",
            "--fork",
            "parent-395b",
            "--session-id",
            "child-395b",
            "-p",
            "forked",
        ],
    );
    assert_eq!(
        child.status.code(),
        Some(0),
        "fork stderr: {}",
        String::from_utf8_lossy(&child.stderr)
    );

    // The interface, on the same project: `/resume` lists both.
    let session = Tmux::new("resume-tree-395b");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("test-model", std::time::Duration::from_secs(30));
    session.send(&["/resume", "Enter"]);
    session.wait_for("└─ Fork of Parser work", std::time::Duration::from_secs(30));
    let frame = session.capture();
    assert!(
        frame.contains("Parser work"),
        "the parent is a root row:\n{frame}"
    );
    assert!(
        frame.contains("└─ Fork of Parser work"),
        "the fork is threaded under it with a connector:\n{frame}"
    );

    // A query that matches only the fork: the list flattens, no connectors.
    session.send(&["fork of"]);
    session.wait_for("> Fork of Parser work", std::time::Duration::from_secs(15));
    let flat = session.capture();
    assert!(
        !flat.contains("├─") && !flat.contains("└─"),
        "a query paints the flat scored list, not a filtered tree:\n{flat}"
    );

    // Clearing it restores the tree **with the cursor still on the fork** -
    // the last row, which an index carried across the change would not reach.
    for _ in 0.."fork of".len() {
        session.send(&["BSpace"]);
    }
    session.wait_for(
        "> └─ Fork of Parser work",
        std::time::Duration::from_secs(15),
    );
    let restored = session.capture();
    assert!(
        restored.contains("└─ Fork of Parser work"),
        "the tree is back:\n{restored}"
    );

    // The picker owns the keyboard until it is dismissed, and the close is
    // awaited as a **fact** (its hint row leaving the pane) rather than slept
    // through: `/exit` typed into a still-open picker is a query, and an
    // `Escape` followed immediately by `/exit` can arrive in one read as an
    // `ESC`-prefixed chord.
    session.send(&["Escape"]);
    session.wait_for_gone("type to filter", std::time::Duration::from_secs(15));
    session.send(&["/exit"]);
    session.send(&["Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
