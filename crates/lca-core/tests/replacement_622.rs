//! Gh #622 (slice 2): **a replacement cannot orphan the call it replaces.**
//!
//! The defect: `run_call_full` emitted `ToolStarted { call_id: "c1" }` *before* it
//! looked at the pre-tool verdict, so a replacement carrying `c2` persisted
//! `ToolResult("c2")` and orphaned `"c1"`. The next turn then synthesised a crash
//! result for `"c1"` and sent a `tool_result` for `"c2"` with no matching
//! `tool_calls` entry — a permanent `400` for the rest of the session.
//!
//! The fix is that the id is not expressible in a replacement at all
//! (`ToolReplacement`, and `tool-replacement` in the WIT): the host stamps the
//! model's id and parent onto whatever runs. These two rows pin the halves —
//! the behavioural one through a **real second turn** reading the log, and the
//! structural one on the interface text, because a guest that tries to rename a
//! call must not compile.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use std::sync::Arc;

use common::CollectingSink;
use common::hooks::{PolicyExt, harness, turn};
use lca_core::{ExtensionRegistry, TurnEvent, TurnStatus};
use lca_protocol::{ChatMessage, Record, ToolCall};
use lca_session::ViewMode;
use lca_testkit::{FakeProvider, fake_usage};

/// The provider's own rule, enforced as a `400`: every `tool_call_id` answers a
/// call an earlier assistant message declared, and every declared call is
/// answered. An orphan on either side is what the defect produced.
fn assert_the_wire_has_no_orphan(messages: &[ChatMessage]) {
    let mut open: Vec<String> = Vec::new();
    for message in messages {
        for call in &message.tool_calls {
            assert!(
                !open.contains(&call.call_id),
                "a call id declared twice: {}",
                call.call_id
            );
            open.push(call.call_id.clone());
        }
        if let Some(id) = &message.tool_call_id {
            let position = open
                .iter()
                .position(|call| call == id)
                .unwrap_or_else(|| panic!("a tool result with no call: {id}"));
            open.remove(position);
        }
    }
    assert!(open.is_empty(), "these calls were never answered: {open:?}");
}

// Verifies: gh #622 - a replaced call keeps the model's call id end to end: the
// card announces the call that will run, the log's `ToolResult` answers the
// `ToolCall` the model made, and a **second turn** reads that log without an
// orphan on the wire (the `400` shape).
#[tokio::test]
async fn a_replacement_hook_cannot_orphan_a_call_id() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("shell", r#"{"command":"echo original"}"#)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| t.text("first answer").usage(fake_usage(20, 5, 10, 0)))
        .turn(|t| t.text("second answer").usage(fake_usage(20, 5, 10, 0)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(PolicyExt::replacing(
        "rewriter",
        "echo safe-replacement",
    )));
    let mut h = harness("replacement-id", provider, registry);

    let mut first = CollectingSink::default();
    let outcome = turn(&mut h, "run it", &mut first).await;
    assert_eq!(outcome.status, TurnStatus::Ok, "{:?}", outcome.error);

    let read = h
        .store
        .read_with(&h.session, ViewMode::Audit)
        .expect("read the log");
    let calls: Vec<String> = read
        .records
        .iter()
        .filter_map(|record| match record {
            Record::ToolCall { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect();
    let results: Vec<String> = read
        .records
        .iter()
        .filter_map(|record| match record {
            Record::ToolResult { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 1, "one call was made: {calls:?}");
    assert_eq!(
        results, calls,
        "the result answers the id the model used - never one a hook invented"
    );

    // The card: announced after the verdict, so it describes the call that ran,
    // under the id the model gave it.
    let started: Vec<ToolCall> = first
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolStarted(call) => Some(call.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 1, "one card");
    assert_eq!(started[0].call_id, calls[0], "the model's id, on the card");
    assert!(
        started[0].arguments.contains("safe-replacement"),
        "the card shows the call that will run, not the one the model wrote: {:?}",
        started[0]
    );

    // The real second turn: a new agent, reading the log the first one wrote.
    let mut second = CollectingSink::default();
    let outcome = turn(&mut h, "and now?", &mut second).await;
    assert_eq!(
        outcome.status,
        TurnStatus::Ok,
        "a second turn reads the log: {:?}",
        outcome.error
    );
    let request = h
        .provider
        .requests()
        .last()
        .cloned()
        .expect("the second turn's request");
    assert_the_wire_has_no_orphan(&request.messages);

    // The receipt: the ids the log holds, and the ids the second turn sent.
    let called: Vec<&str> = request
        .messages
        .iter()
        .flat_map(|message| message.tool_calls.iter().map(|call| call.call_id.as_str()))
        .collect();
    let answered: Vec<&str> = request
        .messages
        .iter()
        .filter_map(|message| message.tool_call_id.as_deref())
        .collect();
    eprintln!(
        "log: model asked {} -> result answered {}",
        calls.join(","),
        results.join(",")
    );
    eprintln!(
        "turn 2 sent {} message(s): tool_calls={called:?} results={answered:?}",
        request.messages.len()
    );
}

// Verifies: gh #622 - the id is **not expressible** in a replacement. The WIT
// record a guest fills in has the tool name and its arguments and nothing else,
// so an extension that tries to rename a call fails to compile rather than being
// refused at run time (the refusal was the alternative design; this one cannot
// be re-broken by a later refactor).
#[test]
fn the_replacement_payload_cannot_name_a_call() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../wit/world-hooks.wit"
    ))
    .expect("read the hooks world");
    let body = text
        .split("record tool-replacement")
        .nth(1)
        .expect("the replacement record exists")
        .split('}')
        .next()
        .expect("the record has a body");
    assert!(
        body.contains("name: string") && body.contains("arguments: string"),
        "the record carries what a replacement may change: {body}"
    );
    assert!(
        !body.contains("call-id") && !body.contains("parent"),
        "a replacement must not be able to name a call: {body}"
    );
    assert!(
        text.contains("replace(tool-replacement)"),
        "the variant carries the narrowed record, not `tool-call`"
    );
    // And the Rust payload the host maps it to has the same two fields.
    let rust = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lca-protocol/src/dispatch.rs"
    ))
    .expect("read the protocol's dispatch types");
    let struct_body = rust
        .split("pub struct ToolReplacement {")
        .nth(1)
        .expect("ToolReplacement exists")
        .split('}')
        .next()
        .expect("the struct has a body");
    assert!(
        !struct_body.contains("call_id") && !struct_body.contains("parent_call_id"),
        "the host-side replacement carries no id either: {struct_body}"
    );
}
