//! GitHub #662: `/persona` tool loadouts must use the same ActiveSet gate as
//! `--tools` (built-ins and extension tools), never extension-level enablement.
//!
//! Verifies: gh #662.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::Arc;

use lca_core::ExtensionRegistry;
use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_protocol::{CommandEffect, CommandSpec, DispatchError, ToolCall, ToolResult, ToolSpec};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

// Verifies: gh #662 - the persona loadout path uses the shared ActiveSet
// selection helper (no per-extension enablement toggles) and refreshes the
// live system prompt so the next turn's declaration and prompt agree.
#[test]
fn a_persona_tool_loadout_gates_builtin_tools_and_extension_tools_without_disabling_extensions() {
    let persona = read("crates/lca-cli/src/tui/persona.rs");
    assert!(
        !persona.contains("set_enabled("),
        "a tool loadout must not disable whole extensions"
    );
    assert!(
        persona.contains("apply_tool_loadout") && persona.contains("refresh_live_agent_config"),
        "the loadout applies through the shared selection and refreshes the live agent config"
    );
    let invoke = read("crates/lca-cli/src/invoke.rs");
    assert!(
        invoke.contains("fn select_tool_allowlist(")
            && invoke.contains("fn apply_tool_selection_to_registry("),
        "startup flags and persona share one selection/application helper"
    );
    assert!(
        invoke.contains("set_builtin_active(") && invoke.contains("set_active_tools("),
        "the shared helper writes both the built-in and extension active sets"
    );
}

/// A fake extension exposing two tools and one command, so the row can prove
/// a tool loadout filters per tool without disabling the extension's worlds.
struct TwoToolExt;

impl ExtensionDispatch for TwoToolExt {
    fn name(&self) -> &str {
        "multi"
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::Tool, World::Command]
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Ok(vec!["a", "b"]
            .into_iter()
            .map(|name| ToolSpec {
                name: name.to_string(),
                description: format!("tool {name}"),
                parameters: serde_json::json!({"type": "object"}),
                output_schema: None,
                exposure: lca_protocol::ToolExposure::Direct,
                namespace: None,
                annotations: None,
                extras: Default::default(),
            })
            .collect())
    }
    fn execute_tool<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Ok(ToolResult::ok(
            call.call_id.clone(),
            "ok",
        ))))
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Ok(vec![CommandSpec {
            name: "probe".to_string(),
            hint: String::new(),
            completion: lca_protocol::Completion::None,
            extras: Default::default(),
        }])
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Ok(Vec::new())
    }
}

fn loadout(registry: &ExtensionRegistry, tools: &[&str]) -> Vec<String> {
    let tools: Vec<String> = tools.iter().map(|tool| (*tool).to_string()).collect();
    lca_cli::tui::apply_tool_loadout_for_tests(registry, &tools)
}

// Verifies: gh #662 - a read-only persona loadout gates built-ins and extension
// tools through ActiveSet, leaves the extension enabled with its command intact,
// resolves aliases, and `[]` leaves nothing callable.
#[test]
fn a_persona_tool_loadout_applies_the_active_set_without_disabling_extensions() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(TwoToolExt));

    loadout(&registry, &["read", "grep", "glob"]);
    for active in ["read", "grep", "glob"] {
        assert!(registry.is_builtin_active(active), "{active} active");
    }
    for withheld in ["write", "edit", "shell", "delegate"] {
        assert!(
            !registry.is_builtin_active(withheld) && !registry.is_callable(withheld),
            "{withheld} is refused by the built-in gate"
        );
    }
    assert!(!registry.is_callable("a") && !registry.is_callable("b"));
    assert!(
        registry.is_enabled("multi"),
        "the extension stays enabled; only its tools are filtered"
    );
    assert!(
        registry
            .command_names()
            .iter()
            .any(|name| name == "multi.probe"),
        "the extension's command world is untouched"
    );
    assert_eq!(
        registry.tool_specs().len(),
        2,
        "the extension still registers both tools"
    );

    // One extension tool selected: a runs, b is withheld, still enabled.
    loadout(&registry, &["a"]);
    assert!(registry.is_callable("a"));
    assert!(!registry.is_callable("b"));
    assert!(registry.is_enabled("multi"));
    assert!(!registry.is_builtin_active("read"));
    assert!(
        registry
            .declared_tool_specs()
            .iter()
            .all(|spec| spec.name == "a")
    );

    // Aliases resolve to the canonical built-in names.
    loadout(&registry, &["ls", "bash"]);
    assert!(registry.is_builtin_active("list"));
    assert!(registry.is_builtin_active("shell"));
    assert!(!registry.is_builtin_active("read"));

    // [] leaves no tool declared or callable.
    loadout(&registry, &[]);
    for builtin in lca_core::BUILTIN_TOOLS {
        assert!(
            !registry.is_builtin_active(builtin) && !registry.is_callable(builtin),
            "{builtin} is off under tools = []"
        );
    }
    assert!(!registry.is_callable("a") && !registry.is_callable("b"));
    assert!(registry.declared_tool_specs().is_empty());
    assert_eq!(registry.tool_search_pinned(), Some(false));
}
