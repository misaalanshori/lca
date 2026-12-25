//! The `tools` import's surface **for one turn** (gh #77, gh #622).
//!
//! # Why this is per-turn
//!
//! The nested-call endpoint - the sender an orchestrating tool uses to ask the
//! turn to run another tool - used to live on `ExtensionRegistry`, in a
//! `Mutex<Option<UnboundedSender<…>>>` field. The registry is **shared across
//! sessions** (`lca_sdk::Session::with_extensions` hands out one `Arc`), so:
//!
//! * session B starting a turn overwrote session A's sender, and A's nested
//!   calls were delivered to B's executor - cross-session tool execution;
//! * a turn that ended left the slot holding a sender whose receiver was gone, and
//!   `execute_with_nested`'s `select!` then saw `recv()` resolve to `None` on every
//!   poll and spun at 100% of a core (the loop matched `Some` and fell through on
//!   `None`).
//!
//! A per-turn value makes both unrepresentable: a turn's endpoint is reachable
//! only through the view that turn installed, and the view is closed when the turn
//! ends, so a late call answers "no turn is running" instead of reaching anyone.
//!
//! The rest of the trait - callability, the active set - is a question about the
//! registry, not about the turn, so it delegates.

use std::sync::Arc;
use std::sync::Mutex;

use lca_ext_abi::{NestedCall, ToolsRegistryView};

use super::ExtensionRegistry;

/// One turn's `tools` import surface: the registry's answers, the executor's
/// active built-in specs, and this turn's nested endpoint.
pub struct TurnToolsView {
    registry: Arc<ExtensionRegistry>,
    /// The executor's built-in declarations for this turn (gh #192 P2): they
    /// are callable through `execute-tool`, so discovery and `describe-tool`
    /// list them beside the extension tools. Filtered by the active built-in
    /// selection on every read.
    builtins: Vec<lca_protocol::ToolSpec>,
    /// This turn's endpoint. `None` after [`TurnToolsView::close`], which is what
    /// makes a call from a finished turn answer rather than reach a live one.
    nested: Mutex<Option<tokio::sync::mpsc::UnboundedSender<NestedCall>>>,
}

impl TurnToolsView {
    /// Bind the registry to one turn's endpoint.
    pub(super) fn new(
        registry: Arc<ExtensionRegistry>,
        nested: tokio::sync::mpsc::UnboundedSender<NestedCall>,
        builtins: Vec<lca_protocol::ToolSpec>,
    ) -> Arc<TurnToolsView> {
        Arc::new(TurnToolsView {
            registry,
            builtins,
            nested: Mutex::new(Some(nested)),
        })
    }

    /// Drop this turn's endpoint: every later `tools` call answers "no turn is
    /// running", and nothing can reach a receiver that is going away.
    pub fn close(&self) {
        *self
            .nested
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
    }

    /// The registry this view answers from (the turn's own record reads it).
    pub fn registry(&self) -> &Arc<ExtensionRegistry> {
        &self.registry
    }
}

impl ToolsRegistryView for TurnToolsView {
    fn callable_names(&self) -> Vec<(String, String)> {
        let mut names = self.registry.callable_names();
        for spec in &self.builtins {
            if self.registry.is_builtin_active(&spec.name) {
                names.push((spec.name.clone(), spec.description.clone()));
            }
        }
        names.sort();
        names.dedup();
        names
    }

    fn is_callable(&self, name: &str) -> bool {
        self.registry.is_callable(name)
    }

    fn active_tools(&self) -> Vec<String> {
        self.registry.active_tools()
    }

    fn set_active_tools(&self, names: &[String]) -> (Vec<String>, Vec<String>) {
        self.registry.set_active_tools(names)
    }

    fn describe_tool(&self, name: &str) -> Option<lca_protocol::ToolSpec> {
        // The same callable set `list-tools` exposes: hidden, model-only,
        // disabled, and inactive direct tools are not described (gh #192 P2).
        if !self.is_callable(name) {
            return None;
        }
        self.registry
            .tool_schema(name)
            .or_else(|| self.builtins.iter().find(|spec| spec.name == name).cloned())
    }

    fn nested_slot(&self) -> Option<tokio::sync::mpsc::UnboundedSender<NestedCall>> {
        self.nested
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
}
