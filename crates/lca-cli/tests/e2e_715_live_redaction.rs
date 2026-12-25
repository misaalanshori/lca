//! Gh #715: live shell output reaches `--mode rpc` and ACP masked, and the
//! raw credential never appears on the wire.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.
mod common;

#[cfg(unix)]
use common::*;

// Verifies: gh #715 - `--mode rpc` emits masked `tool-update` and `tool-result`
// with no raw key on stdout.
#[cfg(unix)]
#[test]
fn rpc_mode_masks_live_output() {
    let secret = "sk-proj-1234567890abcdef";
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"cat env.txt"}"#)),
        Reply::Sse(sse_text("done")),
    ]));
    let sandbox = sandbox("redaction-715-rpc");
    std::fs::write(
        sandbox.project().join("env.txt"),
        format!("before OPENAI_API_KEY={secret} after\n"),
    )
    .expect("fixture");
    let script = concat!(
        "{\"id\":\"p1\",\"type\":\"prompt\",\"message\":\"print env\"}\n",
        "{\"id\":\"d1\",\"type\":\"shutdown\"}\n",
    );
    let output = sandbox.run_with_stdin(
        Some(&mock),
        &["--yolo", "--model", "zen-free", "--mode", "rpc"],
        script,
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        !text.contains(secret),
        "raw credential reached RPC stdout:\n{text}"
    );
    let lines = json_lines(&output);
    let update = lines
        .iter()
        .find(|line| line["type"] == "tool-update")
        .expect("tool-update record");
    assert!(
        update["chunk"]
            .as_str()
            .unwrap_or_default()
            .contains("OPENAI_API_KEY=<redacted>"),
        "live rpc chunk masked: {update}"
    );
    let result = lines
        .iter()
        .find(|line| line["type"] == "tool-result")
        .expect("tool-result record");
    assert!(
        result["content"]
            .as_str()
            .unwrap_or_default()
            .contains("OPENAI_API_KEY=<redacted>")
    );
}
