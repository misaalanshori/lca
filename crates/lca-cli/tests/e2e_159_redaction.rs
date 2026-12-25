//! Gh #159 on a real terminal: a shell tool result echoing a credential lands
//! in the transcript card and session log masked, and no raw secret appears in
//! either.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
fn find_log(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_log(&path) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|name| name == "log.jsonl") {
            return Some(path);
        }
    }
    None
}

#[cfg(unix)]
#[test]
fn a_tool_result_with_a_key_is_masked_in_the_live_pane_and_log() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let secret = "sk-proj-1234567890abcdef";
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"cat env.txt"}"#)),
        Reply::Sse(sse_text("secret checked")),
    ]));
    let sandbox = sandbox("redaction-159-pane");
    sandbox.approve_loopback_net(serde_json::json!({}));
    std::fs::write(
        sandbox.project().join("env.txt"),
        format!("before OPENAI_API_KEY={secret} after\n"),
    )
    .expect("fixture");

    let session = Tmux::new("gh159-redaction-pane");
    session.spawn(
        &sandbox,
        Some(&mock),
        true,
        &[],
        &["--yolo", "--tools", "shell"],
    );
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(60),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));
    session.send(&["check env", "Enter"]);
    session.wait_for("secret checked", std::time::Duration::from_secs(45));
    session.wait_settled_for("secret checked", std::time::Duration::from_secs(30));

    let history = session.capture_with_history();
    assert!(
        !history.contains(secret),
        "a raw credential reached the live pane:\n{history}"
    );
    assert!(
        history.contains("<redacted>") || history.contains("&lt;redacted&gt;"),
        "the pane shows the masked tool result:\n{history}"
    );
    let log = find_log(&sandbox.state_dir()).expect("session log");
    let text = std::fs::read_to_string(log).expect("read log");
    assert!(
        !text.contains(secret),
        "a raw credential reached log.jsonl:\n{text}"
    );
    assert!(
        text.contains("OPENAI_API_KEY=<redacted>"),
        "the log holds the masked value:\n{text}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(20));
}

#[cfg(unix)]
#[test]
fn json_mode_masks_live_output() {
    let secret = "sk-proj-1234567890abcdef";
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"cat env.txt"}"#)),
        Reply::Sse(sse_text("secret checked")),
    ]));
    let sandbox = sandbox("redaction-715-json");
    std::fs::write(
        sandbox.project().join("env.txt"),
        format!("before OPENAI_API_KEY={secret} after\n"),
    )
    .expect("fixture");
    let output = sandbox.run(
        Some(&mock),
        &[
            "--model",
            "test-model",
            "-p",
            "check env",
            "--mode",
            "json",
            "--yolo",
            "--tools",
            "shell",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        !text.contains(secret),
        "raw credential reached --mode json stdout:\n{text}"
    );
    let lines = json_lines(&output);
    let update = lines
        .iter()
        .find(|line| line["type"] == "tool-update")
        .expect("tool-update envelope");
    assert!(
        update["chunk"]
            .as_str()
            .unwrap_or_default()
            .contains("OPENAI_API_KEY=<redacted>"),
        "live chunk masked: {update}"
    );
    let result = lines
        .iter()
        .find(|line| line["type"] == "tool-result")
        .expect("tool-result envelope");
    assert!(
        result["content"]
            .as_str()
            .unwrap_or_default()
            .contains("OPENAI_API_KEY=<redacted>")
    );
    let log = find_log(&sandbox.state_dir()).expect("session log");
    let stored = std::fs::read_to_string(log).expect("read log");
    assert!(!stored.contains(secret), "log leaked key:\n{stored}");
}
