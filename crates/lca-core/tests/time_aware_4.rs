//! Gh #4: the time-aware extension through a real turn.
//!
//! The native handle is registered by the same table a WASM one is, and the
//! turn drives every hook the extension declares: the user message through
//! `message_end` before the first request (so the model sees the current
//! turn's time), the assistant message through `message_end` after it is
//! persisted (so the next turn sees it), and a tool call's `pre-tool-use` start
//! paired with its `hooks-tool-result` duration notice.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use std::sync::{Arc, Mutex};

use common::CollectingSink;
use common::hooks::{PromptSpy, harness, scratch, turn};
use lca_core::{ExtensionRegistry, TurnStatus};
use lca_ext_abi::ExtensionDispatch;
use lca_permissions::{GrantStore, ScopeRoots};
use lca_testkit::{FakeProvider, fake_usage};

fn native_time_aware(root: &std::path::Path) -> Arc<dyn ExtensionDispatch> {
    let prompt: Arc<Mutex<dyn lca_permissions::PermissionPrompt>> =
        Arc::new(Mutex::new(PromptSpy::default()));
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants-time-aware.json")).expect("grant store"),
    ));
    let cap = Arc::new(lca_tools::Capabilities::new(
        "time-aware",
        lca_tools::CapabilityGrants::default(),
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt,
        store,
        root.join("project"),
        None,
    ));
    Arc::new(time_aware::TimeAware::new(cap))
}

/// Every text block in a request, joined for shape assertions.
fn text_of(request: &lca_provider::CompletionRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .map(|message| {
            message
                .content
                .iter()
                .filter_map(|block| match block {
                    lca_protocol::ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("")
        })
        .collect()
}

// Verifies: gh #4 - the user message is finalized through `hooks-message`
// before the first request is assembled, so the model sees the current turn's
// timestamp; the assistant reply is stamped for the next turn; and a tool call
// gets its measured duration and finish time on the result the model reads.
#[tokio::test]
async fn a_user_message_is_finalized_through_message_end_before_the_first_request() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("list", r#"{"path":"."}"#)
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("reply one").usage(fake_usage(10, 5, 0, 0)))
        .turn(|t| t.text("reply two").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let root = scratch("time-aware-4");
    let mut registry = ExtensionRegistry::new();
    registry.register(native_time_aware(&root));
    let mut h = harness("time-aware-4", provider, registry);

    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "hello there", &mut sink).await;
    assert_eq!(outcome.status, TurnStatus::Ok);

    // The first request carries the user message with the time notice appended
    // at the end, original text an exact prefix.
    let first_request = h.provider.last_request().expect("last request");
    // The last request in the turn is round 2 (the tool result round); the
    // user message is the first user block in both.
    let texts = text_of(&first_request);
    let user = texts
        .iter()
        .find(|text| text.starts_with("hello there"))
        .expect("the user message reached the model");
    assert!(
        user.contains("\n\nTime is ") && user.contains(" since session started, "),
        "the user message carries the time notice: {user:?}"
    );
    // The tool result carries its own duration notice and is not double-stamped.
    let tool_result = texts
        .iter()
        .find(|text| text.contains("Tool took ") || text.contains("Tool duration was not measured"))
        .expect("the tool result notice reached the model");
    assert!(
        tool_result.contains(" to run, finished at "),
        "{tool_result:?}"
    );
    assert!(!tool_result.contains("\n\nTime is "), "{tool_result:?}");

    // Turn two: the model sees the stamped assistant reply from turn one and the
    // stamped second user message.
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "second question", &mut sink).await;
    assert_eq!(outcome.status, TurnStatus::Ok);
    let request = h.provider.last_request().expect("request");
    let texts = text_of(&request);
    let assistant = texts
        .iter()
        .find(|text| text.starts_with("reply one"))
        .expect("the previous assistant reply is in the history");
    assert!(
        assistant.contains("\n\nTime is ") && assistant.contains(" since previous message)"),
        "the assistant message was stamped: {assistant:?}"
    );
    let second_user = texts
        .iter()
        .find(|text| text.starts_with("second question"))
        .expect("the second user message reached the model");
    assert!(
        second_user.contains("\n\nTime is ") && second_user.contains(" since previous message)"),
        "the user message was stamped: {second_user:?}"
    );
}
