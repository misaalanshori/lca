//! Gh #719: every call and its result in one model response stays on the
//! turn's path and reaches the next request, in order.
//!
//! Verifies: gh #719.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::sync::Arc;

use lca_protocol::MessageRole;
use lca_sdk::Session;
use lca_testkit::{FakeProvider, fake_usage};

fn scratch(name: &str) -> std::path::PathBuf {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    root
}

// Verifies: gh #719 acceptance - 2, 4 and 10 calls in one response each reach
// the next request with every call and result in order, and the calls form one
// chain in the log.
#[tokio::test]
async fn every_parallel_call_and_result_reaches_the_next_request() {
    for count in [2usize, 4, 10] {
        let root = scratch(&format!("reg719-parallel-{count}"));
        for index in 0..count {
            std::fs::write(
                root.join(format!("project/f{index}.txt")),
                format!("content-{count}-{index}\n"),
            )
            .expect("fixture");
        }
        let provider = Arc::new(
            FakeProvider::builder()
                .turn(move |mut t| {
                    for index in 0..count {
                        let args = serde_json::json!({ "path": format!("f{index}.txt") });
                        t = t.tool_call("read", &args.to_string());
                    }
                    t.usage(fake_usage(10, 5, 0, 10))
                })
                .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
                .build(),
        );
        let session = Session::create(
            root.join("project"),
            root.join("data"),
            provider.clone(),
            "faux-1",
        )
        .expect("session");
        session.send("read all").await;

        let requests = provider.requests();
        assert_eq!(requests.len(), 2, "round two happened for {count} calls");
        let second = &requests[1];
        let assistant = second
            .messages
            .iter()
            .find(|message| {
                message.role == MessageRole::Assistant && !message.tool_calls.is_empty()
            })
            .expect("assistant message carries the calls");
        assert_eq!(
            assistant.tool_calls.len(),
            count,
            "every call is on the assistant message"
        );
        let args: Vec<&str> = assistant
            .tool_calls
            .iter()
            .map(|call| call.arguments.as_str())
            .collect();
        for index in 0..count {
            assert!(
                args[index].contains(&format!("f{index}.txt")),
                "call {index} in order: {args:?}"
            );
        }
        let results: Vec<String> = second
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::Tool)
            .map(|message| message.plain_text())
            .collect();
        assert_eq!(results.len(), count, "every result reaches the model");
        for (index, result) in results.iter().enumerate() {
            assert!(
                result.contains(&format!("content-{count}-{index}")),
                "result {index} in order: {results:?}"
            );
        }

        // The log chains calls from the assistant record, each next one from
        // the call before it.
        let store = lca_session::SessionStore::new(root.join("data"));
        let stored = store
            .session(&root.join("project"), session.id())
            .expect("reattach");
        let read = store.read(&stored).expect("read log");
        let assistant_record = read
            .records
            .iter()
            .find(|record| matches!(record, lca_protocol::Record::Assistant { .. }))
            .and_then(|record| record.id())
            .expect("assistant record")
            .to_string();
        let calls: Vec<&lca_protocol::Record> = read
            .records
            .iter()
            .filter(|record| matches!(record, lca_protocol::Record::ToolCall { .. }))
            .collect();
        assert_eq!(calls.len(), count);
        assert_eq!(calls[0].parent(), Some(assistant_record.as_str()));
        for pair in calls.windows(2) {
            assert_eq!(
                pair[1].parent(),
                pair[0].id(),
                "calls chain a -> c0 -> c1 -> ..."
            );
        }
    }
}
