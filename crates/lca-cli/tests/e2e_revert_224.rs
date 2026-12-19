//! Gh #224 on a real terminal: the revert extension's hooks snapshot a turn
//! that changed files through two different tools (`write` and the `patch`
//! extension), `/diff` shows the unified hunks, and `/revert`'s host modal
//! restores the pre-turn bytes and removes the added file - without touching
//! `.git/index`.
//!
//! The unit rows (`extensions/revert/tests/`) drive the store and diff engine
//! over an in-memory fs and the committed component through `ExtHost`; this is
//! the shipped chain in one pane: tmux -> turn -> hooks -> private store ->
//! `/diff` notice -> `/revert` select modal -> restored workspace.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
fn install_revert_and_patch(sandbox: &Sandbox) {
    // `install_component` writes a one-entry lockfile, so only the revert
    // component goes through it; patch rides as a project-local extension in
    // the trusted project (`.lca/extensions/patch/`), which the loader reads
    // with no lockfile entry.
    sandbox.install_component(
        "revert",
        include_str!("../../../extensions/revert/extension.toml"),
        include_bytes!("../../../extensions/revert/fixtures/component.wasm"),
    );
    let dir = sandbox
        .project()
        .join(".lca")
        .join("extensions")
        .join("patch");
    std::fs::create_dir_all(&dir).expect("mkdir project patch");
    std::fs::write(
        dir.join("extension.toml"),
        include_str!("../../../extensions/patch/extension.toml"),
    )
    .expect("patch manifest");
    std::fs::write(
        dir.join("component.wasm"),
        include_bytes!("../../../extensions/patch/fixtures/component.wasm"),
    )
    .expect("patch component");
}

#[cfg(unix)]
fn checkpoint_exists(sandbox: &Sandbox) -> bool {
    let mut stack = vec![sandbox.state_dir().join("private")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.to_string_lossy().contains("/ckpt/")
                && path.extension().is_some_and(|ext| ext == "json")
            {
                return true;
            }
        }
    }
    false
}

// Verifies: gh #224 AC1-AC4 - a turn that modified `a.txt` through built-in
// `write` and added `b.txt` through the `patch` extension is captured by the
// physical-tree snapshot; `/diff` shows both hunks; the `/revert` select modal
// offers the three choices and picking the latest turn restores the bytes and
// removes the added file; `.git/index` is byte-identical throughout.
#[cfg(unix)]
#[test]
fn changes_from_any_tool_are_captured_by_the_physical_tree_snapshot() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let patch_args = serde_json::to_string(&serde_json::json!({
        "patch_text": "*** Begin Patch\n*** Add File: b.txt\n+new from patch\n*** End Patch"
    }))
    .expect("patch args serialize");
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"a.txt","content":"two\n"}"#,
        )),
        Reply::Sse(sse_tool_call("patch", &patch_args)),
        Reply::Sse(sse_text_with_usage("changed two files", 20, 0)),
    ]));
    let sandbox = sandbox("tui-revert-224");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install_revert_and_patch(&sandbox);
    let project = sandbox.project();
    std::fs::create_dir_all(project.join(".git")).expect("mkdir .git");
    std::fs::write(project.join(".git/index"), b"INDEX-BYTES-224").expect("index");
    std::fs::write(project.join(".git/HEAD"), "ref: refs/heads/main\n").expect("head");
    std::fs::write(project.join("a.txt"), "one\n").expect("a.txt");
    let index_before = std::fs::read(project.join(".git/index")).expect("index read");

    let session = Tmux::new("revert-224");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["change the files", "Enter"]);
    session.wait_for("changed two files", std::time::Duration::from_secs(45));
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "two\n",
        "the write tool changed a.txt"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("b.txt")).unwrap(),
        "new from patch\n",
        "the patch extension added b.txt"
    );

    // Wait for the end-of-turn hook's checkpoint to land in the private store.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !checkpoint_exists(&sandbox) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        checkpoint_exists(&sandbox),
        "the post-turn hook recorded a checkpoint"
    );

    // `/diff` shows the physical change from both tools.
    session.send(&["/diff", "Enter"]);
    let pane = session.wait_for("--- a/a.txt", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("-one") && pane.contains("+two"),
        "a.txt's hunk (write tool):\n{pane}"
    );
    assert!(
        pane.contains("+++ b/b.txt") && pane.contains("+new from patch"),
        "b.txt shown as added (patch tool):\n{pane}"
    );

    // `/revert` opens the host selection modal with all three choices.
    session.send(&["/revert", "Enter"]);
    let pane = session.wait_for("Revert the latest turn", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("Revert everything since the session start"),
        "the since-start choice is offered:\n{pane}"
    );
    assert!(
        pane.contains("Select specific files"),
        "the specific-files choice is offered:\n{pane}"
    );
    // The first option is highlighted; Enter picks "Revert the latest turn".
    session.send(&["Enter"]);
    let pane = session.wait_for("reverted", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("reverted 2 file(s)"),
        "the outcome is announced:\n{pane}"
    );

    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "one\n",
        "a.txt restored to its pre-turn bytes"
    );
    assert!(
        !project.join("b.txt").exists(),
        "b.txt (added during the turn) was removed"
    );
    assert_eq!(
        std::fs::read(project.join(".git/index")).unwrap(),
        index_before,
        ".git/index bytes are identical before and after"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}
