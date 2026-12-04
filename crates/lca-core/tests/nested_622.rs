//! Gh #622: **a nested call belongs to the turn that started it.**
//!
//! The defect: the nested-call endpoint lived on `ExtensionRegistry`, in a
//! `Mutex<Option<UnboundedSender<…>>>` field, and the registry is **shared across
//! sessions** (`lca_sdk::Session::with_extensions` hands out one `Arc`). Session
//! B starting a turn overwrote session A's sender, so A's orchestrating tool
//! delivered its nested call to B's executor - or, once B's turn was over, to a
//! receiver that no longer existed, which also made A's `select!` spin at 100% of
//! a core (the loop matched `Some` and fell through on `None`).
//!
//! The endpoint is per turn now, and it travels with the call
//! (`execute_tool_for_turn`), so the row below runs two turns on one registry
//! with B's install happening *between* A's orchestrator starting and its nested
//! send - the exact window the shared slot lost.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failing assertion.
mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use common::CollectingSink;
use common::hooks::{harness_shared, turn};
use lca_core::{ExtensionRegistry, TurnEvent};
use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, ToolsRegistryView, World};
use lca_protocol::{CommandEffect, CommandSpec, DispatchError, ToolExposure, ToolResult, ToolSpec};
use lca_testkit::{FakeProvider, fake_usage};

/// The orchestrator: on a tool call, wait for the test's go-ahead, then make one
/// nested call for `target` **through the view this call was handed**, and report
/// what came back.
struct Orchestrator {
    /// Signalled when the orchestrator is inside its call (before the go-ahead).
    inside: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    /// The test's go-ahead: released only after the other turn has run.
    go: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    /// The reply the nested call produced, as text.
    reply: Mutex<Option<String>>,
}

impl Orchestrator {
    fn new(
        inside: tokio::sync::oneshot::Sender<()>,
        go: tokio::sync::oneshot::Receiver<()>,
    ) -> Orchestrator {
        Orchestrator {
            inside: Mutex::new(Some(inside)),
            go: Mutex::new(Some(go)),
            reply: Mutex::new(None),
        }
    }
}

impl ExtensionDispatch for Orchestrator {
    fn name(&self) -> &str {
        "orch"
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::Tool]
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Ok(vec![ToolSpec {
            name: "orchestrate".to_string(),
            description: "nests".to_string(),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: None,
            exposure: ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: Default::default(),
        }])
    }
    fn execute_tool<'a>(
        &'a self,
        call: &'a lca_protocol::ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Ok(ToolResult::error(
            call.call_id.clone(),
            "this call needs a turn's tools surface".to_string(),
        ))))
    }
    /// The turn hands its own surface in (gh #622): the nested call goes to *this*
    /// turn's endpoint, never to another session's.
    fn execute_tool_for_turn<'a>(
        &'a self,
        call: &'a lca_protocol::ToolCall,
        view: Arc<dyn ToolsRegistryView>,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        let call_id = call.call_id.clone();
        Box::pin(async move {
            // The test's ordering gates are async: a blocking wait inside this
            // future would keep the turn from serving its own nested call (the
            // serving happens in the `select!` this future is one arm of).
            if let Some(inside) = self
                .inside
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .take()
            {
                let _ = inside.send(());
            }
            let go = self
                .go
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .take();
            if let Some(go) = go {
                let _ = go.await;
            }
            let Some(slot) = view.nested_slot() else {
                return Ok(ToolResult::error(
                    call_id,
                    "NO-TURN: no nested endpoint".to_string(),
                ));
            };
            let (reply_tx, reply_rx) = mpsc::channel();
            let request = lca_ext_abi::NestedCall {
                parent_call_id: call_id.clone(),
                name: "target".to_string(),
                arguments: "{}".to_string(),
                reply: reply_tx,
            };
            if slot.send(request).is_err() {
                return Ok(ToolResult::error(
                    call_id,
                    "DROPPED: the endpoint is gone".to_string(),
                ));
            }
            // The turn serves the nested call on its own task; wait off this
            // one so the `select!` can run that arm.
            let answer = match tokio::task::spawn_blocking(move || reply_rx.recv()).await {
                Ok(Ok(result)) => result.content,
                _ => "DROPPED: no reply".to_string(),
            };
            *self
                .reply
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(answer.clone());
            Ok(ToolResult {
                call_id,
                status: lca_protocol::ToolResultStatus::Ok,
                content: format!("nested said: {answer}"),
                truncated: false,
                exit_code: None,
                full_output_path: None,
                nested: Vec::new(),
                duration_ms: None,
                images: Vec::new(),
                extras: Default::default(),
            })
        })
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Ok(Vec::new())
    }
}

/// The nested target: counts its runs and answers a fixed string.
struct Target {
    runs: Arc<AtomicUsize>,
}

impl ExtensionDispatch for Target {
    fn name(&self) -> &str {
        "target-ext"
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::Tool]
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Ok(vec![ToolSpec {
            name: "target".to_string(),
            description: "nested target".to_string(),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: None,
            exposure: ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: Default::default(),
        }])
    }
    fn execute_tool<'a>(
        &'a self,
        call: &'a lca_protocol::ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let result = ToolResult {
            call_id: call.call_id.clone(),
            status: lca_protocol::ToolResultStatus::Ok,
            content: "TARGET-RAN".to_string(),
            truncated: false,
            exit_code: None,
            full_output_path: None,
            nested: Vec::new(),
            duration_ms: None,
            images: Vec::new(),
            extras: Default::default(),
        };
        Box::pin(std::future::ready(Ok(result)))
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Ok(Vec::new())
    }
}

/// A provider that calls `tool`, then closes with text.
fn calling(tool: &str) -> FakeProvider {
    FakeProvider::builder()
        .turn(|t| t.tool_call(tool, "{}").usage(fake_usage(10, 10, 0, 10)))
        .turn(|t| t.text("done").usage(fake_usage(20, 5, 10, 0)))
        .build()
}

// Verifies: gh #622 - **a nested call belongs to the turn that started it.** Two
// turns share one registry; the second installs its own `tools` surface while the
// first is inside its orchestrator, and the first's nested call still reaches the
// first turn's executor.
#[test]
fn a_nested_call_belongs_to_the_turn_that_started_it() {
    let (inside_tx, inside_rx) = tokio::sync::oneshot::channel();
    let (go_tx, go_rx) = tokio::sync::oneshot::channel();
    let orchestrator = Arc::new(Orchestrator::new(inside_tx, go_rx));
    let runs = Arc::new(AtomicUsize::new(0));

    let registry = Arc::new({
        let mut registry = ExtensionRegistry::new();
        registry.register(orchestrator.clone());
        registry.register(Arc::new(Target { runs: runs.clone() }));
        registry
    });

    // Turn A: calls the orchestrator, which blocks inside until released.
    let mut a = harness_shared("nested-a", calling("orchestrate"), registry.clone());
    // Turn B: an ordinary text turn on the same registry.
    let b_provider = FakeProvider::builder()
        .turn(|t| t.text("B's answer").usage(fake_usage(10, 5, 0, 5)))
        .build();
    let mut b = harness_shared("nested-b", b_provider, registry.clone());

    // A runs on its own thread with its own runtime: the turn's future is not
    // `Send` (the permission prompt is a `&mut dyn`), and the point of the row is
    // that the two turns overlap.
    let a_thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let mut sink = CollectingSink::default();
        runtime.block_on(turn(&mut a, "go", &mut sink));
        sink
    });

    // A is now inside the orchestrator. B runs its whole turn - installing and
    // then closing its own `tools` surface - before A is released.
    inside_rx
        .blocking_recv()
        .expect("A reached its orchestrator");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mut b_sink = CollectingSink::default();
    runtime.block_on(turn(&mut b, "hello", &mut b_sink));
    let b_results: Vec<ToolResult> = b_sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolFinished(result) => Some(result.clone()),
            _ => None,
        })
        .collect();
    assert!(
        b_results.is_empty(),
        "B ran no tool, so it received no nested call: {b_results:?}"
    );

    go_tx.send(()).expect("release A");
    let a_sink = a_thread.join().expect("A's turn finished");

    let reply = orchestrator
        .reply
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
        .expect("the orchestrator recorded the reply");
    assert_eq!(
        reply, "TARGET-RAN",
        "A's nested call reached A's own turn, not B's closed one"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1, "the target ran once, for A");
    let results: Vec<ToolResult> = a_sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolFinished(result) => Some(result.clone()),
            _ => None,
        })
        .collect();
    assert!(
        results
            .iter()
            .any(|result| result.content.contains("nested said: TARGET-RAN")),
        "A's own result carries the nested answer: {results:?}"
    );
}
