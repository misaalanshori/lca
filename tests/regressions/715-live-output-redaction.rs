//! Gh #715: live shell output is masked with the strict scanner before any
//! consumer sees it, and the saved result agrees without double-masking.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

#[cfg(unix)]
use std::sync::Arc;

#[cfg(unix)]
use lca_protocol::ToolResultStatus;
#[cfg(unix)]
use lca_sdk::{Session, TurnEvent};
#[cfg(unix)]
use lca_testkit::{FakeProvider, fake_usage};

#[cfg(unix)]
const SECRET: &str = "sk-proj-1234567890abcdef";

#[cfg(unix)]
fn scratch(name: &str) -> std::path::PathBuf {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    root
}

// Verifies: gh #715 - a shell command that prints a credential reaches SDK
// subscribers masked; no event carries the raw key, and the saved result is
// the same masked text once (plus its hidden note).
#[cfg(unix)]
#[tokio::test]
async fn live_tool_output_is_masked_like_the_saved_result() {
    let root = scratch("reg715-sdk-live");
    std::fs::write(
        root.join("project/env.txt"),
        format!("before OPENAI_API_KEY={SECRET} after\n"),
    )
    .expect("fixture");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.tool_call("shell", r#"{"command":"cat env.txt"}"#)
                    .usage(fake_usage(10, 5, 0, 10))
            })
            .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
            .build(),
    );
    let session = Session::create(root.join("project"), root.join("data"), provider, "faux-1")
        .expect("session")
        .with_permission_prompt(|_| lca_permissions::Decision::Always);
    let mut events = session.subscribe();
    session.send("print env").await;

    let mut all = Vec::new();
    loop {
        match events.try_recv() {
            Ok(TurnEvent::TurnEnded { .. }) => break,
            Ok(event) => all.push(format!("{event:?}")),
            Err(_) => break,
        }
    }
    let joined = all.join("\n");
    assert!(
        !joined.contains(SECRET),
        "a live event carried the raw key: {joined}"
    );
    let chunks: String = all
        .iter()
        .filter_map(|event| event.strip_prefix("ToolOutputChunk { call_id: \"call-0\", chunk: \""))
        .filter_map(|tail| tail.split('"').next())
        .collect();
    assert!(
        chunks.contains("OPENAI_API_KEY=<redacted>"),
        "the joined live chunks are masked: {chunks:?}"
    );
    let saved = all
        .iter()
        .find(|event| event.starts_with("ToolFinished("))
        .expect("ToolFinished event");
    assert!(
        saved.contains("OPENAI_API_KEY=<redacted>") && !saved.contains(SECRET),
        "saved result masked: {saved}"
    );
    assert!(
        !saved.contains("<redacted><redacted>"),
        "not double-masked: {saved}"
    );
    let store = lca_session::SessionStore::new(root.join("data"));
    let stored = store
        .session(&root.join("project"), session.id())
        .expect("reattach");
    let log = std::fs::read_to_string(stored.log_path()).expect("log");
    assert!(!log.contains(SECRET), "log leaked key: {log}");
    assert!(log.contains("OPENAI_API_KEY=<redacted>"));
}

// Verifies: gh #715 - the strict scanner's output for the live chunks and the
// saved tool result is equal, checked directly on the two events.
#[cfg(unix)]
#[tokio::test]
async fn live_chunks_equal_the_saved_masked_text_without_double_masking() {
    let root = scratch("reg715-equal");
    std::fs::write(
        root.join("project/env.txt"),
        format!("from './task-scheduler-service'\nOPENAI_API_KEY={SECRET}\n"),
    )
    .expect("fixture");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.tool_call("shell", r#"{"command":"cat env.txt"}"#)
                    .usage(fake_usage(10, 5, 0, 10))
            })
            .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
            .build(),
    );
    let session = Session::create(root.join("project"), root.join("data"), provider, "faux-1")
        .expect("session")
        .with_permission_prompt(|_| lca_permissions::Decision::Always);
    let mut events = session.subscribe();
    session.send("print env").await;
    let mut chunks = String::new();
    let mut finished = None;
    loop {
        match events.try_recv() {
            Ok(TurnEvent::ToolOutputChunk { chunk, .. }) => chunks.push_str(&chunk),
            Ok(TurnEvent::ToolFinished(result)) if result.status == ToolResultStatus::Ok => {
                finished = Some(result.content);
            }
            Ok(TurnEvent::TurnEnded { .. }) => break,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let finished = finished.expect("tool finished");
    assert_eq!(
        chunks.lines().next(),
        Some("from './task-scheduler-service'"),
        "code line unmasked in live output: {chunks:?}"
    );
    assert!(chunks.contains("OPENAI_API_KEY=<redacted>"));
    assert!(
        finished.starts_with(&chunks),
        "saved = live + note: {finished:?}"
    );
    assert_eq!(
        finished.matches("<redacted>").count(),
        2,
        "one for the key, one in the note: {finished:?}"
    );
}

#[cfg(unix)]
fn read(rel: &str) -> String {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

// Verifies: gh #715 - the turn emits live chunks from one seam after the
// strict stream redactor, and every consumer (headless json, RPC, ACP, terminal)
// reads that `TurnEvent::ToolOutputChunk` rather than a raw path.
#[test]
fn live_tool_output_is_masked_with_the_strict_scanner_for_every_consumer() {
    let execute = read("crates/lca-core/src/turn/execute.rs");
    assert_eq!(
        execute.matches("TurnEvent::ToolOutputChunk {").count(),
        1,
        "one emission seam for live output"
    );
    let seam = execute
        .find("TurnEvent::ToolOutputChunk {")
        .expect("the emission seam");
    let around = &execute[seam.saturating_sub(1600)..seam];
    assert!(
        around.contains("StreamRedactor") && around.contains("fn emit"),
        "the seam lives in LiveOutput after the stream redactor: {around}"
    );
    assert!(around.contains("Utf8Stream"), "decoded through Utf8Stream");
    assert!(
        execute.contains("decoder.finish()"),
        "the stream is flushed at the end"
    );
    for (path, needle) in [
        (
            "crates/lca-cli/src/headless.rs",
            "TurnEvent::ToolOutputChunk { call_id, chunk }",
        ),
        (
            "crates/lca-cli/src/acp/mapping.rs",
            "TurnEvent::ToolOutputChunk { call_id, chunk }",
        ),
        (
            "crates/lca-ui/src/chat_turn_events.rs",
            "TurnEvent::ToolOutputChunk { chunk, .. }",
        ),
    ] {
        assert!(
            read(path).contains(needle),
            "{path} consumes the one masked event"
        );
    }
    let sdk = read("crates/lca-sdk/src/lib.rs");
    assert!(
        sdk.contains("pub use lca_core::{TurnEvent"),
        "the SDK re-exports the same masked event type"
    );
}
