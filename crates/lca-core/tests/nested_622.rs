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
use common::hooks::{harness_shared, turn, turn_answering};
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

/// An orchestrator whose nested call meets an **end-of-turn** failure: it breaks
/// the grant store, then asks for a nested `shell` call whose answer would have
/// to be persisted. The nested `run_call_full` therefore reaches `authorize`,
/// which is *after* the child's `ToolStarted`, and the store failure ends the
/// turn there - the shape the shipped code answered and swallowed.
struct FatalOrchestrator {
    /// The grant store to break, set once the harness exists.
    grants: Mutex<Option<std::path::PathBuf>>,
    /// What the nested call answered, as text.
    reply: Mutex<Option<String>>,
}

impl Default for FatalOrchestrator {
    fn default() -> FatalOrchestrator {
        FatalOrchestrator {
            grants: Mutex::new(None),
            reply: Mutex::new(None),
        }
    }
}

impl FatalOrchestrator {
    fn break_grants_at(&self, grants: std::path::PathBuf) {
        *self
            .grants
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(grants);
    }
}

impl ExtensionDispatch for FatalOrchestrator {
    fn name(&self) -> &str {
        "fatal-orch"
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
            description: "nests into a failing turn".to_string(),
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
    fn execute_tool_for_turn<'a>(
        &'a self,
        call: &'a lca_protocol::ToolCall,
        view: Arc<dyn ToolsRegistryView>,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        let call_id = call.call_id.clone();
        Box::pin(async move {
            // The grants file is a directory from here on, so the nested call's
            // `Always` answer cannot be persisted - and a permission-store write
            // failure is an end-of-turn failure, not a tool result.
            let grants = self
                .grants
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .take();
            if let Some(grants) = grants {
                let _ = std::fs::remove_file(&grants);
                std::fs::create_dir_all(&grants).expect("block the grant store");
            }
            let Some(slot) = view.nested_slot() else {
                return Ok(ToolResult::error(call_id, "NO-TURN".to_string()));
            };
            let (reply_tx, reply_rx) = mpsc::channel();
            let request = lca_ext_abi::NestedCall {
                parent_call_id: call_id.clone(),
                name: "shell".to_string(),
                arguments: r#"{"command":"echo hi"}"#.to_string(),
                reply: reply_tx,
            };
            if slot.send(request).is_err() {
                return Ok(ToolResult::error(call_id, "DROPPED".to_string()));
            }
            let answer = match tokio::task::spawn_blocking(move || reply_rx.recv()).await {
                Ok(Ok(result)) => result.content,
                _ => "DROPPED".to_string(),
            };
            *self
                .reply
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(answer.clone());
            // The turn propagates the nested failure, so this future is dropped
            // before it returns; the value is here for a design that lets the
            // parent finish first.
            Ok(ToolResult::ok(call_id, format!("nested said: {answer}")))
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

// Verifies: gh #622 - **a nested call that ends the turn is still finished.** The
// child's `tool-call` pair is closed where the failure happened, through the same
// sink the start went through, and the turn ends because the failure was real.
// The shipped code answered the waiting guest and dropped the `TurnStep::End`, so
// the pair was only closed by the turn's safety net at the end ("the turn ended
// before this tool call finished") and the loop carried on from a failure it had
// swallowed.
#[tokio::test]
async fn a_nested_call_that_ends_the_turn_still_finishes() {
    let orchestrator = Arc::new(FatalOrchestrator::default());
    let registry = Arc::new({
        let mut registry = ExtensionRegistry::new();
        registry.register(orchestrator.clone());
        registry
    });
    let mut h = harness_shared("nested-fatal", calling("orchestrate"), registry);
    orchestrator.break_grants_at(h.root.join("grants.json"));

    let mut sink = CollectingSink::default();
    // `Always` is what makes the nested call write to the grant store; the store
    // is a directory by then, so that write is the turn's failure.
    let outcome = turn_answering(&mut h, "go", &mut sink, lca_permissions::Decision::Always).await;
    let started: Vec<String> = sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolStarted(call) => Some(call.call_id.clone()),
            _ => None,
        })
        .collect();
    assert!(
        started.iter().any(|id| id.contains('/')),
        "the nested call was announced: {started:?}"
    );
    let nested_id = started
        .iter()
        .find(|id| id.contains('/'))
        .expect("a nested id")
        .clone();

    let finishes: Vec<ToolResult> = sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolFinished(result) if result.call_id == nested_id => Some(result.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        finishes.len(),
        1,
        "the nested call is finished exactly once"
    );
    assert!(
        finishes[0]
            .content
            .contains("the turn failed while serving the nested call"),
        "paired where the failure happened: {}",
        finishes[0].content
    );
    assert!(
        !finishes[0]
            .content
            .contains("the turn ended before this tool call finished"),
        "not left to the turn-end safety net: {}",
        finishes[0].content
    );
    assert_eq!(
        finishes[0].status,
        lca_protocol::ToolResultStatus::Error,
        "the call failed before the tool could run"
    );

    assert_eq!(
        outcome.status,
        lca_core::TurnStatus::Error,
        "and the turn ends: a store failure inside a nested call is not a tool result"
    );

    // Every announced call is closed. The parent's own pair is the safety net's
    // (the turn abandoned it), and the nested one is closed before it.
    let mut open: Vec<String> = Vec::new();
    for event in &sink.events {
        match event {
            TurnEvent::ToolStarted(call) => open.push(call.call_id.clone()),
            TurnEvent::ToolFinished(result) => {
                let position = open
                    .iter()
                    .position(|id| id == &result.call_id)
                    .unwrap_or_else(|| panic!("a finish with no start: {}", result.call_id));
                open.remove(position);
            }
            _ => {}
        }
    }
    assert!(open.is_empty(), "unpaired calls: {open:?}");
}

// Verifies: gh #404 slice 3 - the child's measured duration reaches the parent's
// bounded nested record: a child that runs gets `duration_ms` stamped by the
// dispatch timer, and the parent's persisted `nested` entry carries it (the
// timeline the checklist row shows, and a resumed session keeps).
#[test]
fn a_nested_child_records_its_duration_on_the_parents_record() {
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
    let mut a = harness_shared("nested-duration", calling("orchestrate"), registry);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let mut sink = CollectingSink::default();
    // Release the orchestrator as soon as it reports it is inside.
    let releaser = std::thread::spawn(move || {
        let _ = inside_rx.blocking_recv();
        let _ = go_tx.send(());
    });
    runtime.block_on(turn(&mut a, "go", &mut sink));
    releaser.join().expect("releaser");

    let parent = sink
        .events
        .iter()
        .find_map(|event| match event {
            TurnEvent::ToolFinished(result) if result.content.contains("nested said") => {
                Some(result.clone())
            }
            _ => None,
        })
        .expect("the orchestrator's result");
    assert_eq!(
        parent.nested.len(),
        1,
        "one nested record: {:?}",
        parent.nested
    );
    assert!(
        parent.nested[0].duration_ms.is_some(),
        "the child's duration is recorded, not dropped: {:?}",
        parent.nested[0]
    );
}
