//! Gh #149 (ADR-0054): the tool-result status is a closed vocabulary on the
//! wire, and **every case of it maps to the right protocol variant** at both
//! crossings.
//!
//! The conformance fixture gained a `status` mode precisely for this: before it,
//! no probe could produce `denied` or `timeout`, so a mapping arm that sent
//! `denied` to `error` was invisible to every row in the tree - the defect shape
//! this change is about (`_ => ToolResultStatus::Error` did exactly that, for
//! every unknown spelling).
//!
//! Two handles, same bytes, one world declaration different:
//!
//! * the shipped manifest declares `tool-catalog`, so a call takes
//!   `execute_catalog_work` and `from_catalog_status`;
//! * a manifest declaring only `tool` sends the same call through
//!   `execute_work` and `to_result_status`.
//!
//! Both are asserted per case, because "the two crossings agree" is satisfied by
//! two identical mistakes - the cross-mode row already proves agreement.
//!
//! Verifies: gh #149 acceptance 2, FR-EXT-1.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResultStatus};

fn fixture() -> &'static [u8] {
    include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm")
}

fn catalog_manifest() -> &'static str {
    include_str!("../../../extensions/conformance/extension.toml")
}

/// The same component under a manifest that declares **only** the single-tool
/// world, so `execute_tool` takes `execute_work` instead of the catalog branch.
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
    let root = lca_testkit::scratch_path(&format!("lca-149-{tag}"));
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

fn load(tag: &str, manifest: &'static str) -> Arc<lca_ext_host::WasmExtension> {
    let mut host = ExtHost::new(limits(), env(tag));
    Arc::new(host.load(fixture(), manifest).expect("load conformance"))
}

/// One `status` mode call: the fixture reports the status in its extras, and
/// both worlds turn that into the WIT enum.
fn reported(handle: &Arc<lca_ext_host::WasmExtension>, value: &str) -> ToolResultStatus {
    let call = ToolCall {
        call_id: "c-status".to_string(),
        name: "conformance".to_string(),
        arguments: format!(r#"{{"mode":"status","value":"{value}"}}"#),
        parent_call_id: None,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let result = runtime
        .block_on(handle.execute_tool(&call))
        .expect("the call crosses");
    assert_eq!(
        result.content,
        format!("conformance status {value}"),
        "the probe ran as asked"
    );
    result.status
}

/// Verifies: gh #149 item 1 - **each of the four cases survives the catalog
/// crossing as itself.** `ok` is the case the old code got right by accident;
/// `denied` and `timeout` are the two the `_ => Error` arm swallowed.
#[test]
fn the_catalog_crossing_reports_every_status_case_as_itself() {
    let handle = load("catalog-status", catalog_manifest());
    for (value, expected) in [
        ("ok", ToolResultStatus::Ok),
        ("error", ToolResultStatus::Error),
        ("denied", ToolResultStatus::Denied),
        ("timeout", ToolResultStatus::Timeout),
    ] {
        assert_eq!(
            reported(&handle, value),
            expected,
            "the catalog crossing reported {value}"
        );
    }
}

/// Verifies: gh #149 item 1 - the **single-tool** crossing maps the same four
/// cases, and it is a separate mapping in separate generated types, so the row is
/// separate too: one of the two going stale is a hole no single row notices.
#[test]
fn the_single_tool_crossing_reports_every_status_case_as_itself() {
    let handle = load("single-status", single_tool_manifest());
    for (value, expected) in [
        ("ok", ToolResultStatus::Ok),
        ("error", ToolResultStatus::Error),
        ("denied", ToolResultStatus::Denied),
        ("timeout", ToolResultStatus::Timeout),
    ] {
        assert_eq!(
            reported(&handle, value),
            expected,
            "the single-tool crossing reported {value}"
        );
    }
}

/// Verifies: gh #149 - the four cases are **distinct**, so no two of them can be
/// collapsed by a mapping that is wrong in the same way in both directions. A
/// row per case above already says this; this one says it in the form a reader
/// reads first: the vocabulary is a four-value type, not four spellings of a
/// boolean.
#[test]
fn the_four_cases_are_four_different_answers_through_one_handle() {
    let handle = load("distinct-status", catalog_manifest());
    let seen = [
        reported(&handle, "ok"),
        reported(&handle, "error"),
        reported(&handle, "denied"),
        reported(&handle, "timeout"),
    ];
    for (index, left) in seen.iter().enumerate() {
        for right in &seen[index + 1..] {
            assert_ne!(left, right, "two cases collapsed into one variant");
        }
    }
}
