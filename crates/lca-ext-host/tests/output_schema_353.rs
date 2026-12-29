//! Gh #353 (ADR-0053): a tool's structured result is validated against its
//! **declared** output schema, at both ABI crossings, and a disagreement is
//! refused at the boundary naming the failing path.
//!
//! Both crossings run the committed conformance component, because the crossing
//! is what is under test rather than the fixture:
//!
//! * the **catalog** world's `run-tool` (`execute_catalog_work`) when the
//!   manifest declares `tool-catalog` - which the shipped manifest does, so this
//!   is the path every `conformance` call takes by default;
//! * the **single-tool** world's `run` (`execute_work`) when the same component
//!   is loaded under a manifest that declares only `tool`. That is the cheapest
//!   honest way to exercise the second crossing: same bytes, same guest, one
//!   world declaration different.
//!
//! Verifies: gh #353 acceptance 1 and 2, FR-EXT-1.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResult, ToolResultStatus};

fn fixture() -> &'static [u8] {
    include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm")
}

/// The shipped manifest, which declares `tool-catalog` (the catalog crossing).
fn manifest() -> &'static str {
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
    let root = lca_testkit::scratch_path(&format!("lca-353-{tag}"));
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

/// Load the fixture under one manifest and hand back its handle.
fn load(tag: &str, manifest: &'static str) -> Arc<lca_ext_host::WasmExtension> {
    let mut host = ExtHost::new(limits(), env(tag));
    Arc::new(host.load(fixture(), manifest).expect("load conformance"))
}

/// One call through the handle, after asking for the specs the way the
/// registry does - which is also what populates the host's declaration table.
fn call(handle: &Arc<lca_ext_host::WasmExtension>, name: &str, mode: &str) -> ToolResult {
    handle.tool_specs().expect("the specs are readable");
    let call = ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: format!(r#"{{"mode":"{mode}"}}"#),
        parent_call_id: None,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime
        .block_on(handle.execute_tool(&call))
        .expect("the call crosses")
}

const STRUCTURED: &str = lca_protocol::ToolSpec::STRUCTURED_CONTENT_KEY;

// Verifies: gh #353 row 1 (catalog crossing) - a conforming payload passes and
// keeps its structured data, so validation is a gate rather than a rewrite.
#[test]
fn a_conforming_payload_crosses_the_catalog_run_untouched() {
    let handle = load("catalog-ok", manifest());
    let result = call(&handle, "conformance", "structured-ok");
    assert_eq!(result.status, ToolResultStatus::Ok, "{result:?}");
    assert_eq!(result.content, "conformance structured ok");
    let payload = result
        .extras
        .get(STRUCTURED)
        .expect("the structured payload survives");
    assert!(payload.contains("\"answer\":42"), "{payload}");
}

// Verifies: gh #353 row 2 (catalog crossing) - a violating payload is **refused
// as an error**, and the copy names the failing path and both sides of the
// disagreement. Asserted on the path, not on "refused": a refusal that cannot say
// where it failed is the defect this change exists to remove.
#[test]
fn a_violating_payload_is_refused_at_the_catalog_run_naming_the_path() {
    let handle = load("catalog-bad", manifest());
    let result = call(&handle, "conformance", "structured-bad");
    assert_eq!(result.status, ToolResultStatus::Error, "{result:?}");
    assert!(
        result
            .content
            .contains("tool `conformance` returned a structured result"),
        "the copy names the tool and the fact: {}",
        result.content
    );
    assert!(
        result
            .content
            .contains("at $.answer: expected integer, found string"),
        "and the failing path with both sides: {}",
        result.content
    );
    assert!(
        result.content.contains("docs/extension-authoring.md"),
        "and what to do next: {}",
        result.content
    );
    // Refused, not degraded: the invalid payload does not ride along.
    assert!(
        !result.extras.contains_key(STRUCTURED),
        "the structured payload is dropped with the refusal: {:?}",
        result.extras
    );
}

// Verifies: gh #353 row 1 (single-tool crossing) and row 2 there too - the same
// guest under a `worlds = ["tool"]` manifest takes `execute_work`, and both
// answers are the same ones the catalog crossing gave.
#[test]
fn the_single_tool_crossing_validates_the_same_two_payloads() {
    let handle = load("single", single_tool_manifest());
    let ok = call(&handle, "conformance", "structured-ok");
    assert_eq!(ok.status, ToolResultStatus::Ok, "{ok:?}");
    assert!(ok.extras.contains_key(STRUCTURED));

    let bad = call(&handle, "conformance", "structured-bad");
    assert_eq!(bad.status, ToolResultStatus::Error, "{bad:?}");
    assert!(
        bad.content
            .contains("at $.answer: expected integer, found string"),
        "{}",
        bad.content
    );
}

// Verifies: gh #353 row 3 - a tool that declares **no** output schema is
// untouched, payload and all. This is the unchanged-behaviour half: the catalog's
// `conformance-code` has no declaration, so its violating payload crosses
// verbatim.
#[test]
fn a_schema_less_tool_keeps_its_structured_payload_unchecked() {
    let handle = load("codeless", manifest());
    let result = call(&handle, "conformance-code", "structured-bad");
    assert_eq!(result.status, ToolResultStatus::Ok, "{result:?}");
    let payload = result
        .extras
        .get(STRUCTURED)
        .expect("an undeclared payload still travels");
    assert!(payload.contains("not a number"), "{payload}");
}

// Verifies: gh #353 row 3's other half - the model-visible `content` path is
// unchanged. A tool with no structured payload at all answers exactly as before
// (this is the `ok` mode the probe pins).
#[test]
fn a_call_with_no_structured_payload_is_untouched() {
    let handle = load("plain", manifest());
    let result = call(&handle, "conformance", "ok");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert_eq!(result.content, "conformance ok");
    assert!(!result.extras.contains_key(STRUCTURED));
}
