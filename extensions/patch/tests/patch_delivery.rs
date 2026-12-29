//! gh #223: the `patch` extension in both delivery modes.
//!
//! The schema parity row compares the native handle's `tool_specs()` with
//! the committed component's `get-schema` output for exact equality (the
//! one-schema-built-once rule, docs/extension-authoring.md). The delivery
//! rows load the committed `extensions/patch/fixtures/component.wasm` and
//! prove the WASM guest does Add/Update/Delete through the host `fs`
//! capability, and that an ungranted `fs` scope refuses the call before
//! anything is written.
//!
//! Verifies: gh #223 acceptance criteria 1-4, docs/extension-authoring.md's
//! single-schema parity rule.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResultStatus};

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

/// The manifest with its `[capabilities.fs]` table removed: the tool world
/// still links (the host serves fs in the denied state) and every call is a
/// recorded `not-granted` refusal.
fn manifest_without_fs() -> String {
    let mut out = String::new();
    for line in MANIFEST.lines() {
        if line.trim_start().starts_with("[capabilities.fs]") {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

struct Sandbox {
    root: std::path::PathBuf,
    roots: ScopeRoots,
    store: Arc<Mutex<GrantStore>>,
}

fn sandbox(tag: &str) -> Sandbox {
    let root = lca_testkit::scratch_path(&format!("lca-patch-223-{tag}"));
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
    Sandbox { root, roots, store }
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
            "patch",
            patch::manifest_grants(),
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
        fuel_per_call: 25_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

fn call(arguments: &str) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: "patch".to_string(),
        arguments: arguments.to_string(),
        parent_call_id: None,
    }
}

const ENVELOPE: &str = concat!(
    "*** Begin Patch\n",
    "*** Add File: added.txt\n",
    "+hello from patch\n",
    "*** Update File: keep.txt\n",
    "@@\n",
    " alpha\n",
    "-beta\n",
    "+BETA\n",
    "*** Delete File: old.txt\n",
    "*** End Patch"
);

// Verifies: gh #223 - the native handle's spec and the committed WASM
// component's `get-schema` output are exactly equal: one schema built once
// and shared by both delivery modes.
#[test]
fn the_patch_tool_schema_is_the_same_in_both_delivery_modes() {
    let sb = sandbox("schema");
    let native = patch::Patch::new(sb.cap());
    let native_spec = native
        .tool_specs()
        .expect("the native handle answers")
        .into_iter()
        .next()
        .expect("one tool");

    let mut host = ExtHost::new(limits(), sb.env());
    let wasm = host.load(COMPONENT, MANIFEST).expect("the component loads");
    let wasm_spec = wasm.tool_specs().expect("the component answers").remove(0);

    assert_eq!(
        native_spec, wasm_spec,
        "the native spec and the WASM get-schema export must be identical"
    );
}

// Verifies: gh #223 - the native handle runs the same envelope on disk
// through the shared schema and `capabilities.fs`, so the native twin is
// not schema-only.
#[test]
fn the_native_patch_handle_applies_an_envelope_on_disk() {
    let sb = sandbox("native-apply");
    std::fs::write(sb.root.join("workspace/keep.txt"), "alpha\nbeta\n").unwrap();
    std::fs::write(sb.root.join("workspace/old.txt"), "bye\n").unwrap();

    let native = patch::Patch::new(sb.cap());
    let arguments = serde_json::json!({ "patch_text": ENVELOPE }).to_string();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let result = runtime
        .block_on(native.execute_tool(&call(&arguments)))
        .expect("the native handle answers");

    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(result.content, "A added.txt\nM keep.txt\nD old.txt");
    assert_eq!(
        std::fs::read_to_string(sb.root.join("workspace/added.txt")).unwrap(),
        "hello from patch\n"
    );
    assert_eq!(
        std::fs::read_to_string(sb.root.join("workspace/keep.txt")).unwrap(),
        "alpha\nBETA\n"
    );
    assert!(!sb.root.join("workspace/old.txt").exists());
}

// Verifies: gh #223 acceptance criteria 1, 3 and 4 - the WASM guest reads,
// updates, adds, and deletes workspace files through the host `fs`
// capability and returns the A/M/D summary.
#[test]
fn the_wasm_patch_guest_applies_an_envelope_through_capabilities_fs() {
    let sb = sandbox("wasm-apply");
    std::fs::write(sb.root.join("workspace/keep.txt"), "alpha\nbeta\n").unwrap();
    std::fs::write(sb.root.join("workspace/old.txt"), "bye\n").unwrap();

    let mut host = ExtHost::new(limits(), sb.env());
    let handle = host.load(COMPONENT, MANIFEST).expect("the component loads");
    let arguments = serde_json::json!({ "patch_text": ENVELOPE }).to_string();

    let result = handle
        .execute(&call(&arguments))
        .expect("the guest answers");

    assert_eq!(result.status, ToolResultStatus::Ok, "{}", result.content);
    assert_eq!(
        result.content, "A added.txt\nM keep.txt\nD old.txt",
        "the summary names every operation"
    );
    assert_eq!(
        std::fs::read_to_string(sb.root.join("workspace/added.txt")).unwrap(),
        "hello from patch\n"
    );
    assert_eq!(
        std::fs::read_to_string(sb.root.join("workspace/keep.txt")).unwrap(),
        "alpha\nBETA\n"
    );
    assert!(
        !sb.root.join("workspace/old.txt").exists(),
        "the file was deleted"
    );
}

// Verifies: gh #223 acceptance criterion 3 (the error path) and the
// capability boundary - with no `fs` grant the guest's first read is a
// recorded `not-granted`, every file stays untouched, and nothing is
// written or deleted.
#[test]
fn an_ungranted_fs_scope_refuses_the_wasm_patch_call_without_writing() {
    let sb = sandbox("wasm-denied");
    std::fs::write(sb.root.join("workspace/keep.txt"), "alpha\nbeta\n").unwrap();
    std::fs::write(sb.root.join("workspace/old.txt"), "bye\n").unwrap();

    let mut host = ExtHost::new(limits(), sb.env());
    let handle = host
        .load(COMPONENT, &manifest_without_fs())
        .expect("the component links with fs denied");

    let arguments = serde_json::json!({ "patch_text": ENVELOPE }).to_string();
    let result = handle
        .execute(&call(&arguments))
        .expect("the guest answers");

    assert_eq!(result.status, ToolResultStatus::Error, "{}", result.content);
    assert!(
        result.content.contains("not granted"),
        "the refusal names the missing grant: {}",
        result.content
    );
    assert!(
        result.content.contains("fs"),
        "and names the capability: {}",
        result.content
    );
    assert!(handle.denial_count() > 0, "the host recorded the denial");
    assert!(!sb.root.join("workspace/added.txt").exists());
    assert_eq!(
        std::fs::read_to_string(sb.root.join("workspace/keep.txt")).unwrap(),
        "alpha\nbeta\n"
    );
    assert!(sb.root.join("workspace/old.txt").exists());
}
