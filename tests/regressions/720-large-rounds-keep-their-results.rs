//! Gh #720: a round with many or large tool results keeps every result in the
//! next request and the one after.
//!
//! Verifies: gh #720.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::sync::Arc;

use lca_protocol::MessageRole;
use lca_sdk::Session;
use lca_testkit::{FakeProvider, fake_usage};

const MISSING: &str = "turn ended before this tool call ran";

fn scratch(name: &str) -> std::path::PathBuf {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    root
}

fn large_body(index: usize) -> String {
    let mut body = String::new();
    let first = format!("large-file-{index}-start");
    body.push_str(&format!("{first}{}\n", "x".repeat(99 - first.len())));
    for _ in 0..618 {
        body.push_str(&format!("{}\n", "y".repeat(99)));
    }
    let last = format!("large-file-{index}-end");
    body.push_str(&format!("{last}{}\n", "z".repeat(99 - last.len())));
    assert!(body.len() > 61_000, "{} bytes", body.len());
    body
}

async fn check_round(count: usize, large: bool) {
    let tag = if large { "large" } else { "small" };
    let root = scratch(&format!("reg720-{tag}-{count}"));
    std::fs::write(root.join("project/probe.txt"), "probe-content\n").expect("probe");
    let mut markers = Vec::new();
    for index in 0..count {
        let (name, body, marker) = if large {
            let marker = format!("large-file-{index}-start");
            (format!("f{index}.txt"), large_body(index), marker)
        } else {
            let marker = format!("small-{count}-{index}");
            (
                format!("f{index}.txt"),
                format!("{marker}\n"),
                marker.clone(),
            )
        };
        std::fs::write(root.join("project").join(name), body).expect("fixture");
        markers.push(marker);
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
            .turn(|t| {
                t.tool_call("read", r#"{"path":"probe.txt"}"#)
                    .usage(fake_usage(10, 5, 0, 10))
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
    session.send("read them").await;
    let requests = provider.requests();
    assert!(
        requests.len() >= 3,
        "{tag} {count}: expected next and one-after requests, got {}",
        requests.len()
    );
    for request_index in [1usize, 2] {
        let request = &requests[request_index];
        let text = format!("{:?}", request.messages);
        assert!(
            !text.contains(MISSING),
            "{tag} {count} request {request_index} invented a missing result: {text}"
        );
        let tool_messages: Vec<String> = request
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::Tool)
            .map(|message| message.plain_text())
            .collect();
        assert!(
            tool_messages.len() >= count,
            "{tag} {count} request {request_index}: only {} results",
            tool_messages.len()
        );
        for (index, marker) in markers.iter().enumerate() {
            assert!(
                tool_messages[index].contains(marker),
                "{tag} {count} request {request_index} result {index} missing {marker:?}: {:?}",
                tool_messages[index]
            );
        }
    }
}

// Verifies: gh #720 - the three table rows (10 small, 20 small, 5 x 62 KB)
// keep every result in the next request and the one after, in order, and no
// request carries the invented "turn ended before this tool call ran" result.
#[tokio::test]
async fn a_twenty_call_round_and_large_results_stay_visible_in_the_next_requests() {
    check_round(10, false).await;
    check_round(20, false).await;
    check_round(5, true).await;
}

// Verifies: gh #720 - 20 small results stay visible across both later requests.
#[tokio::test]
async fn a_round_with_many_results_keeps_them_all() {
    check_round(20, false).await;
}

// Verifies: gh #720 - five 62 KB results stay visible across both later requests.
#[tokio::test]
async fn a_round_with_large_results_keeps_them_all() {
    check_round(5, true).await;
}

// Verifies: gh #719 + gh #720 - a real large round mixing many calls and large
// results keeps every result through the next request and the one after.
#[tokio::test]
async fn a_real_large_round_keeps_every_result_through_the_next_request() {
    check_round(20, false).await;
    check_round(5, true).await;
}
