//! Gh #149 item 6 (ADR-0054): **a nested call keeps its link across the ABI.**
//!
//! A nested call's id is `<parent>/<n>`, and before this change the parent existed
//! only as that prefix - a guest that needed it had to split a string it was handed
//! as an opaque identifier. The `tool-call` record carries `parent:
//! option<string>` now, the host fills it from `ToolCall.parent_call_id`, and this
//! row proves it reaches the guest through **both** result crossings, because they
//! are two separate constructions in two generated copies of the same record.
//!
//! The probe is the conformance fixture's `parent` mode, which echoes what it
//! received. A missing field would compile (it is an `option`), cross as absent, and
//! leave a guest splitting ids again - which is why the row asks the guest rather
//! than reading the host's code.
//!
//! Verifies: gh #149 acceptance 2 (missing parent), FR-EXT-1.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::ToolCall;

fn fixture() -> &'static [u8] {
    include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm")
}

fn catalog_manifest() -> &'static str {
    include_str!("../../../extensions/conformance/extension.toml")
}

fn single_tool_manifest() -> &'static str {
    "name = \"conformance\"\nversion = \"0.2.0\"\nabi = \"0.7\"\nworlds = [\"tool\"]\ndescription = \"single-tool crossing\"\n"
}

struct AllowPrompt;

impl PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-149-parent-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(AllowPrompt)),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        project: root.join("workspace"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    })
}

fn load(tag: &str, manifest: &'static str) -> Arc<lca_ext_host::WasmExtension> {
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env(tag),
    );
    Arc::new(host.load(fixture(), manifest).expect("load conformance"))
}

/// What the guest reports it was handed as `parent`.
fn seen_parent(
    handle: &Arc<lca_ext_host::WasmExtension>,
    parent: Option<&str>,
) -> lca_protocol::ToolResult {
    let call = ToolCall {
        call_id: match parent {
            Some(parent) => format!("{parent}/1"),
            None => "call-1".to_string(),
        },
        name: "conformance".to_string(),
        arguments: r#"{"mode":"parent"}"#.to_string(),
        parent_call_id: parent.map(str::to_string),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime
        .block_on(handle.execute_tool(&call))
        .expect("crosses")
}

// Verifies: gh #149 item 6 - the **catalog** crossing hands a nested call its parent,
// and a top-level call is handed nothing (the two facts are different, which is why
// the field is an option and not an empty string).
#[test]
fn the_catalog_crossing_hands_a_nested_call_its_parent() {
    let handle = load("catalog-parent", catalog_manifest());
    let nested = seen_parent(&handle, Some("parent-call"));
    assert_eq!(nested.content, "parent=parent-call", "{nested:?}");
    let top_level = seen_parent(&handle, None);
    assert_eq!(top_level.content, "parent=none", "{top_level:?}");
}

// Verifies: gh #149 item 6 - the **single-tool** crossing does the same. It builds
// its own `tool-call` from its own generated type, so one of the two going stale is a
// hole the other's row cannot see.
#[test]
fn the_single_tool_crossing_hands_a_nested_call_its_parent() {
    let handle = load("single-parent", single_tool_manifest());
    let nested = seen_parent(&handle, Some("call-7"));
    assert_eq!(nested.content, "parent=call-7", "{nested:?}");
    let top_level = seen_parent(&handle, None);
    assert_eq!(top_level.content, "parent=none", "{top_level:?}");
}
