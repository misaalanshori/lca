//! gh #54: the `batch` extension in both delivery modes over `capabilities.tools`.
//!
//! Rows: the shared schema parity between the native handle and the committed
//! WASM component, the guest's real nested calls through the host's `tools`
//! import (call ids `<parent>/<n>`, arguments normalized), the native twin
//! answering identically, and the ungranted refusal (recorded, with the
//! underlying tool never invoked).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_abi::{NestedCall, ToolsRegistryView};
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResult, ToolResultStatus};

const MANIFEST: &str = include_str!("../extension.toml");
const COMPONENT: &[u8] = include_bytes!("../fixtures/component.wasm");

struct Always;
impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

struct Sandbox {
    roots: ScopeRoots,
    store: Arc<Mutex<GrantStore>>,
}

fn sandbox(tag: &str) -> Sandbox {
    let root = lca_testkit::scratch_path(&format!("lca-batch-54-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let roots = ScopeRoots {
        workspace: root.join("workspace"),
        private: root.join("private"),
        home_config: root.join("config"),
        temp: root.join("tmp"),
        state_dir: root.join("data"),
    };
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).expect("grant store"),
    ));
    let _ = root;
    Sandbox { roots, store }
}

impl Sandbox {
    fn env(&self) -> Arc<HostEnvironment> {
        Arc::new(HostEnvironment {
            roots: self.roots.clone(),
            prompt: Arc::new(Mutex::new(Always)),
            grant_store: self.store.clone(),
            project: self.roots.workspace.clone(),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        })
    }

    fn cap(&self) -> Arc<lca_tools::Capabilities> {
        Arc::new(lca_tools::Capabilities::new(
            "batch",
            batch::manifest_grants(),
            self.roots.clone(),
            Arc::new(Mutex::new(Always)),
            self.store.clone(),
            self.roots.workspace.clone(),
            None,
        ))
    }

    fn cap_without_tools(&self) -> Arc<lca_tools::Capabilities> {
        Arc::new(lca_tools::Capabilities::new(
            "batch",
            lca_tools::CapabilityGrants::default(),
            self.roots.clone(),
            Arc::new(Mutex::new(Always)),
            self.store.clone(),
            self.roots.workspace.clone(),
            None,
        ))
    }
}

fn limits() -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 100_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn call(call_id: &str, arguments: &str) -> ToolCall {
    ToolCall {
        call_id: call_id.to_string(),
        name: "batch".to_string(),
        arguments: arguments.to_string(),
        parent_call_id: None,
    }
}

fn manifest_without_tools() -> String {
    let mut out = String::new();
    for line in MANIFEST.lines() {
        if line.trim_start().starts_with("[capabilities.tools]") {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// One scripted nested reply.
#[derive(Clone)]
struct Reply {
    is_error: bool,
    content: String,
}

fn ok_reply(content: &str) -> Reply {
    Reply {
        is_error: false,
        content: content.to_string(),
    }
}

/// A `ToolsRegistryView` whose nested endpoint is served by a background thread
/// that stamps `<parent>/<n>` ids and answers each tool from a scripted table.
struct ScriptedView {
    sender: tokio::sync::mpsc::UnboundedSender<NestedCall>,
}

type Seen = Arc<Mutex<Vec<(String, String, String)>>>;

fn scripted_view(replies: Vec<(&str, Reply)>) -> (Arc<ScriptedView>, Seen) {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<NestedCall>();
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let seen_worker = seen.clone();
    let replies: std::collections::HashMap<String, Reply> = replies
        .into_iter()
        .map(|(name, reply)| (name.to_string(), reply))
        .collect();
    std::thread::spawn(move || {
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        while let Some(call) = receiver.blocking_recv() {
            let nth = counts.entry(call.parent_call_id.clone()).or_insert(0);
            *nth += 1;
            let call_id = format!("{}/{}", call.parent_call_id, nth);
            seen_worker.lock().unwrap().push((
                call.parent_call_id.clone(),
                call.name.clone(),
                call.arguments.clone(),
            ));
            let reply = replies
                .get(&call.name)
                .cloned()
                .unwrap_or_else(|| ok_reply(""));
            let status = if reply.is_error {
                ToolResultStatus::Error
            } else {
                ToolResultStatus::Ok
            };
            let _ = call.reply.send(ToolResult {
                call_id,
                status,
                content: reply.content,
                truncated: false,
                exit_code: None,
                full_output_path: None,
                nested: Vec::new(),
                duration_ms: None,
                images: Vec::new(),
                extras: Default::default(),
            });
        }
    });
    (Arc::new(ScriptedView { sender }), seen)
}

impl ToolsRegistryView for ScriptedView {
    fn callable_names(&self) -> Vec<(String, String)> {
        vec![
            ("read".to_string(), "reads a file".to_string()),
            ("list".to_string(), "lists a directory".to_string()),
        ]
    }

    fn is_callable(&self, name: &str) -> bool {
        matches!(name, "read" | "list")
    }

    fn active_tools(&self) -> Vec<String> {
        vec!["read".to_string(), "list".to_string()]
    }

    fn set_active_tools(&self, names: &[String]) -> (Vec<String>, Vec<String>) {
        (names.to_vec(), Vec::new())
    }

    fn nested_slot(&self) -> Option<tokio::sync::mpsc::UnboundedSender<NestedCall>> {
        Some(self.sender.clone())
    }
}

const TWO_CALLS: &str = concat!(
    r#"{"calls":["#,
    r#"{"tool":"read","arguments":{"path":"one.txt"},"lines_containing":"KEEP"},"#,
    r#"{"tool":"list","arguments":"{ \"path\": \".\" }","max_chars":7}"#,
    r#"]}"#
);

const TWO_CALLS_OUTPUT: &str = "[1] read ok (c1/1)\n\
alpha KEEP\n\
KEEP gamma\n\
[lines_containing: omitted 1 of 3 lines]\n\
[2] list ok (c1/2)\n\
one.txt\n\
[max_chars: truncated 8 chars]";

// Verifies: gh #54 row - the native handle's spec and the committed WASM
// component's `get-schema` output are exactly equal: one schema shared by both
// delivery modes.
#[test]
fn the_batch_tool_schema_is_the_same_in_both_delivery_modes() {
    let sb = sandbox("schema");
    let native = batch::Batch::new(sb.cap());
    let native_spec = native
        .tool_specs()
        .expect("the native handle answers")
        .remove(0);

    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("the component loads");
    let wasm_spec = wasm.tool_specs().expect("the component answers").remove(0);

    assert_eq!(
        native_spec, wasm_spec,
        "the native spec and the WASM get-schema export must be identical"
    );
}

// Verifies: gh #54 row - the committed WASM guest issues nested calls through
// the host's `tools` capability: the host stamps `<parent>/<n>` ids, the
// arguments object/string are normalized to compact JSON object text, and the
// batch returns the filtered, budgeted summary.
#[test]
fn the_wasm_batch_guest_executes_nested_calls_through_the_tools_capability() {
    let sb = sandbox("wasm-tools");
    let (view, seen) = scripted_view(vec![
        ("read", ok_reply("alpha KEEP\nbeta drop\nKEEP gamma")),
        ("list", ok_reply("one.txt\ntwo.txt")),
    ]);
    let mut host = ExtHost::new(limits(), sb.env());
    let handle = host.load(COMPONENT, MANIFEST).expect("the component loads");
    handle.set_tools_view(view);

    let result = runtime()
        .block_on(handle.execute_tool(&call("c1", TWO_CALLS)))
        .expect("the guest answers");

    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(result.content, TWO_CALLS_OUTPUT);
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            (
                "c1".to_string(),
                "read".to_string(),
                r#"{"path":"one.txt"}"#.to_string()
            ),
            (
                "c1".to_string(),
                "list".to_string(),
                r#"{"path":"."}"#.to_string()
            ),
        ],
        "the guest ran both calls in order through the host's nested endpoint"
    );
    assert_eq!(
        handle.denial_count(),
        0,
        "the granted tools capability recorded no denial"
    );
}

// Verifies: gh #54 row - the native handle drives the exact same core and
// nested-call wiring through `ToolsRegistryView` and answers identically to the
// WASM guest.
#[test]
fn the_native_batch_handle_answers_like_the_wasm_guest() {
    let sb = sandbox("native-tools");
    let (view, seen) = scripted_view(vec![
        ("read", ok_reply("alpha KEEP\nbeta drop\nKEEP gamma")),
        ("list", ok_reply("one.txt\ntwo.txt")),
    ]);
    let native = batch::Batch::new(sb.cap());
    native.set_tools_view(view);
    let result = runtime()
        .block_on(native.execute_tool(&call("c1", TWO_CALLS)))
        .expect("the native handle answers");

    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(result.content, TWO_CALLS_OUTPUT);
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            (
                "c1".to_string(),
                "read".to_string(),
                r#"{"path":"one.txt"}"#.to_string()
            ),
            (
                "c1".to_string(),
                "list".to_string(),
                r#"{"path":"."}"#.to_string()
            ),
        ]
    );
}

// Verifies: gh #54 row - without `[capabilities.tools]` the guest's nested call
// answers `not granted` and the refusal is recorded (FR-PERM-3/FR-EXT-9); the
// underlying tool is never invoked, in either delivery mode.
#[test]
fn an_ungranted_batch_extension_cannot_call_other_tools() {
    let sb = sandbox("ungranted");
    let arguments = r#"{"calls":[{"tool":"read","arguments":{"path":"one.txt"}}]}"#;

    let (view, seen) = scripted_view(vec![("read", ok_reply("SHOULD-NOT-RUN"))]);
    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host
        .load(COMPONENT, &manifest_without_tools())
        .expect("the component links with tools denied");
    wasm.set_tools_view(view);
    let result = runtime()
        .block_on(wasm.execute_tool(&call("c1", arguments)))
        .expect("the guest answers");
    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert!(
        result.content.contains("not granted") && result.content.contains("tools"),
        "the refusal names the missing grant: {}",
        result.content
    );
    assert!(
        result
            .content
            .contains("does not declare the tools capability"),
        "the host's exact refusal crosses: {}",
        result.content
    );
    assert!(
        seen.lock().unwrap().is_empty(),
        "no nested call reached the registry"
    );
    assert!(wasm.denial_count() > 0, "the host recorded the denial");
    assert!(
        wasm.denials()
            .iter()
            .any(|denial| denial.capability == "tools"),
        "the recorded denial names the tools capability"
    );

    let (native_view, native_seen) = scripted_view(vec![("read", ok_reply("SHOULD-NOT-RUN"))]);
    let native = batch::Batch::new(sb.cap_without_tools());
    native.set_tools_view(native_view);
    let native_result = runtime()
        .block_on(native.execute_tool(&call("c1", arguments)))
        .expect("the native handle answers");
    assert!(
        native_result.content.contains("not granted") && native_result.content.contains("tools"),
        "the native twin refuses the same way: {}",
        native_result.content
    );
    assert!(
        native_seen.lock().unwrap().is_empty(),
        "the native twin sent no nested call either"
    );
}
