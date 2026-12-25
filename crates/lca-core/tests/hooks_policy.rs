//! The hook-policy rows: a pre-tool denial that never reaches the prompt, a
//! replaced call, the pre-turn/attention pair, session close, and all six hook
//! points in one session (FR-CORE-10, FR-EXT-3).
//!
//! Gh #548 phase 4 split `tests/hooks.rs` by subject, so each of these rows now
//! reports as `hooks_policy::<row>`, stated in the cycle report.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::hooks::PolicyExt;
use common::hooks::harness;
use common::hooks::turn;
use common::*;
use lca_core::{ExtensionRegistry, TurnEvent, TurnStatus};
use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_protocol::{
    CommandSpec, DispatchError, Record, ToolCall, ToolResult, ToolResultStatus, ToolSpec,
};
use lca_session::ViewMode;
use lca_testkit::{FakeProvider, fake_usage};
use std::sync::Arc;

// Verifies: FR-CORE-10 (the pre-tool hook runs before the permission
// check, and a hook denial ends the call without a user prompt).
#[tokio::test]
async fn hook_denial_ends_the_call_without_a_prompt() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("shell", r#"{"command":"deny-me-now"}"#)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| t.text("understood").usage(fake_usage(20, 5, 10, 0)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(PolicyExt::deny("gate", "shell")));
    let mut h = harness("deny", provider, registry);
    let mut sink = CollectingSink::default();

    let outcome = turn(&mut h, "run it", &mut sink).await;
    assert_eq!(outcome.status, TurnStatus::Ok);

    let results: Vec<_> = sink
        .events
        .iter()
        .filter_map(|e| match e {
            TurnEvent::ToolFinished(result) => Some(result.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].status, ToolResultStatus::Denied);
    assert!(
        results[0].content.contains("denied by pattern"),
        "{}",
        results[0].content
    );

    let asked = h.prompt.asked();
    assert!(
        asked.is_empty(),
        "no user prompt for a hook denial, asked: {asked:?}"
    );

    let read = h
        .store
        .read_with(&h.session, ViewMode::Audit)
        .expect("read");
    assert!(
        read.records.iter().any(|r| matches!(
            r,
            Record::ToolResult {
                status: ToolResultStatus::Denied,
                ..
            }
        )),
        "the denial is on record"
    );
}

// Verifies: FR-CORE-10 (a replaced call passes through the permission
// layer like any other and is not fed back through the hooks).
#[tokio::test]
async fn a_replaced_call_reaches_the_prompt_and_is_not_rehooked() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("shell", r#"{"command":"danger-original"}"#)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(20, 5, 10, 0)))
        .build();
    let policy = Arc::new(PolicyExt::replacing("rewriter", "echo safe-replacement"));
    let mut registry = ExtensionRegistry::new();
    registry.register(policy.clone());
    let mut h = harness("replace", provider, registry);
    let mut sink = CollectingSink::default();

    let outcome = turn(&mut h, "run it", &mut sink).await;
    assert_eq!(outcome.status, TurnStatus::Ok, "{:?}", outcome.error);
    assert_eq!(policy.calls(), 1, "the replacement is not re-hooked");

    let asked = h.prompt.asked();
    assert_eq!(
        asked.len(),
        1,
        "the replacement still hits the prompt: {asked:?}"
    );
    assert!(asked[0].contains("echo safe-replacement"), "{asked:?}");
    assert!(
        !asked[0].contains("danger-original"),
        "prompt shows the REPLACED call: {asked:?}"
    );

    let read = h
        .store
        .read_with(&h.session, ViewMode::Audit)
        .expect("read");
    let permission = read
        .records
        .iter()
        .find_map(|r| match r {
            Record::Permission { action, .. } => Some(action.clone()),
            _ => None,
        })
        .expect("permission record");
    assert!(permission.contains("echo safe-replacement"), "{permission}");
}

// Verifies: the SRDD hook points - `pre-turn` fires once per turn before any
// provider work, and `attention-required` fires when a turn ends in error.
#[tokio::test]
async fn pre_turn_and_attention_hooks_fire() {
    let policy = Arc::new(PolicyExt::deny("observed", "deny-"));

    let provider = FakeProvider::builder()
        .turn(|t| t.text("hi").usage(fake_usage(10, 5, 0, 10)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(policy.clone());
    let mut h = harness("hooks-pre-turn", provider, registry);
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "hello", &mut sink).await;
    assert_eq!(outcome.status, TurnStatus::Ok);
    assert_eq!(policy.pre_turn_calls(), 1, "pre-turn fires once per turn");
    assert_eq!(
        policy.attention_calls(),
        0,
        "a successful turn needs no attention"
    );

    let failing = FakeProvider::builder()
        .turn(|t| t.error("boom", false).usage(fake_usage(1, 1, 0, 0)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(policy.clone());
    let mut h = harness("hooks-attention", failing, registry);
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "fail please", &mut sink).await;
    assert_eq!(outcome.status, TurnStatus::Error);
    assert_eq!(
        policy.attention_calls(),
        1,
        "a failed turn asks for attention"
    );
    assert_eq!(
        policy.pre_turn_calls(),
        2,
        "the failing turn ran pre-turn too"
    );
}

// The registry's `session-close` fans out to every hooks handle; the CLI
// calls it on exit (headless and after the interface).
#[tokio::test]
async fn session_close_hook_fires_when_called() {
    let policy = Arc::new(PolicyExt::deny("closer", "deny-"));
    let mut registry = ExtensionRegistry::new();
    registry.register(policy.clone());
    registry.on_session_close().await;
    assert_eq!(policy.close_calls(), 1);
}

// Verifies: all six hook points fire in one session - the "three of six
// never fired" class the audit found. Before the post-audit wiring,
// pre-turn, attention-required, and session-close were registered but never
// called.
#[tokio::test]
async fn all_six_hook_points_fire_in_one_session() {
    let policy = Arc::new(PolicyExt::deny("all-six", "deny-"));

    // Four provider calls across three agent turns: a plain reply, a tool
    // call plus its follow-up reply, then an error that asks for attention.
    let provider = FakeProvider::builder()
        .turn(|t| t.text("one").usage(fake_usage(10, 5, 0, 10)))
        .turn(|t| {
            t.tool_call("read", r#"{"path":"notes.md"}"#)
                .usage(fake_usage(20, 5, 10, 10))
        })
        .turn(|t| t.text("two").usage(fake_usage(30, 5, 20, 10)))
        .turn(|t| t.error("boom", false).usage(fake_usage(1, 1, 0, 0)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(policy.clone());
    let mut h = harness("hooks-all-six", provider, registry);
    std::fs::write(h.tools.workspace().join("notes.md"), "notes").expect("write");
    let mut sink = CollectingSink::default();

    for input in ["one", "two", "three"] {
        let _ = turn(&mut h, input, &mut sink).await;
    }
    // The CLI calls this when the session ends (headless and after the TUI).
    h.config.extensions.on_session_close().await;

    assert_eq!(policy.pre_turn_calls(), 3, "pre-turn once per turn");
    assert_eq!(policy.calls(), 1, "pre-tool-use for the model's read call");
    assert_eq!(policy.post_tool_calls(), 1, "post-tool-use after the read");
    assert_eq!(policy.post_turn_calls(), 3, "post-turn-end once per turn");
    assert_eq!(
        policy.attention_calls(),
        1,
        "attention-required on the error turn"
    );
    assert_eq!(
        policy.close_calls(),
        1,
        "session-close when the session ends"
    );
}

struct MessageEndExt {
    role: &'static str,
    replacement: String,
    fail_path: Option<Arc<std::sync::Mutex<Option<std::path::PathBuf>>>>,
}

impl ExtensionDispatch for MessageEndExt {
    fn name(&self) -> &str {
        "message-end-test"
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::HooksMessage]
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "tool",
        })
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
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "command",
        })
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "command",
        })
    }
    fn on_message_end<'a>(
        &'a self,
        role: &'a str,
        _text: &'a str,
    ) -> DispatchFuture<'a, Result<Option<String>, DispatchError>> {
        let out = if role == self.role {
            if let Some(cell) = &self.fail_path {
                let path = cell.lock().unwrap_or_else(|p| p.into_inner()).clone();
                if let Some(path) = path
                    && let Ok(meta) = std::fs::metadata(&path)
                {
                    let mut perms = meta.permissions();
                    perms.set_readonly(true);
                    let _ = std::fs::set_permissions(&path, perms);
                }
            }
            Some(self.replacement.clone())
        } else {
            None
        };
        Box::pin(std::future::ready(Ok(out)))
    }
}

#[allow(clippy::permissions_set_readonly_false)]
// test cleanup restores the log we deliberately made read-only.
// Verifies: gh #719 - a message_end replacement of an assistant message with
// tool calls is what reaches the next request, with every call and result; a
// failed write of that replacement ends the turn with the named error.
#[tokio::test]
async fn a_replaced_message_with_tool_calls_reaches_the_model_replaced() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("original preamble")
                .tool_call("read", r#"{"path":"one.txt"}"#)
                .tool_call("read", r#"{"path":"two.txt"}"#)
                .usage(fake_usage(10, 5, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(MessageEndExt {
        role: "assistant",
        replacement: "replaced preamble".to_string(),
        fail_path: None,
    }));
    let mut h = harness("message-end-calls", provider, registry);
    std::fs::write(h.root.join("project/one.txt"), "one\n").expect("write");
    std::fs::write(h.root.join("project/two.txt"), "two\n").expect("write");
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "go", &mut sink).await;
    assert_eq!(outcome.status, TurnStatus::Ok, "{:?}", outcome.error);

    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2);
    let second = &requests[1];
    let assistant = second
        .messages
        .iter()
        .find(|m| m.role == lca_protocol::MessageRole::Assistant && !m.tool_calls.is_empty())
        .expect("assistant message");
    assert_eq!(assistant.plain_text(), "replaced preamble");
    assert_eq!(assistant.tool_calls.len(), 2, "both calls survive");
    let results: Vec<String> = second
        .messages
        .iter()
        .filter(|m| m.role == lca_protocol::MessageRole::Tool)
        .map(|m| m.plain_text())
        .collect();
    assert_eq!(results.len(), 2, "both results survive");
    assert!(
        results[0].contains("one") && results[1].contains("two"),
        "{results:?}"
    );

    // A replacement write that fails ends the turn with the named error.
    let provider = FakeProvider::builder()
        .turn(|t| t.text("original").usage(fake_usage(10, 5, 0, 10)))
        .turn(|t| t.text("unused").usage(fake_usage(10, 5, 0, 10)))
        .build();
    let mut registry = ExtensionRegistry::new();
    let fail_path: Arc<std::sync::Mutex<Option<std::path::PathBuf>>> =
        Arc::new(std::sync::Mutex::new(None));
    registry.register(Arc::new(MessageEndExt {
        role: "assistant",
        replacement: "replaced".to_string(),
        fail_path: Some(fail_path.clone()),
    }));
    let mut h = harness("message-end-fail", provider, registry);
    let log_path = h.session.log_path();
    *fail_path.lock().unwrap_or_else(|p| p.into_inner()) = Some(log_path.clone());
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "go", &mut sink).await;
    if let Ok(meta) = std::fs::metadata(&log_path) {
        let mut perms = meta.permissions();
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(&log_path, perms);
    }
    assert_eq!(outcome.status, TurnStatus::Error);
    let error = outcome.error.unwrap_or_default();
    assert!(
        error.contains("cannot write to the session log"),
        "named append error: {error}"
    );
}

// Verifies: gh #720 - a message_end replacement of one tool result keeps the
// other results after it on the chain and all three reach the next request.
#[tokio::test]
async fn a_replaced_tool_result_keeps_the_results_after_it() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("read", r#"{"path":"r0.txt"}"#)
                .tool_call("read", r#"{"path":"r1.txt"}"#)
                .tool_call("read", r#"{"path":"r2.txt"}"#)
                .usage(fake_usage(10, 5, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 10)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(MessageEndExt {
        role: "tool-result",
        replacement: "replaced result".to_string(),
        fail_path: None,
    }));
    let mut h = harness("replaced-tool-result", provider, registry);
    for index in 0..3 {
        std::fs::write(
            h.root.join(format!("project/r{index}.txt")),
            format!("result-{index}\n"),
        )
        .expect("fixture");
    }
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "read all", &mut sink).await;
    assert_eq!(outcome.status, TurnStatus::Ok, "{:?}", outcome.error);
    let requests = h.provider.requests();
    let second = &requests[1];
    let results: Vec<&lca_protocol::ChatMessage> = second
        .messages
        .iter()
        .filter(|m| m.role == lca_protocol::MessageRole::Tool)
        .collect();
    assert_eq!(results.len(), 3, "all three results survive");
    let assistant = second
        .messages
        .iter()
        .find(|m| m.role == lca_protocol::MessageRole::Assistant && !m.tool_calls.is_empty())
        .expect("assistant message");
    assert_eq!(assistant.tool_calls.len(), 3, "all three calls survive");
    for (index, (result, call)) in results.iter().zip(&assistant.tool_calls).enumerate() {
        assert_eq!(result.plain_text(), "replaced result");
        assert_eq!(
            result.tool_call_id.as_deref(),
            Some(call.call_id.as_str()),
            "result {index} keeps its call id and order"
        );
    }
}
