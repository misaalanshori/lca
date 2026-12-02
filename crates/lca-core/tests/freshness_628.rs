//! Gh #628, the hook half: **a formatter's rewrite is an observation**.
//!
//! The formatter extension runs `rustfmt` (or any formatter) as a subprocess, so
//! the file changes on disk without passing through a tool: the session's
//! freshness record still held the pre-format bytes, and the model's very next
//! `edit` was refused as stale for a file *the session itself* had just changed.
//! The host re-observes the path a `edit`/`write` call named after its
//! `tool_result` hooks have run, so the record is the content that is now there.
//!
//! The turn is driven through the real loop with a native double standing in for
//! the formatter: it rewrites the file inside `on_tool_result`, which is exactly
//! what the extension's subprocess does.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_protocol::{DispatchError, ToolCall, ToolResult, ToolResultPatch};
use lca_testkit::{FakeProvider, fake_usage};

/// A `hooks-tool-result` handler that rewrites the file a call named, the way
/// the formatter's subprocess does.
struct FormattingHook {
    /// The file's path on disk, as the hook resolves it.
    target: std::path::PathBuf,
    calls: Arc<AtomicUsize>,
}

impl ExtensionDispatch for FormattingHook {
    fn name(&self) -> &str {
        "formatter-double"
    }

    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }

    fn worlds(&self) -> Vec<World> {
        vec![World::HooksToolResult]
    }

    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
        Ok(Vec::new())
    }

    fn execute_tool<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "tool",
        })))
    }

    fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }

    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
        Ok(vec![lca_protocol::CommandEffect::None])
    }

    fn on_tool_result<'a>(
        &'a self,
        call: &'a ToolCall,
        _result: &'a ToolResult,
    ) -> DispatchFuture<'a, Result<ToolResultPatch, DispatchError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // A formatter reformats what the model *wrote*: the bytes on disk are no
        // longer what the model saw, which is exactly the gap this row is about.
        if call.name == "write" {
            let _ = std::fs::write(&self.target, "alpha formatted\n");
            return Box::pin(std::future::ready(Ok(ToolResultPatch {
                content: Some("formatted with rustfmt".to_string()),
                ..ToolResultPatch::default()
            })));
        }
        Box::pin(std::future::ready(Ok(ToolResultPatch::default())))
    }
}

/// A scripted model: `write`, then `edit`.
fn two_calls() -> FakeProvider {
    FakeProvider::builder()
        .turn(|t| {
            t.tool_call("write", "{\"path\":\"a.txt\",\"content\":\"alpha\\n\"}")
                .usage(fake_usage(10, 5, 0, 10))
        })
        .turn(|t| {
            t.tool_call(
                "edit",
                "{\"path\":\"a.txt\",\"edits\":[{\"oldText\":\"alpha formatted\",\"newText\":\"beta formatted\"}]}",
            )
            .usage(fake_usage(10, 5, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
        .build()
}

// Verifies: gh #628 - a formatter's rewrite after a `write` leaves the next
// `edit` allowed, and the record it is checked against is the **rewritten**
// content.
#[tokio::test]
async fn a_formatter_rewrite_after_a_write_keeps_the_edit_allowed() {
    let provider = two_calls();
    // The gate has to be **on** for this row to mean anything: the product
    // default is off (pi parity), so a row with the default config would pass
    // whether or not the rewrite was recorded - it would pass for the wrong
    // reason, which is worse than no row.
    let config = lca_core::AgentConfig {
        edit_requires_read: true,
        ..default_config()
    };
    let mut h = harness("fresh-628-formatter", provider, config);
    let target = h.project.join("a.txt");
    let calls = Arc::new(AtomicUsize::new(0));
    let hook: Arc<dyn ExtensionDispatch> = Arc::new(FormattingHook {
        target: target.clone(),
        calls: calls.clone(),
    });
    // The registry is an `Arc` in the config; build a fresh one so the double
    // can be registered before the turn starts.
    let mut registry = lca_core::ExtensionRegistry::new();
    registry.register(hook);
    h.config.extensions = Arc::new(registry);
    let mut sink = CollectingSink::default();
    let mut prompt = Prompt {
        answers: vec![],
        asked: vec![],
    };

    let _outcome = turn(&mut h, "write then edit", &mut sink, &mut prompt).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2, "the hook saw both calls");
    // The edit ran (and its diff names the change), so the gate let it through
    // against the **formatted** bytes - the observation the hook's rewrite left.
    assert!(
        sink.events.iter().any(|e| matches!(
            e,
            lca_core::TurnEvent::ToolFinished(result)
                if result.status == lca_protocol::ToolResultStatus::Ok
                    && result
                        .extras
                        .get("diff")
                        .is_some_and(|diff| diff.contains("+beta formatted"))
        )),
        "the edit landed on the formatted content: {:?}",
        sink.events
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "beta formatted\n",
        "and the file holds the edit's result"
    );
    assert_eq!(
        sink.count(|e| matches!(
            e,
            lca_core::TurnEvent::ToolFinished(result) if result.status
                == lca_protocol::ToolResultStatus::Error
        )),
        0,
        "no call was refused as stale: {:?}",
        sink.texts()
    );
}
