//! Gh #395 slice 4 on a real pane: `Ctrl+R` renames the highlighted session in
//! place, `Escape` puts the row back exactly as it was, and `Enter` writes the
//! name through the store - the session's own `meta.json` carries it afterwards.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The session directory the seeded run wrote (one real headless turn).
#[cfg(unix)]
fn session_dir(sandbox: &common::Sandbox) -> std::path::PathBuf {
    let sessions = sandbox.state_dir().join("sessions");
    let mut stack = vec![sessions];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.join("meta.json").is_file() {
                    return path;
                }
                stack.push(path);
            }
        }
    }
    panic!("no session under {}", sandbox.state_dir().display());
}

/// The selected row's **title**: the text after the `>` cursor cell, up to the
/// right-hand fields (` (N messages, age)`), stripped of the box's left rule.
#[cfg(unix)]
fn selected_row(frame: &str) -> Option<String> {
    frame.lines().find_map(|line| {
        let content = line.split('│').nth(1)?;
        let rest = content.trim_start().strip_prefix('>')?.trim();
        Some(rest.split(" (").next().unwrap_or(rest).trim().to_string())
    })
}

/// Wait for a fact about the pane, bounded, returning the frame that proved it.
#[cfg(unix)]
fn wait_until(
    session: &Tmux,
    what: &str,
    budget: std::time::Duration,
    mut ready: impl FnMut(&str) -> bool,
) -> String {
    let deadline = std::time::Instant::now() + budget;
    loop {
        let frame = session.capture();
        if ready(&frame) {
            return frame;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the pane never {what}:\n{frame}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn ctrl_r_renames_in_place_on_a_real_pane() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("seeded"))]));
    let sandbox = sandbox("resume-rename-395d");
    let seeded = sandbox.run(Some(&mock), &["--model", "zen-free", "-p", "seed"]);
    assert_eq!(
        seeded.status.code(),
        Some(0),
        "seed stderr: {}",
        stderr(&seeded)
    );

    let session = Tmux::new("resume-rename-395d");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("test-model", std::time::Duration::from_secs(30));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));
    session.send(&["/resume", "Enter"]);

    // The row before any rename: the title the store gave the session.
    let before = wait_until(
        &session,
        "listed the seeded session",
        std::time::Duration::from_secs(20),
        |frame| {
            frame.contains("ctrl+r rename")
                && selected_row(frame).is_some_and(|row| !row.is_empty())
        },
    );
    let original = selected_row(&before).expect("a selected row");
    assert!(
        original.starts_with("seed"),
        "the row is the seeded session: {original:?}\n{before}"
    );

    // `Ctrl+R`: the row becomes an input, seeded with the current title.
    session.send(&["C-r"]);
    let editing = wait_until(
        &session,
        "turned the row into a rename input",
        std::time::Duration::from_secs(15),
        |frame| frame.contains("rename: ") && frame.contains("enter save"),
    );
    assert!(
        editing.contains(&format!("rename: {original}")),
        "the draft starts as the title {original:?}:\n{editing}"
    );

    // Type, then `Escape`: the picker is the frame it was, byte for byte.
    session.send(&["scratch that"]);
    session.send(&["Escape"]);
    let after = wait_until(
        &session,
        "left the rename input",
        std::time::Duration::from_secs(15),
        |frame| frame.contains("ctrl+r rename") && !frame.contains("rename: "),
    );
    assert_eq!(
        after, before,
        "escape restored the row (and the frame) exactly"
    );

    // Rename for real: clear the draft, type a name, commit.
    session.send(&["C-r"]);
    session.wait_for("rename: ", std::time::Duration::from_secs(15));
    for _ in 0..original.chars().count() {
        session.send(&["BSpace"]);
    }
    session.send(&["renamed here"]);
    session.wait_for("rename: renamed here", std::time::Duration::from_secs(15));
    session.send(&["Enter"]);
    let renamed = wait_until(
        &session,
        "showed the committed name",
        std::time::Duration::from_secs(20),
        |frame| {
            frame.contains("ctrl+r rename")
                && selected_row(frame).is_some_and(|row| row.starts_with("renamed here"))
        },
    );
    assert!(
        renamed.contains("renamed to 'renamed here'"),
        "the host's notice names what it did:\n{renamed}"
    );

    // The store agrees: the session's own meta carries the new title, so the
    // rename went through the store's API rather than being painted locally.
    let meta = std::fs::read_to_string(session_dir(&sandbox).join("meta.json"))
        .expect("the session's meta");
    let meta: serde_json::Value = serde_json::from_str(&meta).expect("meta json");
    assert_eq!(
        meta.get("title").and_then(|title| title.as_str()),
        Some("renamed here"),
        "meta.json carries the name: {meta}"
    );

    session.send(&["Escape"]);
    session.wait_for_gone("tab scope", std::time::Duration::from_secs(15));
    session.send(&["/exit"]);
    session.send(&["Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
