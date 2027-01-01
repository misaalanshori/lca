//! Gh #785: grep keeps the matches of the file in which it reaches the limit.
//!
//! Verifies: gh #785 - 101 hits in one file return 100 matches and the cap
//! note, never "No matches", and a second file's hits stop at the limit.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use lca_protocol::ToolResultStatus;
use lca_tools::{NativeOps, ToolExecutor};

fn scratch(name: &str) -> PathBuf {
    lca_testkit::scratch_path(&format!("reg785-{name}"))
}

fn executor(workspace: &std::path::Path) -> ToolExecutor {
    ToolExecutor::new(
        Arc::new(NativeOps::default()),
        workspace.to_path_buf(),
        workspace.to_path_buf(),
        65536,
        Some(Duration::from_secs(120)),
    )
}

fn call(name: &str, args: serde_json::Value) -> lca_protocol::ToolCall {
    lca_protocol::ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
        parent_call_id: None,
    }
}

async fn run(exec: &mut ToolExecutor, call: &lca_protocol::ToolCall) -> lca_protocol::ToolResult {
    exec.execute(call, &mut |_| {}, &lca_tools::CancelFlag::new())
        .await
}

// Verifies: gh #785 - a single file with 101 hits returns its first 100 and
// the limit note instead of "No matches".
#[tokio::test]
async fn a_file_with_101_hits_returns_100_and_the_limit_note() {
    let ws = scratch("one-file");
    std::fs::write(ws.join("a.txt"), "needle\n".repeat(101)).expect("write");
    let mut exec = executor(&ws);
    let result = run(
        &mut exec,
        &call("grep", serde_json::json!({"pattern": "needle"})),
    )
    .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(
        result.content.matches("a.txt:").count(),
        100,
        "{}",
        result.content
    );
    assert!(!result.content.contains("No matches"), "{}", result.content);
    assert!(
        result.content.contains("[Match limit of 100 reached"),
        "{}",
        result.content
    );
}

// Verifies: gh #785 - two files with 60 hits each return 60 from the first and
// 40 from the second, with the cap note.
#[tokio::test]
async fn a_second_file_stops_at_the_match_limit() {
    let ws = scratch("two-files");
    std::fs::write(ws.join("a.txt"), "needle\n".repeat(60)).expect("write");
    std::fs::write(ws.join("b.txt"), "needle\n".repeat(60)).expect("write");
    let mut exec = executor(&ws);
    let result = run(
        &mut exec,
        &call("grep", serde_json::json!({"pattern": "needle"})),
    )
    .await;
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    let a = result.content.matches("a.txt:").count();
    let b = result.content.matches("b.txt:").count();
    assert_eq!(a + b, 100, "{}", result.content);
    let mut counts = [a, b];
    counts.sort_unstable();
    assert_eq!(counts, [40, 60], "{}", result.content);
    assert!(
        result.content.contains("[Match limit of 100 reached"),
        "{}",
        result.content
    );
}
