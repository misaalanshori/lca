//! Real-terminal rows for gh #661 and gh #672: a background turn keeps its
//! owner identity for revert checkpoints, and a visible-tab model cycle records
//! into the visible tab's session log, never the background turn's log.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
fn poll_until<T>(timeout: std::time::Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "condition did not hold within {timeout:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
}

#[cfg(unix)]
fn session_log_for(state: &std::path::Path, needle: &str) -> Option<(std::path::PathBuf, String)> {
    let mut found = Vec::new();
    fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.file_name().is_some_and(|name| name == "log.jsonl") {
                found.push(path);
            }
        }
    }
    walk(state, &mut found);
    for path in found {
        if let Ok(text) = std::fs::read_to_string(&path)
            && text.contains(needle)
        {
            return Some((path, text));
        }
    }
    None
}

#[cfg(unix)]
fn ckpt_dirs(state: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == "ckpt")
                    && std::fs::read_dir(&path)
                        .map(|mut entries| entries.next().is_some())
                        .unwrap_or(false)
                {
                    out.push(path.clone());
                }
                walk(&path, out);
            }
        }
    }
    walk(state, &mut out);
    out
}

// Verifies: gh #661 - a turn started in Tab 0 and allowed to finish after the
// reader switched to Tab 1 records its revert checkpoint under Session A, not
// Session B; `/revert latest` in Tab 0 restores the file the background turn
// changed.
#[cfg(unix)]
#[test]
fn a_background_turns_revert_checkpoint_lands_on_its_own_tab_after_a_tab_switch() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // Seed turn: gives Tab 0 a breadcrumb so the tab switch is observable.
        Reply::Sse(sse_text_with_usage("seed answer", 10, 0)),
        // Background turn: write a file, then hold the turn open in a shell.
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"a.txt","content":"two\n"}"#,
        )),
        Reply::Sse(sse_tool_call("shell", r#"{"command":"sleep 4"}"#)),
        Reply::Sse(sse_text_with_usage("background answer", 20, 0)),
    ]));
    let sandbox = sandbox("tab-ownership-661-revert");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component(
        "revert",
        include_str!("../../../extensions/revert/extension.toml"),
        include_bytes!("../../../extensions/revert/fixtures/component.wasm"),
    );
    let project = sandbox.project();
    std::fs::write(project.join("a.txt"), "one\n").expect("a.txt");

    let session = Tmux::new("tab-ownership-661-revert");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["seed turn", "Enter"]);
    session.wait_for("seed answer", std::time::Duration::from_secs(45));
    session.wait_settled_for("done", std::time::Duration::from_secs(25));
    session.send(&["C-t"]);
    let _ = session.wait_settled_for("untitled", std::time::Duration::from_secs(10));
    session.send(&["M-1"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));

    session.send(&["change the file", "Enter"]);
    poll_until(std::time::Duration::from_secs(30), || {
        (std::fs::read_to_string(project.join("a.txt")).ok()?.trim() == "two").then_some(())
    });
    // The shell tool is now holding the turn open; switch to the idle tab.
    session.send(&["M-2"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));
    // Tab 0's turn finishes in the background (its log receives the reply).
    let (log_path, _) = poll_until(std::time::Duration::from_secs(45), || {
        session_log_for(&sandbox.state_dir(), "background answer")
    });
    let owner_id = log_path
        .parent()
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str())
        .expect("owner session id")
        .to_string();
    // Wait for the post-turn checkpoint to land on disk.
    let dirs = poll_until(std::time::Duration::from_secs(20), || {
        let dirs = ckpt_dirs(&sandbox.state_dir().join("private"));
        (!dirs.is_empty()).then_some(dirs)
    });
    assert_eq!(
        dirs.len(),
        1,
        "exactly one session has a checkpoint: {dirs:?}"
    );
    assert!(
        dirs[0].to_string_lossy().contains(&owner_id),
        "the checkpoint belongs to Session A ({owner_id}), not the visible tab: {:?}",
        dirs[0]
    );

    // Return to Tab 0 and restore through the real revert extension.
    session.send(&["M-1"]);
    session.send(&["/revert latest", "Enter"]);
    let pane = session.wait_for(
        "reverted 1 file(s) to the state before the latest turn",
        std::time::Duration::from_secs(30),
    );
    assert!(
        pane.contains("a.txt"),
        "the restore names the restored file:\n{pane}"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "one\n",
        "Tab 0's checkpoint restored the pre-turn bytes"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(20));
}

// Verifies: gh #672 - Ctrl+P while Tab 1 is visible and Tab 0 runs a background
// turn records `model-change` and `meta.model` in Tab 1's log only; Tab 0's
// log and metadata stay on the model its turn started with.
#[cfg(unix)]
#[test]
fn cycling_the_model_in_the_visible_tab_records_the_change_in_the_visible_tabs_session_log() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"sleep 4"}"#)),
        Reply::Sse(sse_text_with_usage("background finished", 20, 0)),
    ]));
    let sandbox = sandbox("tab-ownership-672-model");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.write_credentials(
        "openai-compatible",
        serde_json::json!({ "models": "second-model" }),
    );

    let session = Tmux::new("tab-ownership-672-model");
    session.spawn(
        &sandbox,
        Some(&mock),
        true,
        &[("OPENAI_MODEL", "first-model")],
        &["--yolo"],
    );
    session.wait_for(
        "openai-compatible/first-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["C-t"]);
    let _ = session.wait_settled_for("untitled", std::time::Duration::from_secs(10));
    session.send(&["M-1"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));
    session.send(&["start a long turn", "Enter"]);
    let _ = session.wait_for("sleep 4", std::time::Duration::from_secs(30));
    // Switch away while the turn runs, then cycle the model in the visible tab.
    session.send(&["M-2"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));
    session.send(&["C-p"]);
    session.wait_for(
        "openai-compatible/second-model",
        std::time::Duration::from_secs(15),
    );

    // Tab 0's turn finishes in the background.
    poll_until(std::time::Duration::from_secs(45), || {
        session_log_for(&sandbox.state_dir(), "background finished")
    });
    let (owner_log, owner_text) = poll_until(std::time::Duration::from_secs(20), || {
        session_log_for(&sandbox.state_dir(), "start a long turn")
    });
    let (visible_log, visible_text) = poll_until(std::time::Duration::from_secs(20), || {
        let mut found = None;
        fn walk(dir: &std::path::Path, found: &mut Option<(std::path::PathBuf, String)>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.file_name().is_some_and(|name| name == "log.jsonl")
                    && let Ok(text) = std::fs::read_to_string(&path)
                    && text.contains(r#""t":"model-change""#)
                {
                    *found = Some((path, text));
                }
            }
        }
        walk(&sandbox.state_dir(), &mut found);
        found
    });
    assert_ne!(owner_log, visible_log, "two distinct session logs");
    assert!(
        !owner_text.contains(r#""t":"model-change""#),
        "the background turn's log received no model-change:\n{owner_text}"
    );
    assert!(
        visible_text.contains("second-model"),
        "the visible tab's log carries the cycle record:\n{visible_text}"
    );
    let owner_meta =
        std::fs::read_to_string(owner_log.parent().expect("owner dir").join("meta.json"))
            .expect("owner meta");
    assert!(
        owner_meta.contains(r#""model": "first-model""#)
            || owner_meta.contains(r#""model":"first-model""#),
        "the background tab's meta.model stayed first-model: {owner_meta}"
    );
    let visible_meta =
        std::fs::read_to_string(visible_log.parent().expect("visible dir").join("meta.json"))
            .expect("visible meta");
    assert!(
        visible_meta.contains(r#""model": "second-model""#)
            || visible_meta.contains(r#""model":"second-model""#),
        "the visible tab's meta.model became second-model: {visible_meta}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(20));
}

// Verifies: gh #726 - a prompt typed in tab 1 while tab 0 compacts runs in
// tab 1's own session: its user record and answer land in tab 1's log, never
// in tab 0's conversation, and tab 1 answers while the compaction is in flight.
#[cfg(unix)]
#[test]
fn a_prompt_beside_a_compaction_goes_to_its_own_session() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // Seed the conversation tab 0 will compact.
        Reply::Sse(sse_text_with_usage("seed answer", 10, 0)),
        // The compaction's slow summary: tab 1's prompt must not wait for it.
        Reply::SseAfter(2500, sse_text("slow compaction summary")),
        // The prompt typed in tab 1.
        Reply::Sse(sse_text_with_usage("answer in tab two", 10, 0)),
    ]));
    let sandbox = sandbox("tab-ownership-726-compaction");
    sandbox.approve_loopback_net(serde_json::json!({}));
    let session = Tmux::new("tab-ownership-726-compaction");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["seed turn", "Enter"]);
    session.wait_for("seed answer", std::time::Duration::from_secs(45));
    session.wait_settled_for("done", std::time::Duration::from_secs(25));
    // Second tab exists for the prompt, then back to tab 0 to compact there.
    session.send(&["C-t"]);
    let _ = session.wait_settled_for("untitled", std::time::Duration::from_secs(10));
    session.send(&["M-1"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));
    let before = mock.request_count();
    session.send(&["/compact", "Enter"]);
    // Wait until the summarization request reached the mock (it has taken the
    // slow reply), then prompt in tab 1 while it is in flight.
    poll_until(std::time::Duration::from_secs(20), || {
        (mock.request_count() > before).then_some(())
    });
    session.send(&["M-2"]);
    let _ = session.wait_until_painted(std::time::Duration::from_secs(5));
    session.send(&["prompt in tab two", "Enter"]);
    let pane = session.wait_for("answer in tab two", std::time::Duration::from_secs(45));
    assert!(
        pane.contains("answer in tab two"),
        "tab 1 answered its own prompt:\n{pane}"
    );
    // Tab 0's folded compaction card lands in tab 0.
    session.send(&["M-1"]);
    session.wait_for("[compaction]", std::time::Duration::from_secs(30));

    let (prompt_log, prompt_text) = poll_until(std::time::Duration::from_secs(20), || {
        session_log_for(&sandbox.state_dir(), "prompt in tab two")
    });
    let (owner_log, owner_text) = poll_until(std::time::Duration::from_secs(20), || {
        session_log_for(&sandbox.state_dir(), "seed turn")
    });
    assert_ne!(prompt_log, owner_log, "two distinct session logs");
    assert!(
        prompt_text.contains("answer in tab two"),
        "tab 1's log carries its own prompt and answer:\n{prompt_text}"
    );
    assert!(
        !owner_text.contains("prompt in tab two"),
        "tab 0's log must never carry the prompt typed in tab 1:\n{owner_text}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(20));
}
