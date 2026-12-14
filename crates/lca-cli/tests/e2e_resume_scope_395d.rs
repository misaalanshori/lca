//! Gh #395 slice 4 on a real pane: `Tab` widens `/resume` from this folder to
//! every project, the header says which scope is up, and the wide scope's rows
//! name their project.
//!
//! Two **real** projects in one data home are seeded by the product itself: a
//! headless turn in the sandbox's project, and a second one in a sibling folder
//! (the store keys a project by its canonical path, so the second folder is a
//! second project). Nothing is replicated here - the point of the row is that the
//! listing can name a project it was never opened in.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The second project's folder, beside the sandbox's own.
#[cfg(unix)]
fn other_project(sandbox: &Sandbox) -> std::path::PathBuf {
    let dir = sandbox.root.join("other-project");
    std::fs::create_dir_all(&dir).expect("mkdir other project");
    dir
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
fn tab_widens_the_resume_list_to_every_project_on_a_real_pane() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("seeded"))]));
    let sandbox = sandbox("resume-scope-395d");
    // This project's session, written by the product.
    let seeded = sandbox.run(Some(&mock), &["--model", "zen-free", "-p", "seed here"]);
    assert_eq!(
        seeded.status.code(),
        Some(0),
        "seed stderr: {}",
        stderr(&seeded)
    );
    // Another project, same data home: a real headless turn in a sibling folder.
    let other = other_project(&sandbox);
    sandbox.approve_loopback_net_for(&other);
    let elsewhere = sandbox.run_in(
        &other,
        Some(&mock),
        &["--model", "zen-free", "-p", "seed elsewhere"],
    );
    assert_eq!(
        elsewhere.status.code(),
        Some(0),
        "other-project stderr: {}",
        stderr(&elsewhere)
    );

    let session = Tmux::new("resume-scope-395d");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("test-model", std::time::Duration::from_secs(30));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));
    session.send(&["/resume", "Enter"]);

    // The narrow scope: the header names it, and the other project's session is
    // not in the list.
    let narrow = wait_until(
        &session,
        "painted the current-folder scope",
        std::time::Duration::from_secs(20),
        |frame| frame.contains("scope: current folder"),
    );
    assert!(
        !narrow.contains("other-project"),
        "the narrow scope lists this folder's sessions only:\n{narrow}"
    );

    // `Tab`: the wide scope, its header, and the other project named on the row.
    session.send(&["Tab"]);
    let wide = wait_until(
        &session,
        "widened the list to every project",
        std::time::Duration::from_secs(20),
        |frame| frame.contains("scope: all projects") && frame.contains("other-project"),
    );
    assert!(
        wide.contains("other-project ("),
        "the other project's row carries its project beside the fields:\n{wide}"
    );

    // `Tab` again returns to the narrow scope, on the same header.
    session.send(&["Tab"]);
    wait_until(
        &session,
        "narrowed the list back",
        std::time::Duration::from_secs(20),
        |frame| frame.contains("scope: current folder") && !frame.contains("other-project"),
    );

    session.send(&["Escape"]);
    session.wait_for_gone("tab scope", std::time::Duration::from_secs(15));
    session.send(&["/exit"]);
    session.send(&["Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
