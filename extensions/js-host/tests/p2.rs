//! Gh #192 phase P2 (ADR-0060): the `codemode` tool runs real nested tool calls
//! through `serve_nested` (callable gate, hooks, permissions, `<parent>/<n>`
//! ids, redaction), exposes callable discovery (`searchTools`/`describeTool`/
//! `ALL_TOOLS`), maps structured/image results, persists session-keyed
//! `store`/`load` only on success, and refuses the nested-call/output caps.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use js_host::{MANIFEST, MAX_NESTED_CALLS, TOOL_NAME};
use lca_core::{
    Agent, AgentConfig, ExtensionRegistry, TurnEvent, TurnOutcome, TurnSink, TurnStatus,
};
use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, WasmExtension};
use lca_permissions::{Action, Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{
    CommandEffect, CommandSpec, DispatchError, ImageContent, ToolCall, ToolExposure, ToolNamespace,
    ToolResult, ToolResultStatus, ToolSpec,
};
use lca_session::SessionStore;
use lca_testkit::{FakeProvider, fake_usage};
use lca_tools::{CancelFlag, NativeOps, SessionScopeGuard, ToolExecutor};

const COMPONENT: &[u8] = include_bytes!("../fixtures/component.wasm");
const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4];
const SECRET: &str = "sk-proj-1234567890abcdef";

struct AlwaysPrompt;
impl PermissionPrompt for AlwaysPrompt {
    fn ask(&mut self, _action: &Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct DenyShellPrompt {
    asked: Arc<Mutex<Vec<String>>>,
}
impl PermissionPrompt for DenyShellPrompt {
    fn ask(&mut self, action: &Action) -> Decision {
        self.asked
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(action.display());
        match action {
            Action::Shell { .. } => Decision::Denied,
            _ => Decision::Always,
        }
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

#[derive(Default)]
struct CollectingSink {
    events: Vec<TurnEvent>,
}
impl TurnSink for CollectingSink {
    fn on_event(&mut self, event: TurnEvent) {
        self.events.push(event);
    }
}

struct Fixture {
    root: PathBuf,
    workspace: PathBuf,
    _host: ExtHost,
    handle: WasmExtension,
    grants: Arc<Mutex<GrantStore>>,
}

impl Fixture {
    fn new(tag: &str) -> Fixture {
        let root = lca_testkit::scratch_path(&format!("lca-js-host-p2-{tag}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        let workspace = root.join("workspace");
        let grants = Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        ));
        let env = Arc::new(HostEnvironment {
            roots: ScopeRoots {
                workspace: workspace.clone(),
                private: root.join("private"),
                home_config: root.join("config"),
                temp: root.join("tmp"),
                state_dir: root.join("data"),
            },
            prompt: Arc::new(Mutex::new(AlwaysPrompt)),
            grant_store: grants.clone(),
            project: workspace.clone(),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        });
        let mut host = ExtHost::new(
            ExtensionLimits {
                memory_bytes: 64 * 1024 * 1024,
                fuel_per_call: 1_000_000_000,
                log_limit_bytes: 4096,
                cancel_grace: std::time::Duration::ZERO,
                on_crash: lca_ext_host::OnCrash::Disable,
                exclusive: false,
            },
            env,
        );
        let handle = host.load(COMPONENT, MANIFEST).expect("js-host loads");
        Fixture {
            root,
            workspace,
            _host: host,
            handle,
            grants,
        }
    }
}

fn call_script(
    handle: &WasmExtension,
    call_id: &str,
    code: &str,
    session: Option<&str>,
) -> ToolResult {
    let _scope = SessionScopeGuard::enter(session);
    let call = ToolCall {
        call_id: call_id.to_string(),
        name: TOOL_NAME.to_string(),
        arguments: serde_json::json!({ "code": code }).to_string(),
        parent_call_id: None,
    };
    handle.execute(&call).expect("the guest answers")
}

fn provider_for(code: &str) -> FakeProvider {
    let arguments = serde_json::json!({ "code": code }).to_string();
    let provider = FakeProvider::builder()
        .turn(move |t| {
            t.tool_call("codemode", &arguments)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| t.text("done").usage(fake_usage(20, 5, 10, 0)))
        .build();
    let _ = &code;
    provider
}

async fn run_turn(
    fixture: &Fixture,
    registry: ExtensionRegistry,
    provider: FakeProvider,
    session_name: &str,
    prompt: &mut dyn PermissionPrompt,
) -> (CollectingSink, TurnOutcome) {
    let store = SessionStore::new(fixture.root.join("data"));
    let session = store
        .create_session(&fixture.workspace, session_name)
        .expect("session");
    let mut tools = ToolExecutor::new(
        Arc::new(NativeOps::default()),
        fixture.workspace.clone(),
        fixture.workspace.clone(),
        65536,
        Some(Duration::from_secs(30)),
    );
    let config = AgentConfig {
        provider: "fake".to_string(),
        model: "faux-1".to_string(),
        retry_base_delay: Duration::ZERO,
        extensions: Arc::new(registry),
        ..AgentConfig::default()
    };
    let mut sink = CollectingSink::default();
    let mut agent = Agent::new(
        &store,
        &session,
        &provider,
        &mut tools,
        fixture.grants.clone(),
        prompt,
        None,
        config,
    );
    let outcome = agent
        .run_turn("run a codemode script", &mut sink, &CancelFlag::new())
        .await;
    (sink, outcome)
}

fn parent_and_children(sink: &CollectingSink) -> (ToolResult, Vec<ToolCall>, Vec<ToolResult>) {
    let started: Vec<ToolCall> = sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolStarted(call) => Some(call.clone()),
            _ => None,
        })
        .collect();
    let finished: Vec<ToolResult> = sink
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolFinished(result) => Some(result.clone()),
            _ => None,
        })
        .collect();
    let parent_call = started
        .iter()
        .find(|call| call.name == "codemode" && call.parent_call_id.is_none())
        .expect("the codemode call started");
    let parent = finished
        .iter()
        .find(|result| result.call_id == parent_call.call_id)
        .cloned()
        .expect("the codemode result finished");
    let children = started
        .iter()
        .filter(|call| call.parent_call_id.as_deref() == Some(parent_call.call_id.as_str()))
        .cloned()
        .collect();
    let child_results = finished
        .iter()
        .filter(|result| {
            result
                .call_id
                .starts_with(&format!("{}/", parent_call.call_id))
        })
        .cloned()
        .collect();
    (parent, children, child_results)
}

fn spec(
    name: &str,
    description: &str,
    exposure: ToolExposure,
    output_schema: Option<serde_json::Value>,
    namespace: Option<ToolNamespace>,
) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: description.to_string(),
        parameters: serde_json::json!({"type": "object", "properties": {}}),
        output_schema,
        exposure,
        namespace,
        annotations: None,
        extras: BTreeMap::new(),
    }
}

struct FakeExt {
    name: &'static str,
    specs: Vec<ToolSpec>,
    calls: Arc<AtomicUsize>,
}

impl ExtensionDispatch for FakeExt {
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
        Ok(self.specs.clone())
    }
    fn execute_tool<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let result = if !self.specs.iter().any(|spec| spec.name == call.name) {
            ToolResult::error(
                call.call_id.clone(),
                format!("unknown tool `{}`", call.name),
            )
        } else if call.name == "report" {
            let mut result = ToolResult::ok(call.call_id.clone(), "the answer is 42");
            result.extras.insert(
                "structured_content".to_string(),
                r#"{"answer":42}"#.to_string(),
            );
            result
        } else if call.name == "photo" {
            let mut result = ToolResult::ok(call.call_id.clone(), "a photo");
            result.images.push(ImageContent {
                media_type: "image/png".to_string(),
                bytes: PNG.to_vec(),
            });
            result
        } else if call.name == "leak" {
            ToolResult::ok(call.call_id.clone(), format!("OPENAI_API_KEY={SECRET}"))
        } else {
            ToolResult::ok(call.call_id.clone(), format!("{} ran", call.name))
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

// Verifies: gh #192 P2 row - `tools.read` and `tools.shell` go through the
// real nested dispatch path: the host stamps `<parent>/<n>` call ids, the
// permission layer asks and denies the shell, the nested redaction pass masks
// a secret in the read result, and the parent carries the bounded nested
// records.
#[tokio::test]
async fn a_script_calls_tools_through_the_real_nested_permission_path() {
    let fixture = Fixture::new("permission");
    std::fs::write(
        fixture.workspace.join("notes.txt"),
        format!("hello from file\nOPENAI_API_KEY={SECRET}\n"),
    )
    .expect("seed file");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(fixture.handle.clone()));
    registry.register(Arc::new(FakeExt {
        name: "leak-ext",
        specs: vec![spec(
            "leak",
            "returns a secret-shaped string for the redaction row",
            ToolExposure::Direct,
            None,
            None,
        )],
        calls: Arc::new(AtomicUsize::new(0)),
    }));
    let script = r#"
const settled = await Promise.allSettled([
  tools.read({ path: "notes.txt" }),
  tools.shell({ command: "echo nope" }),
  tools.leak({})
]);
const read = settled[0].status === "fulfilled" ? settled[0].value : "READ-FAILED:" + settled[0].reason.message;
const denied = settled[1].status === "rejected" ? settled[1].reason.message : "SHELL-RAN:" + settled[1].value;
const leak = settled[2].status === "fulfilled" ? settled[2].value : "LEAK-FAILED:" + settled[2].reason.message;
return JSON.stringify({
  readHasFile: read.indexOf("hello from file") !== -1,
  secretSeen: read.indexOf("sk-proj-1234567890abcdef") !== -1,
  redactedSeen: read.indexOf("<redacted>") !== -1,
  leakSeen: leak.indexOf("sk-proj-1234567890abcdef") !== -1,
  leakRedacted: leak.indexOf("<redacted>") !== -1,
  denied: denied
});
"#;
    let provider = provider_for(script);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let mut prompt = DenyShellPrompt {
        asked: asked.clone(),
    };
    let (sink, outcome) = run_turn(
        &fixture,
        registry,
        provider,
        "permission-session",
        &mut prompt,
    )
    .await;
    assert_eq!(outcome.status, TurnStatus::Ok, "{:?}", outcome.error);
    let fuel = fixture
        .handle
        .last_call_fuel()
        .expect("the representative codemode call reports its fuel");
    assert!(
        fuel > 0 && fuel < 1_000_000_000,
        "a representative nested script stays below the manifest 1e9 fuel cap: {fuel}"
    );
    eprintln!("P2_REPRESENTATIVE_CODE_MODE_FUEL={fuel}");

    let (parent, children, _child_results) = parent_and_children(&sink);
    assert_eq!(parent.status, ToolResultStatus::Ok, "{}", parent.content);
    assert_eq!(
        children
            .iter()
            .map(|call| (call.name.as_str(), call.call_id.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("read", format!("{}/1", parent.call_id)),
            ("shell", format!("{}/2", parent.call_id)),
            ("leak", format!("{}/3", parent.call_id)),
        ],
        "the real turn stamped `<parent>/<n>` ids in order"
    );
    assert_eq!(
        parent.nested.len(),
        3,
        "the parent keeps three nested records"
    );
    assert_eq!(
        parent
            .nested
            .iter()
            .map(|record| record.name.as_str())
            .collect::<Vec<_>>(),
        vec!["read", "shell", "leak"]
    );
    assert!(
        parent.content.contains("\"readHasFile\":true"),
        "the script received the read text: {}",
        parent.content
    );
    assert!(
        parent.content.contains("\"redactedSeen\":true"),
        "the nested redaction pass masked the secret before the script saw it: {}",
        parent.content
    );
    assert!(
        parent.content.contains("\"secretSeen\":false") && !parent.content.contains(SECRET),
        "the secret never reached the script: {}",
        parent.content
    );
    assert!(
        parent.content.contains("\"leakSeen\":false")
            && parent.content.contains("\"leakRedacted\":true"),
        "the nested redaction pass also masks an extension tool's result: {}",
        parent.content
    );
    assert!(
        parent.content.contains("The user denied this action"),
        "the denied shell carries the real permission reason: {}",
        parent.content
    );
    assert!(
        parent.content.contains("echo nope"),
        "the denial names the command: {}",
        parent.content
    );
    assert!(
        asked
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
            .any(|action| action.contains("echo nope")),
        "the permission prompt was actually asked"
    );
}

// Verifies: gh #192 P2 row - a script cannot call hidden, model-only, inactive
// or disabled tools, or recurse into `codemode`; each refusal names the tool
// and the rule, and none of the forbidden tools runs. Discovery also hides
// them from `ALL_TOOLS`/`searchTools`/`describeTool`.
#[tokio::test]
async fn a_script_cannot_call_hidden_model_only_disabled_or_recursive_codemode_tools() {
    let fixture = Fixture::new("forbidden");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(fixture.handle.clone()));
    let gate_calls = Arc::new(AtomicUsize::new(0));
    registry.register(Arc::new(FakeExt {
        name: "gate-ext",
        specs: vec![
            spec("visible", "visible tool", ToolExposure::Direct, None, None),
            spec("quiet", "hidden tool", ToolExposure::Hidden, None, None),
            spec(
                "quiet-model",
                "model-only tool",
                ToolExposure::ModelOnly,
                None,
                None,
            ),
            spec(
                "inactive",
                "inactive tool",
                ToolExposure::Direct,
                None,
                None,
            ),
        ],
        calls: gate_calls.clone(),
    }));
    let dead_calls = Arc::new(AtomicUsize::new(0));
    registry.register(Arc::new(FakeExt {
        name: "dead-ext",
        specs: vec![spec(
            "dead-tool",
            "disabled tool",
            ToolExposure::Direct,
            None,
            None,
        )],
        calls: dead_calls.clone(),
    }));
    registry.set_enabled("dead-ext", false);
    registry.set_active_tools(&["codemode".to_string(), "visible".to_string()]);

    let script = r#"
const names = ["quiet", "quiet-model", "inactive", "dead-tool", "codemode"];
const settled = await Promise.allSettled(names.map(function (name) {
  return tools[name]({});
}));
const result = {};
for (let index = 0; index < names.length; index++) {
  const item = settled[index];
  result[names[index]] = item.status === "rejected" ? item.reason.message : ("RAN:" + item.value);
}
result.visible = await tools.visible({});
result.describeHidden = String(describeTool("quiet"));
result.describeModel = String(describeTool("quiet-model"));
result.describeInactive = String(describeTool("inactive"));
result.describeDisabled = String(describeTool("dead-tool"));
result.all = ALL_TOOLS.map(function (tool) { return tool.name; });
result.searched = searchTools("quiet").map(function (tool) { return tool.name; });
return JSON.stringify(result);
"#;
    let provider = provider_for(script);
    let mut prompt = AlwaysPrompt;
    let (sink, outcome) = run_turn(
        &fixture,
        registry,
        provider,
        "forbidden-session",
        &mut prompt,
    )
    .await;
    assert_eq!(outcome.status, TurnStatus::Ok, "{:?}", outcome.error);
    let (parent, _children, _results) = parent_and_children(&sink);
    assert_eq!(parent.status, ToolResultStatus::Ok, "{}", parent.content);
    for needle in [
        "`quiet` is not available to this caller",
        "`hidden` exposure",
        "`quiet-model` is not available to this caller",
        "`model-only` exposure",
        "`inactive` is not available to this caller",
        "`dead-tool` belongs to `dead-ext`, which is disabled",
        "recursive `codemode` calls are refused",
        "\"visible\":\"visible ran\"",
        "\"describeHidden\":\"undefined\"",
        "\"describeModel\":\"undefined\"",
        "\"describeInactive\":\"undefined\"",
        "\"describeDisabled\":\"undefined\"",
    ] {
        assert!(
            parent.content.contains(needle),
            "expected `{needle}` in script answer:\n{}",
            parent.content
        );
    }
    assert_eq!(
        gate_calls.load(Ordering::SeqCst),
        1,
        "only the active visible tool ran"
    );
    assert_eq!(
        dead_calls.load(Ordering::SeqCst),
        0,
        "the disabled extension's tool never ran"
    );
    assert!(
        !parent.content.contains("\"all\":[\"quiet\""),
        "hidden tools are not in ALL_TOOLS: {}",
        parent.content
    );
    assert!(
        parent.content.contains("\"searched\":[]"),
        "hidden tools are not searchable: {}",
        parent.content
    );
}

// Verifies: gh #192 P2 row - a tool's declared `structured_content` resolves
// to an object in the script, a tool's image result arrives as an image block,
// `image()` output lands in the additive `tool-result.images` field, and
// `describeTool`/`ALL_TOOLS`/`searchTools` cover extension and built-in tools.
#[tokio::test]
async fn a_tool_result_structured_content_and_image_reach_the_script() {
    let fixture = Fixture::new("structured-image");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(fixture.handle.clone()));
    registry.register(Arc::new(FakeExt {
        name: "demo-ext",
        specs: vec![
            spec(
                "report",
                "reports the answer",
                ToolExposure::Direct,
                Some(serde_json::json!({
                    "type": "object",
                    "properties": {"answer": {"type": "integer"}},
                    "required": ["answer"]
                })),
                Some(ToolNamespace {
                    name: "demo".to_string(),
                    description: "Demo tools.".to_string(),
                    instructions: Some("Call these in demos.".to_string()),
                }),
            ),
            spec(
                "photo",
                "returns a photo",
                ToolExposure::Direct,
                None,
                Some(ToolNamespace {
                    name: "demo".to_string(),
                    description: "Demo tools.".to_string(),
                    instructions: None,
                }),
            ),
        ],
        calls: Arc::new(AtomicUsize::new(0)),
    }));
    let script = r#"
const report = await tools.report({});
const photo = await tools.photo({});
image(photo);
const described = describeTool("report");
const readTool = describeTool("read");
return JSON.stringify({
  answer: report.answer,
  photoType: photo.type,
  photoMime: photo.mimeType,
  photoData: photo.data,
  described: described,
  searched: searchTools("report").map(function (tool) { return tool.name; }),
  allHasReport: ALL_TOOLS.some(function (tool) { return tool.name === "report"; }),
  allHasRead: ALL_TOOLS.some(function (tool) { return tool.name === "read"; }),
  readParams: readTool ? readTool.parameters.properties.path.type : null
});
"#;
    let provider = provider_for(script);
    let mut prompt = AlwaysPrompt;
    let (sink, outcome) = run_turn(
        &fixture,
        registry,
        provider,
        "structured-session",
        &mut prompt,
    )
    .await;
    assert_eq!(outcome.status, TurnStatus::Ok, "{:?}", outcome.error);
    let (parent, _children, _results) = parent_and_children(&sink);
    assert_eq!(parent.status, ToolResultStatus::Ok, "{}", parent.content);
    let png_base64 = lca_protocol::base64_encode(PNG);
    for needle in [
        "\"answer\":42",
        "\"photoType\":\"image\"",
        "\"photoMime\":\"image/png\"",
        &format!("\"photoData\":\"{png_base64}\""),
        "\"description\":\"reports the answer\"",
        "\"outputSchema\":{\"properties\":{\"answer\":{\"type\":\"integer\"}},\"required\":[\"answer\"],\"type\":\"object\"}",
        "\"namespace\":{\"name\":\"demo\",\"description\":\"Demo tools.\",\"instructions\":\"Call these in demos.\"}",
        "\"searched\":[\"report\"]",
        "\"allHasReport\":true",
        "\"allHasRead\":true",
        "\"readParams\":\"string\"",
    ] {
        assert!(
            parent.content.contains(needle),
            "expected `{needle}` in script answer:\n{}",
            parent.content
        );
    }
    assert_eq!(parent.images.len(), 1, "image() reaches tool-result.images");
    assert_eq!(parent.images[0].media_type, "image/png");
    assert_eq!(parent.images[0].bytes, PNG);

    let bad = call_script(
        &fixture.handle,
        "bad-image",
        "image('data:image/png;base64,aGVsbG8=');",
        None,
    );
    assert_eq!(bad.status, ToolResultStatus::Error, "{}", bad.content);
    assert!(
        bad.content.contains("PNG, JPEG, GIF, or WebP"),
        "invalid image bytes are refused by name: {}",
        bad.content
    );
}

// Verifies: gh #192 P2 row - store/load persists only on success, a later
// script reads the value, a failed script leaves prior state, session ids key
// separate stores, and the per-key 256 KiB / total 1 MiB quotas refuse by name.
#[test]
fn a_script_store_persists_only_on_success_and_respects_quotas() {
    let fixture = Fixture::new("store");
    let first = call_script(
        &fixture.handle,
        "store-first",
        "store('count', 1); store('nested', { ok: true }); return { count: load('count') };",
        Some("session-a"),
    );
    assert_eq!(first.status, ToolResultStatus::Ok, "{}", first.content);
    assert!(
        first.content.ends_with(r#"{"count":1}"#),
        "{}",
        first.content
    );

    let second = call_script(
        &fixture.handle,
        "store-second",
        "return { count: load('count'), nested: load('nested'), missing: load('none') };",
        Some("session-a"),
    );
    assert_eq!(second.status, ToolResultStatus::Ok, "{}", second.content);
    assert!(
        second
            .content
            .ends_with(r#"{"count":1,"nested":{"ok":true}}"#),
        "{}",
        second.content
    );

    let failed = call_script(
        &fixture.handle,
        "store-fail",
        "store('count', 99); store('extra', 'x'); throw new Error('boom');",
        Some("session-a"),
    );
    assert_eq!(failed.status, ToolResultStatus::Error, "{}", failed.content);
    assert!(failed.content.contains("Error: boom"), "{}", failed.content);

    let after_failure = call_script(
        &fixture.handle,
        "store-after-fail",
        "return { count: load('count'), extra: load('extra') };",
        Some("session-a"),
    );
    assert_eq!(
        after_failure.status,
        ToolResultStatus::Ok,
        "{}",
        after_failure.content
    );
    assert!(
        after_failure.content.ends_with(r#"{"count":1}"#),
        "a failed script leaves prior state: {}",
        after_failure.content
    );

    let other_session = call_script(
        &fixture.handle,
        "store-other-session",
        "return { count: load('count') };",
        Some("session-b"),
    );
    assert_eq!(
        other_session.status,
        ToolResultStatus::Ok,
        "{}",
        other_session.content
    );
    assert!(
        other_session.content.ends_with("{}"),
        "the store is session-keyed: {}",
        other_session.content
    );

    let quotas = call_script(
        &fixture.handle,
        "store-quotas",
        r#"
let keyError = "";
try { store("too-big", "x".repeat(262145)); } catch (error) { keyError = error.message; }
let totalError = "";
try {
  store("k1", "x".repeat(200000));
  store("k2", "x".repeat(200000));
  store("k3", "x".repeat(200000));
  store("k4", "x".repeat(200000));
  store("k5", "x".repeat(200000));
  store("k6", "x".repeat(200000));
} catch (error) { totalError = error.message; }
return JSON.stringify({ keyError: keyError, totalError: totalError });
"#,
        Some("session-quota"),
    );
    assert_eq!(quotas.status, ToolResultStatus::Ok, "{}", quotas.content);
    assert!(
        quotas.content.contains("too-big") && quotas.content.contains("262144"),
        "the per-key quota names the key and limit: {}",
        quotas.content
    );
    assert!(
        quotas.content.contains("k6")
            && quotas.content.contains("store is full")
            && quotas.content.contains("1048576"),
        "the total quota names the key and limit: {}",
        quotas.content
    );

    let deleted = call_script(
        &fixture.handle,
        "store-delete",
        "store('nested', undefined); return 'deleted';",
        Some("session-a"),
    );
    assert_eq!(deleted.status, ToolResultStatus::Ok, "{}", deleted.content);
    let after_delete = call_script(
        &fixture.handle,
        "store-after-delete",
        "return { nested: load('nested') };",
        Some("session-a"),
    );
    assert!(
        after_delete.content.ends_with("{}"),
        "a successful deletion commits: {}",
        after_delete.content
    );
}

// Verifies: gh #192 P2 row - the 65th nested call is refused by name with the
// 64-call cap, the bounded summary reports the calls, and the model-facing
// output budget still truncates head+tail with tools in play.
#[test]
fn the_nested_call_cap_and_output_budget_refuse_by_name() {
    let fixture = Fixture::new("caps");
    let cap = call_script(
        &fixture.handle,
        "nested-cap",
        &format!(
            r#"
const pending = [];
for (let index = 0; index < {}; index++) {{
  pending.push(tools.read({{ path: "missing-" + index }}));
}}
const settled = await Promise.allSettled(pending);
return settled[{}].reason.message;
"#,
            MAX_NESTED_CALLS + 1,
            MAX_NESTED_CALLS
        ),
        None,
    );
    assert_eq!(cap.status, ToolResultStatus::Ok, "{}", cap.content);
    assert!(
        cap.content.contains("nested call limit"),
        "the 65th nested call names the cap: {}",
        cap.content
    );
    assert!(
        cap.content.contains(&format!("at most {MAX_NESTED_CALLS}")),
        "the refusal names the 64-call limit: {}",
        cap.content
    );
    assert!(
        cap.content.contains("refused `read`"),
        "the refusal names the tool: {}",
        cap.content
    );
    assert!(
        cap.content.contains("<nested_calls>")
            && cap
                .content
                .contains(&format!("[{MAX_NESTED_CALLS}] read error")),
        "the bounded nested-call summary reports the calls: {}",
        cap.content
    );

    let budget = call_script(
        &fixture.handle,
        "output-budget",
        r#"// @options: {"max_output_tokens": 60}
try { await tools.read({ path: "missing" }); } catch (_) {}
text("START" + "x".repeat(200) + "END");
"#,
        None,
    );
    assert_eq!(budget.status, ToolResultStatus::Ok, "{}", budget.content);
    assert!(
        budget.content.contains("Warning: truncated output")
            && budget.content.contains("tokens truncated"),
        "the model budget truncates with a marker: {}",
        budget.content
    );
    assert!(
        budget.content.contains("START") && budget.content.contains("END"),
        "the budget keeps both ends: {}",
        budget.content
    );
    assert!(
        budget.content.contains("<nested_calls>"),
        "the nested summary survives inside the budget: {}",
        budget.content
    );
    assert!(
        budget.content.len() < 600,
        "the budget bounds the model-facing text: {} bytes",
        budget.content.len()
    );

    let failed_after_call = call_script(
        &fixture.handle,
        "failed-after-call",
        "text('partial'); try { await tools.read({ path: 'missing' }); } catch (_) {} throw new Error('stop');",
        None,
    );
    assert_eq!(
        failed_after_call.status,
        ToolResultStatus::Error,
        "{}",
        failed_after_call.content
    );
    assert!(
        failed_after_call
            .content
            .starts_with("Script failed\nWall time "),
        "{}",
        failed_after_call.content
    );
    assert!(
        failed_after_call.content.contains("partial")
            && failed_after_call.content.contains("<nested_calls>")
            && failed_after_call.content.contains("[1] read error")
            && failed_after_call.content.contains("Error: stop"),
        "a failed script keeps partial output and the nested-call summary: {}",
        failed_after_call.content
    );
    assert!(
        fixture.handle.is_enabled(),
        "script errors and caps never unload js-host"
    );
}
