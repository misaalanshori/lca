//! The delegate built-in's parent-side contract (gh #409 §4.2): its opt-in
//! callability (gh #622's one predicate), the compact summary that reaches the
//! parent's next request, and the fact that the child's bulk stays out of the
//! parent's context.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use std::collections::HashSet;

use common::CollectingSink;
use common::hooks::{harness, turn};
use lca_core::{ExtensionRegistry, TurnEvent};
use lca_protocol::ToolResultStatus;
use lca_testkit::{FakeProvider, fake_usage};

#[cfg(unix)]
fn fake_child(dir: &std::path::Path, text: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join("fake-delegate.sh");
    let script = format!(
        r#"#!/bin/sh
printf '{{"type":"turn-start"}}\n'
printf '%s\n' '{{"type":"text","content":"{text}"}}'
printf '%s\n' '{{"type":"usage","input":100,"output":20,"cost":0.5}}'
printf '%s\n' '{{"type":"turn-end","status":"ok","stop_reason":"stop","truncated_session":false}}'
"#
    );
    std::fs::write(&path, script).expect("write child script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

fn calling(tool: &str) -> FakeProvider {
    FakeProvider::builder()
        .turn(|t| {
            t.tool_call(tool, r#"{"task":"inspect the tree","name":"scout"}"#)
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("parent done").usage(fake_usage(20, 5, 0, 0)))
        .build()
}

fn only_result(sink: &CollectingSink) -> lca_protocol::ToolResult {
    let mut results: Vec<_> = sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolFinished(result) => Some(result.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1, "one call, one result");
    results.remove(0)
}

// Verifies: gh #409 §4.2 - the parent's next request carries the compact
// summary and the resumable session id, not the child's multi-kilobyte bulk.
// The request body is the observable parent context here (every ChatMessage
// the provider receives), so the row asserts the bytes that actually crossed.
#[cfg(unix)]
#[tokio::test]
async fn a_delegate_returns_a_compact_summary_and_leaves_the_childs_bulk_out() {
    let registry = ExtensionRegistry::new();
    registry.set_builtin_active(Some(
        ["delegate".to_string()].into_iter().collect::<HashSet<_>>(),
    ));
    let mut h = harness("delegate-context", calling("delegate"), registry);
    let bulk = format!("{}BULK_END", "BULK_SENTINEL ".repeat(2000));
    let child = fake_child(&h.root.join("project"), &bulk);
    h.tools.set_delegate_bin(child);
    let mut sink = CollectingSink::default();

    let outcome = turn(&mut h, "please delegate", &mut sink).await;
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    let result = only_result(&sink);
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    for needle in [
        "delegated to scout (completed)",
        "turns: 1 · ↑100 ↓20 · $0.50",
        "session_id: delegate-",
        "lca --resume delegate-",
        "summary:",
    ] {
        assert!(
            result.content.contains(needle),
            "{needle:?} missing from the compact summary:\n{}",
            result.content
        );
    }
    assert!(
        result.content.matches("BULK_SENTINEL").count() < 300,
        "the summary is bounded ({} sentinels); the child emitted 2000",
        result.content.matches("BULK_SENTINEL").count()
    );

    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2, "tool round then the parent's answer");
    let wire = serde_json::to_string(&requests[1].messages).expect("messages serialize");
    assert!(
        wire.contains("delegated to scout (completed)"),
        "the compact summary rides the parent's next request"
    );
    assert!(
        wire.contains("lca --resume delegate-"),
        "the resumable session id rides the parent's next request"
    );
    assert!(
        wire.matches("BULK_SENTINEL").count() < 300,
        "the child's bulk stays out of the parent's request body"
    );
    assert!(
        wire.len() < 8000,
        "the parent request stays compact ({} bytes)",
        wire.len()
    );
    assert!(
        !requests[0].messages.is_empty(),
        "the first request existed"
    );
}

// Verifies: gh #409 §4.2 + gh #622 - `delegate` is a reserved built-in that
// is opt-in (not declared by default), becomes declared when the selection
// names it, and is switched off by the same `--no-builtin-tools` /
// `--exclude-tools` selection as every other built-in. A model calling it while
// off is refused by the predicate and no worker starts.
#[tokio::test]
async fn a_delegate_is_a_builtin_that_no_builtin_tools_can_switch_off() {
    assert!(
        lca_core::BUILTIN_TOOLS.contains(&"delegate"),
        "delegate is in the built-in table"
    );
    assert_eq!(lca_core::canonical_builtin("delegate"), Some("delegate"));
    assert!(
        lca_core::BUILTIN_TOOL_ALIASES.is_empty()
            || !lca_core::BUILTIN_TOOL_ALIASES.contains(&"delegate")
    );

    let default = ExtensionRegistry::new();
    assert!(
        !default.is_builtin_active("delegate"),
        "the default selection does not declare the opt-in built-in"
    );
    assert!(!default.is_model_callable("delegate"));
    assert!(
        lca_tools::ToolExecutor::specs(None)
            .iter()
            .any(|spec| spec.name == "delegate"),
        "the executor still declares its schema for validation once enabled"
    );

    let enabled = ExtensionRegistry::new();
    enabled.set_builtin_active(Some(
        ["delegate".to_string()].into_iter().collect::<HashSet<_>>(),
    ));
    assert!(enabled.is_builtin_active("delegate"));
    assert!(
        enabled.is_model_callable("delegate"),
        "naming it in the selection offers it"
    );
    enabled.set_builtin_active(Some(HashSet::new()));
    assert!(
        !enabled.is_model_callable("delegate"),
        "--no-builtin-tools (an empty builtin set) switches it off"
    );
    enabled.set_builtin_active(Some(
        ["read".to_string()].into_iter().collect::<HashSet<_>>(),
    ));
    assert!(
        !enabled.is_model_callable("delegate"),
        "--exclude-tools delegate / a narrow allowlist switches it off"
    );

    // The default-off refusal names the opt-in and the flag; the pinned-empty
    // refusal names the exclusion. Neither runs a worker.
    for (registry, expected) in [
        (ExtensionRegistry::new(), "opt-in built-in"),
        (
            {
                let pinned = ExtensionRegistry::new();
                pinned.set_builtin_active(Some(HashSet::new()));
                pinned
            },
            "excluded",
        ),
    ] {
        let mut h = harness("delegate-off", calling("delegate"), registry);
        let mut sink = CollectingSink::default();
        let outcome = turn(&mut h, "call it", &mut sink).await;
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        let result = only_result(&sink);
        assert_eq!(result.status, ToolResultStatus::Error);
        assert!(
            result.content.contains("`delegate`") && result.content.contains(expected),
            "the refusal names the tool and why ({expected}): {}",
            result.content
        );
        assert!(
            lca_protocol::fleet::lock(&h.tools.fleet()).is_empty(),
            "a refused delegate never starts a worker"
        );
    }
}
