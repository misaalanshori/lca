//! Gh #394 AC4 on a real terminal: branching back in `/tree` asks whether to
//! restore the code state before that turn or keep the files, and the revert
//! extension's `to-turn` command restores through the same command dispatch the
//! slash `/revert` uses.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
fn install_revert(sandbox: &Sandbox) {
    sandbox.install_component(
        "revert",
        include_str!("../../../extensions/revert/extension.toml"),
        include_bytes!("../../../extensions/revert/fixtures/component.wasm"),
    );
}

// Verifies: gh #394 AC4 - in a real pane, `/tree` branching back to turn 1
// offers both options; choosing Restore runs `revert.revert to-turn 1`, announces
// the outcome, removes files added after that turn, and restores its exact bytes.
#[cfg(unix)]
#[test]
fn a_real_tree_branch_back_restores_through_the_revert_extension() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"a.txt","content":"two\n"}"#,
        )),
        Reply::Sse(sse_text_with_usage("answer one", 20, 0)),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"a.txt","content":"three\n"}"#,
        )),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"b.txt","content":"new\n"}"#,
        )),
        Reply::Sse(sse_text_with_usage("answer two", 20, 0)),
    ]));
    let sandbox = sandbox("revert-394-restore");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install_revert(&sandbox);
    let project = sandbox.project();
    std::fs::write(project.join("a.txt"), "one\n").expect("a.txt");

    let session = Tmux::new("revert-394-restore");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["first turn", "Enter"]);
    session.wait_for("answer one", std::time::Duration::from_secs(45));
    session.send(&["second turn", "Enter"]);
    session.wait_for("answer two", std::time::Duration::from_secs(45));
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "three\n"
    );
    assert!(project.join("b.txt").exists());

    session.send(&["/tree", "Enter"]);
    session.wait_for("Message branches", std::time::Duration::from_secs(20));
    session.send(&["Home", "Enter"]);
    let pane = session.wait_for(
        "Restore code to that turn's checkpoint",
        std::time::Duration::from_secs(20),
    );
    assert!(
        pane.contains("Keep the files as they are"),
        "both choices are offered:\n{pane}"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "three\n",
        "nothing changes before the choice"
    );

    session.send(&["Enter"]);
    let pane = session.wait_for(
        "the state before turn 1",
        std::time::Duration::from_secs(30),
    );
    assert!(
        pane.contains("reverted 2 file(s)"),
        "the outcome is announced:\n{pane}"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "one\n",
        "a.txt is back to its pre-turn-1 bytes"
    );
    assert!(
        !project.join("b.txt").exists(),
        "b.txt was added after turn 1 and is removed"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}

// Verifies: gh #394 AC4 - without the revert extension, choosing Restore is
// refused by name and does not branch; Keep files still works and leaves the
// workspace untouched.
#[cfg(unix)]
#[test]
fn a_real_branch_back_without_revert_refuses_restore_and_keeps_working() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text_with_usage("answer one", 20, 0)),
        Reply::Sse(sse_text_with_usage("answer two", 20, 0)),
    ]));
    let sandbox = sandbox("revert-394-missing");
    sandbox.approve_loopback_net(serde_json::json!({}));
    let project = sandbox.project();
    std::fs::write(project.join("a.txt"), "original\n").expect("a.txt");

    let session = Tmux::new("revert-394-missing");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["first turn", "Enter"]);
    session.wait_for("answer one", std::time::Duration::from_secs(45));
    session.send(&["second turn", "Enter"]);
    session.wait_for("answer two", std::time::Duration::from_secs(45));

    session.send(&["/tree", "Enter"]);
    session.wait_for("Message branches", std::time::Duration::from_secs(20));
    session.send(&["Home", "Enter"]);
    session.wait_for(
        "Restore code to that turn's checkpoint",
        std::time::Duration::from_secs(20),
    );
    session.send(&["Enter"]);
    let pane = session.wait_for(
        "no checkpoint extension installed — install revert to restore code",
        std::time::Duration::from_secs(20),
    );
    assert!(
        !pane.contains("branched at"),
        "the refused restore did not branch:\n{pane}"
    );

    // Keep files still branches and leaves the workspace alone.
    session.send(&["/tree", "Enter"]);
    session.wait_for("Message branches", std::time::Duration::from_secs(20));
    session.send(&["Home", "Enter"]);
    session.wait_for(
        "Restore code to that turn's checkpoint",
        std::time::Duration::from_secs(20),
    );
    session.send(&["Down", "Enter"]);
    let pane = session.wait_for(
        "kept the files as they are",
        std::time::Duration::from_secs(20),
    );
    assert!(
        pane.contains("branched at"),
        "the branch proceeded with files kept:\n{pane}"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "original\n",
        "the workspace was untouched"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}

// Verifies: gh #667 + gh #676 on a real terminal - after branching back to turn
// 2 and continuing as turn 3', selecting 3' in `/tree` (user-only filter) and
// choosing Restore restores the exact pre-3' workspace bytes (v3), not the
// abandoned turn 3's pre-state (v2), and the notice names branch-local turn 3.
#[cfg(unix)]
#[test]
fn a_real_branch_then_continue_then_branch_back_restores_the_branch_local_pre_state() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"a.txt","content":"v1\n"}"#,
        )),
        Reply::Sse(sse_text_with_usage("answer one", 20, 0)),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"a.txt","content":"v2\n"}"#,
        )),
        Reply::Sse(sse_text_with_usage("answer two", 20, 0)),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"a.txt","content":"v3\n"}"#,
        )),
        Reply::Sse(sse_text_with_usage("answer three", 20, 0)),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"a.txt","content":"v3b\n"}"#,
        )),
        Reply::Sse(sse_text_with_usage("answer three prime", 20, 0)),
    ]));
    let sandbox = sandbox("revert-667-branch");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install_revert(&sandbox);
    let project = sandbox.project();
    std::fs::write(project.join("a.txt"), "v0\n").expect("a.txt");

    let session = Tmux::new("revert-667-branch");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["turn one", "Enter"]);
    session.wait_for("answer one", std::time::Duration::from_secs(60));
    session.wait_for("done", std::time::Duration::from_secs(30));
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "v1\n"
    );

    session.send(&["turn two", "Enter"]);
    session.wait_for("answer two", std::time::Duration::from_secs(60));
    session.wait_for("done", std::time::Duration::from_secs(30));
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "v2\n"
    );

    session.send(&["turn three", "Enter"]);
    session.wait_for("answer three", std::time::Duration::from_secs(60));
    session.wait_for("done", std::time::Duration::from_secs(30));
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "v3\n"
    );

    // Branch back to turn 2 keeping files: the workspace stays at v3.
    session.send(&["/tree", "Enter"]);
    session.wait_for("Message branches", std::time::Duration::from_secs(20));
    session.send(&["f"]);
    session.wait_for("(no-tools)", std::time::Duration::from_secs(10));
    session.send(&["f"]);
    session.wait_for("(user-only)", std::time::Duration::from_secs(10));
    session.send(&["Home", "Down", "Enter"]);
    session.wait_for(
        "Restore code to that turn's checkpoint",
        std::time::Duration::from_secs(20),
    );
    session.send(&["Down", "Enter"]);
    session.wait_for(
        "kept the files as they are",
        std::time::Duration::from_secs(20),
    );
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "v3\n",
        "branching to turn 2 kept the files"
    );

    // Continue as 3': its pre-turn snapshot is v3, then it writes v3b.
    session.send(&["turn three prime", "Enter"]);
    session.wait_for("answer three prime", std::time::Duration::from_secs(60));
    session.wait_for("done", std::time::Duration::from_secs(30));
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "v3b\n"
    );

    // User-only tree now has u1, u2, 3': Home + Down + Down selects 3'.
    session.send(&["/tree", "Enter"]);
    session.wait_for("Message branches", std::time::Duration::from_secs(20));
    session.send(&["f"]);
    session.wait_for("(no-tools)", std::time::Duration::from_secs(10));
    session.send(&["f"]);
    session.wait_for("(user-only)", std::time::Duration::from_secs(10));
    session.send(&["Home", "Down", "Down", "Enter"]);
    session.wait_for(
        "Restore code to that turn's checkpoint",
        std::time::Duration::from_secs(20),
    );
    session.send(&["Enter"]);
    let pane = session.wait_for(
        "the state before turn 3",
        std::time::Duration::from_secs(30),
    );
    assert!(
        pane.contains("reverted 1 file(s)"),
        "the branch-local restore announced its result:\n{pane}"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "v3\n",
        "3' restores its exact pre-state v3, not abandoned turn 3's v2"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}

// Verifies: gh #728 - in a real pane, `/revert latest` refuses a hand edit to a
// file the turn changed (listing it), `/revert latest --force` restores it, and
// `/revert undo` brings the hand edit back.
#[cfg(unix)]
#[test]
fn a_forced_revert_can_be_undone() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"a.txt","content":"turn\n"}"#,
        )),
        Reply::Sse(sse_text_with_usage("answer one", 20, 0)),
    ]));
    let sandbox = sandbox("revert-394-undo");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install_revert(&sandbox);
    let project = sandbox.project();
    std::fs::write(project.join("a.txt"), "old\n").expect("a.txt");

    let session = Tmux::new("revert-394-undo");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    session.send(&["change a", "Enter"]);
    session.wait_for("answer one", std::time::Duration::from_secs(45));
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "turn\n"
    );
    // Wait for the end-of-turn checkpoint hook to land.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        let mut found = false;
        let mut stack = vec![sandbox.state_dir().join("private")];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.to_string_lossy().contains("/ckpt/") {
                    found = true;
                }
            }
        }
        if found {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    std::fs::write(project.join("a.txt"), "hand edit\n").expect("hand edit");

    session.send(&["/revert latest", "Enter"]);
    let pane = session.wait_for(
        "changed after the latest turn",
        std::time::Duration::from_secs(30),
    );
    assert!(
        pane.contains("a.txt (edited)") && pane.contains("/revert latest --force"),
        "the conflict is listed:\n{pane}"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "hand edit\n",
        "the refused revert changed nothing"
    );

    session.send(&["/revert latest --force", "Enter"]);
    let pane = session.wait_for(
        "reverted 1 file(s) to the state before the latest turn",
        std::time::Duration::from_secs(30),
    );
    assert!(pane.contains("/revert undo"), "{pane}");
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "old\n"
    );

    session.send(&["/revert undo", "Enter"]);
    session.wait_for(
        "brought back 1 file(s) from before the last revert",
        std::time::Duration::from_secs(30),
    );
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "hand edit\n",
        "undo brought the hand edit back"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}
