//! Gh #622: **the gate that decides what the model may call is the gate that
//! decides what runs.**
//!
//! The defect: `build_request` filtered the request's tool list through the
//! active set, the tool's exposure, its extension's enabled bit and the
//! built-in selection, and then `execute_after_permission` checked **none** of
//! them - it asked `tool_owner` "who owns this name?" and ran whatever answered.
//! A model that emitted a call for a disabled extension's tool, a `Hidden` tool,
//! an orchestrator-only `Codemode` tool, a deactivated `ActiveSet` entry, or a
//! built-in excluded with `--no-builtin-tools` got it executed.
//!
//! Every row here emits the call **directly to the executor** - the model should
//! not have made it, which is exactly the case the old path assumed away - and
//! asserts a refusal that names the tool, with the tool never running.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::CollectingSink;
use common::hooks::{harness, turn, turn_answering};
use lca_core::{ExtensionRegistry, TurnEvent};
use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_protocol::{CommandEffect, CommandSpec, DispatchError, ToolExposure, ToolResult, ToolSpec};
use lca_testkit::{FakeProvider, fake_usage};
use lca_tools::{ExecOutcome, HostExecRequest, HostExecutor, HostOps, ToolExecutor};

/// One tool, one exposure, and a counter for "did it run?".
struct ToolExt {
    name: &'static str,
    tool: &'static str,
    exposure: ToolExposure,
    runs: Arc<AtomicUsize>,
}

impl ToolExt {
    fn new(name: &'static str, tool: &'static str, exposure: ToolExposure) -> ToolExt {
        ToolExt {
            name,
            tool,
            exposure,
            runs: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }
}

impl ExtensionDispatch for ToolExt {
    fn name(&self) -> &str {
        self.name
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::Tool]
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Ok(vec![ToolSpec {
            name: self.tool.to_string(),
            description: "probe".to_string(),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: None,
            exposure: self.exposure,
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
            content: "RAN".to_string(),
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

/// A provider that emits one call for `tool`, then a text turn to close.
fn calling(tool: &str) -> FakeProvider {
    FakeProvider::builder()
        .turn(|t| t.tool_call(tool, "{}").usage(fake_usage(10, 10, 0, 10)))
        .turn(|t| t.text("done").usage(fake_usage(20, 5, 10, 0)))
        .build()
}

/// The one tool result the turn produced.
fn only_result(sink: &CollectingSink) -> ToolResult {
    let mut results: Vec<ToolResult> = sink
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

// Verifies: gh #622 - **a disabled extension's tool cannot run even when the
// model calls it.** The shipped executor asked only who owned the name, so the
// call ran; the refusal now names the tool and the extension, and the tool's own
// `execute_tool` is never reached.
#[tokio::test]
async fn a_disabled_tool_cannot_run_even_if_the_model_calls_it() {
    let ext = Arc::new(ToolExt::new("gate", "probe", ToolExposure::Direct));
    let runs = ext.clone();
    let mut registry = ExtensionRegistry::new();
    registry.register(ext);
    registry.set_enabled("gate", false);
    let mut h = harness("disabled-tool", calling("probe"), registry);
    let mut sink = CollectingSink::default();

    turn(&mut h, "call it", &mut sink).await;

    let result = only_result(&sink);
    assert_eq!(result.status, lca_protocol::ToolResultStatus::Error);
    assert!(
        result.content.contains("`probe`") && result.content.contains("disabled"),
        "the refusal names the tool and the reason: {}",
        result.content
    );
    assert_eq!(runs.runs(), 0, "the tool never executed");
}

// Verifies: gh #622 - **a `Hidden` tool cannot run.** Registered-but-unreachable
// means unreachable from every origin; the shipped path ran it because the name
// was in the table.
#[tokio::test]
async fn a_hidden_tool_cannot_run() {
    let ext = Arc::new(ToolExt::new("gate", "quiet", ToolExposure::Hidden));
    let runs = ext.clone();
    let mut registry = ExtensionRegistry::new();
    registry.register(ext);
    let mut h = harness("hidden-tool", calling("quiet"), registry);
    let mut sink = CollectingSink::default();

    turn(&mut h, "call it", &mut sink).await;

    let result = only_result(&sink);
    assert_eq!(result.status, lca_protocol::ToolResultStatus::Error);
    assert!(
        result.content.contains("`quiet`") && result.content.contains("hidden"),
        "the refusal names the exposure: {}",
        result.content
    );
    assert_eq!(runs.runs(), 0, "the tool never executed");
}

// Verifies: gh #622 - **an orchestrator-only `Codemode` tool cannot run as a
// top-level call.** It is never declared to the model, so the model calling it is
// exactly the case the old path executed; a nested call still reaches it, which
// is what `codemode` is for.
#[tokio::test]
async fn a_codemode_tool_cannot_run_as_a_top_level_call() {
    let ext = Arc::new(ToolExt::new("gate", "code", ToolExposure::Codemode));
    let runs = ext.clone();
    let mut registry = ExtensionRegistry::new();
    registry.register(ext);
    let mut h = harness("codemode-tool", calling("code"), registry);
    let mut sink = CollectingSink::default();

    turn(&mut h, "call it", &mut sink).await;

    let result = only_result(&sink);
    assert_eq!(result.status, lca_protocol::ToolResultStatus::Error);
    assert!(
        result.content.contains("`code`") && result.content.contains("codemode"),
        "the refusal names the exposure: {}",
        result.content
    );
    assert_eq!(runs.runs(), 0, "the tool never executed");
}

// Verifies: gh #622 - **a built-in excluded from the session's selection cannot
// run.** `--no-builtin-tools` / `--exclude-tools shell` filtered the declaration
// and nothing else, so a model calling `shell` anyway got a shell.
#[tokio::test]
async fn an_excluded_builtin_cannot_run() {
    let registry = ExtensionRegistry::new();
    // The selection names one built-in; `shell` is not it.
    registry.set_builtin_active(Some(
        ["read".to_string()]
            .into_iter()
            .collect::<std::collections::HashSet<_>>(),
    ));
    let mut h = harness("excluded-builtin", calling("shell"), registry);
    let mut sink = CollectingSink::default();

    turn(&mut h, "call it", &mut sink).await;

    let result = only_result(&sink);
    assert_eq!(result.status, lca_protocol::ToolResultStatus::Error);
    assert!(
        result.content.contains("`shell`") && result.content.contains("excluded"),
        "the refusal names the built-in: {}",
        result.content
    );
    assert!(
        !h.prompt.asked().iter().any(|asked| asked.contains("shell")),
        "a tool that may not run is not worth prompting about"
    );
}

// Verifies: gh #622 - **the declared set and the runnable set are one answer.**
// The matrix is active/inactive x exposure x enabled/disabled x builtin, and for
// every cell "the request declares it" equals "a model call may run it". The
// structural half names `callable` in both readers, so a second predicate cannot
// appear without reddening this row.
#[test]
fn the_declared_tool_set_and_the_runnable_set_come_from_one_predicate() {
    let mut registry = ExtensionRegistry::new();
    let matrix = [
        ("direct-on", ToolExposure::Direct, true),
        ("direct-off", ToolExposure::Direct, false),
        ("deferred", ToolExposure::Deferred, true),
        ("codemode", ToolExposure::Codemode, true),
        ("model-only", ToolExposure::ModelOnly, true),
        ("hidden", ToolExposure::Hidden, true),
    ];
    // One extension per tool: the enabled bit is per extension, so sharing one
    // would make the "disabled" cell disable the whole matrix.
    for (name, exposure, enabled) in matrix {
        let owner: &'static str = match name {
            "direct-on" => "ext-direct-on",
            "direct-off" => "ext-direct-off",
            "deferred" => "ext-deferred",
            "codemode" => "ext-codemode",
            "model-only" => "ext-model-only",
            _ => "ext-hidden",
        };
        registry.register(Arc::new(ToolExt::new(owner, name, exposure)));
        if !enabled {
            registry.set_enabled(owner, false);
        }
    }
    // A discovery makes one deferred tool declared.
    registry.note_discovered(&["deferred".to_string()]);
    // A selection that holds exactly the "on" direct tool: `direct-off` is
    // deactivated, `direct-on` is not.
    registry.set_active_tools(&[
        "direct-on".to_string(),
        "codemode".to_string(),
        "deferred".to_string(),
    ]);

    let declared: Vec<String> = registry
        .declared_tool_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    for (name, exposure, enabled) in matrix {
        let runnable = registry.is_model_callable(name);
        assert_eq!(
            declared.iter().any(|tool| tool == name),
            runnable,
            "`{name}` ({exposure:?}, enabled={enabled}): declared and runnable must agree"
        );
        // The orchestrator's answer, pinned separately: the two origins are
        // different sets by design, and this is where that difference lives.
        let nested = registry.is_callable(name);
        let expected_nested = enabled
            && match exposure {
                ToolExposure::Direct => name == "direct-on",
                ToolExposure::Codemode | ToolExposure::Deferred => true,
                ToolExposure::ModelOnly | ToolExposure::Hidden => false,
            };
        assert_eq!(nested, expected_nested, "`{name}`: nested origin");
    }

    // Built-ins: the request declares one when the selection holds it, and the
    // predicate answers the same way (including the pi-name aliases, which ask
    // about the tool that will actually run).
    for name in lca_core::BUILTIN_TOOLS {
        let runnable = registry.is_model_callable(name);
        assert_eq!(
            runnable,
            registry.is_builtin_active(name),
            "`{name}`: a built-in is declared exactly when the selection holds it"
        );
    }
    assert!(
        registry.is_model_callable("bash"),
        "the `bash` alias asks about `shell`, which is active"
    );

    // The structural half: both readers ask the one predicate.
    let source = |relative: &str| {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join(relative),
        )
        .unwrap_or_else(|err| panic!("read {relative}: {err}"))
    };
    let declared_source = source("registry/tools.rs");
    assert!(
        declared_source.contains("self.callable(")
            && declared_source.contains("DispatchOrigin::ModelTopLevel")
            && declared_source.contains("plan_mode"),
        "declaration reads the one predicate, with the turn's plan mode (a second filter here is the defect)"
    );
    let request_source = source("turn/request.rs");
    assert!(
        request_source.contains(".callable(")
            && request_source.contains("DispatchOrigin::ModelTopLevel")
            && request_source.contains("self.config.plan_mode"),
        "the request builder reads the one predicate, with the turn's plan mode"
    );
    let execute_source = source("turn/execute.rs");
    assert!(
        execute_source.contains("registry.callable(")
            && execute_source.contains("DispatchOrigin::of_depth(depth)")
            && execute_source.contains("self.config.plan_mode"),
        "execution reads the one predicate, with the turn's plan mode"
    );
}

// Verifies: gh #687 - a build with no command runner declares neither `shell`
// nor `delegate`, and a model call for `shell` is refused by name.
#[tokio::test]
async fn a_build_without_a_shell_declares_and_runs_neither_shell_nor_delegate() {
    let registry = ExtensionRegistry::new();
    let provider = FakeProvider::builder()
        .turn(|turn| turn.tool_call("shell", "{}").usage(fake_usage(10, 5, 0, 0)))
        .turn(|turn| turn.text("done").usage(fake_usage(20, 5, 0, 0)))
        .turn(|turn| turn.tool_call("bash", "{}").usage(fake_usage(10, 5, 0, 0)))
        .turn(|turn| turn.text("done").usage(fake_usage(20, 5, 0, 0)))
        .build();
    let mut h = harness("no-runner-declares", provider, registry);
    h.tools = ToolExecutor::new(
        Arc::new(HostOps::files_only()),
        h.root.join("project"),
        h.root.join("project"),
        65536,
        Some(std::time::Duration::from_secs(30)),
    );
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "try a command", &mut sink).await;
    assert!(outcome.error.is_none(), "{:?}", outcome.error);

    let requests = h.provider.requests();
    let declared: Vec<&str> = requests[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(
        !declared.contains(&"shell") && !declared.contains(&"delegate"),
        "neither built-in is offered without a runner: {declared:?}"
    );
    let result = only_result(&sink);
    assert_eq!(result.status, lca_protocol::ToolResultStatus::Error);
    assert!(
        result.content.contains("`shell` cannot run here"),
        "the refusal names the tool: {}",
        result.content
    );
    assert!(
        result.content.contains("this build cannot start programs")
            && result.content.contains("nothing ran"),
        "and says what happened: {}",
        result.content
    );

    let mut bash_sink = CollectingSink::default();
    let bash_outcome = turn(&mut h, "try the alias", &mut bash_sink).await;
    assert!(bash_outcome.error.is_none(), "{:?}", bash_outcome.error);
    let bash_result = only_result(&bash_sink);
    assert_eq!(bash_result.status, lca_protocol::ToolResultStatus::Error);
    assert!(
        bash_result.content.contains("`shell` cannot run here")
            && bash_result.content.contains("nothing ran"),
        "the alias reaches the same canonical refusal: {}",
        bash_result.content
    );
    assert!(!h.config.extensions.is_model_callable("bash"));
}

// Verifies: gh #687 - selecting `delegate` explicitly cannot bring it back on a
// build without workers; the selection does not override unavailability.
#[tokio::test]
async fn selecting_delegate_cannot_bring_it_back() {
    let registry = ExtensionRegistry::new();
    registry.set_builtin_active(Some(
        ["delegate".to_string(), "shell".to_string()]
            .into_iter()
            .collect(),
    ));
    let mut h = harness(
        "no-runner-delegate-selection",
        calling("delegate"),
        registry,
    );
    h.tools = ToolExecutor::new(
        Arc::new(HostOps::files_only()),
        h.root.join("project"),
        h.root.join("project"),
        65536,
        Some(std::time::Duration::from_secs(30)),
    );
    let mut sink = CollectingSink::default();
    let _ = turn(&mut h, "try to delegate", &mut sink).await;
    let requests = h.provider.requests();
    let declared: Vec<&str> = requests[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(
        !declared.contains(&"delegate") && !declared.contains(&"shell"),
        "unavailable beats the explicit selection: {declared:?}"
    );
    assert!(!h.config.extensions.is_builtin_active("delegate"));
    assert!(!h.config.extensions.is_model_callable("delegate"));
    let result = only_result(&sink);
    assert_eq!(result.status, lca_protocol::ToolResultStatus::Error);
    assert!(
        result.content.contains("`delegate` cannot run here"),
        "{}",
        result.content
    );
}

struct EchoExecutor;

impl HostExecutor for EchoExecutor {
    fn run<'a>(
        &'a self,
        _request: HostExecRequest,
        on_output: &'a mut (dyn FnMut(&[u8]) + Send),
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = std::io::Result<ExecOutcome>> + Send + 'a>,
    > {
        on_output(b"host ran");
        Box::pin(std::future::ready(Ok(ExecOutcome::Exit { code: 0 })))
    }
}

// Verifies: gh #687 - an embedder-supplied executor brings `shell` back and
// never `delegate`; the supplied shell runs through the host.
#[tokio::test]
async fn an_executor_brings_shell_back_and_not_delegate() {
    let registry = ExtensionRegistry::new();
    registry.set_builtin_active(Some(
        ["delegate".to_string(), "shell".to_string()]
            .into_iter()
            .collect(),
    ));
    let provider = FakeProvider::builder()
        .turn(|turn| {
            turn.tool_call("shell", r#"{"command":"echo hi"}"#)
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|turn| turn.text("done").usage(fake_usage(20, 5, 0, 0)))
        .build();
    let mut h = harness("runner-restores-shell", provider, registry);
    h.tools = ToolExecutor::new(
        Arc::new(HostOps::with_executor(Arc::new(EchoExecutor))),
        h.root.join("project"),
        h.root.join("project"),
        65536,
        Some(std::time::Duration::from_secs(30)),
    );
    let mut sink = CollectingSink::default();
    let outcome = turn_answering(
        &mut h,
        "run it",
        &mut sink,
        lca_permissions::Decision::Always,
    )
    .await;
    assert!(outcome.error.is_none(), "{:?}", outcome.error);

    let requests = h.provider.requests();
    let declared: Vec<&str> = requests[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(
        declared.contains(&"shell"),
        "the runner makes shell declared: {declared:?}"
    );
    assert!(
        !declared.contains(&"delegate"),
        "delegate stays unavailable: {declared:?}"
    );
    assert!(h.config.extensions.is_model_callable("bash"));
    assert!(!h.config.extensions.is_model_callable("delegate"));
    let result = only_result(&sink);
    assert_eq!(
        result.status,
        lca_protocol::ToolResultStatus::Ok,
        "{}",
        result.content
    );
    assert!(
        result.content.contains("host ran"),
        "the host executor ran the command: {}",
        result.content
    );
}
