//! The session's active tool set (gh #77's pi-active-tools,
//! gh #67's run-scoped selection): which registered tools declare,
//! which executor-table built-ins show, and whether `tool_search` is
//! pinned. Split from the registry module for the file ceiling - which is
//! `registry/` since gh #548 - and the state lives on `ExtensionRegistry`, so
//! this is one `impl` block, not a second owner.

use super::registry::ExtensionRegistry;
use lca_protocol::ToolExposure;

/// The session's dynamic tool set (pi's active tools, gh #77): `None`
/// is the default (every registered tool is active); `Some` is a
/// `set-active-tools` replacement. Only registered names take
/// effect; unknown names are ignored at set time, never here.
#[derive(Debug, Default)]
pub(crate) struct ActiveSet {
    pub(crate) names: Option<std::collections::HashSet<String>>,
    /// Deferred tools the model discovered through `tool_search` (#55):
    /// declared from here on, while undiscovered deferred tools stay
    /// out of every request. Separate from `names` so a discovery
    /// never disturbs the user's own selection.
    pub(crate) discovered: std::collections::HashSet<String>,
    /// Bumped on every set; the turn records the transcript entry.
    pub(crate) revision: u64,
    /// Executor-table (built-in) tools selected for the session (gh
    /// #67): `None` is every built-in (no flags); the request builder
    /// filters its static table through this.
    pub(crate) builtin: Option<std::collections::HashSet<String>>,
    /// Whether the `tool_search` offer shows (gh #67): `None` is the
    /// standing rule (while undisclosed tools exist); a tool-selection
    /// flag pins it (only an explicit `--tools` naming shows it).
    pub(crate) tool_search: Option<bool>,
    /// Built-ins this build cannot run at all (gh #687): `shell` without a
    /// command runner, `delegate` without native workers. Checked before the
    /// selection so no flag can bring one back.
    pub(crate) unavailable: std::collections::HashSet<&'static str>,
}

impl ExtensionRegistry {
    /// Whether a tool name is active (gh #77): the default set holds
    /// every registered non-hidden tool; a `set-active-tools`
    /// replacement holds exactly its applied names.
    pub(crate) fn is_active(&self, name: &str, exposure: ToolExposure) -> bool {
        let active = self
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match &active.names {
            None => exposure != ToolExposure::Hidden,
            Some(names) => names.contains(name),
        }
    }

    /// Replace the session's active tool set (pi's `setActiveTools`,
    /// gh #77): only registered names take effect; unknown names are
    /// ignored and reported, never applied. Returns `(applied,
    /// ignored)`, both sorted. The turn records the transcript entry
    /// before the next model request.
    pub fn set_active_tools(&self, names: &[String]) -> (Vec<String>, Vec<String>) {
        let mut applied = Vec::new();
        let mut ignored = Vec::new();
        for name in names {
            if self.has_tool(name) {
                applied.push(name.clone());
            } else {
                ignored.push(name.clone());
            }
        }
        applied.sort();
        ignored.sort();
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        active.names = Some(applied.iter().cloned().collect());
        active.revision += 1;
        (applied, ignored)
    }

    /// The active tool names, sorted (gh #77's `getActiveTools`).
    pub fn active_tools(&self) -> Vec<String> {
        self.refresh();
        // Collect under the table lock, then ask the active-set question after
        // it drops: `is_active` takes the `active` lock, and holding both in
        // this order is the inversion gh #584 removed from `note_discovered`.
        let specs: Vec<(String, ToolExposure)> = self
            .lock_table()
            .tool_schemas
            .iter()
            .map(|(name, spec)| (name.clone(), spec.exposure))
            .collect();
        let mut names: Vec<String> = specs
            .into_iter()
            .filter(|(name, exposure)| self.is_active(name, *exposure))
            .map(|(name, _)| name)
            .collect();
        names.sort();
        names
    }

    /// Tools the model discovered through `tool_search` (#55), sorted.
    /// Declared from discovery on alongside the active set.
    pub fn discovered_tools(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .discovered
            .iter()
            .cloned()
            .collect();
        names.sort();
        names
    }

    /// Select executor-table (built-in) tools for the session (gh
    /// #67): `None` keeps every built-in (no flags); the request
    /// builder filters its static table through this. Never bumps the
    /// revision (run-start state, not a mid-turn change).
    pub fn set_builtin_active(&self, names: Option<std::collections::HashSet<String>>) {
        self.active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .builtin = names;
    }

    /// Mark built-ins this build cannot run (gh #687). Like
    /// [`Self::set_builtin_active`], run-start state - it never bumps the
    /// revision.
    pub fn set_unavailable_builtins(&self, names: &[&'static str]) {
        self.active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .unavailable = names.iter().copied().collect();
    }

    /// Whether a built-in is unavailable in this build (gh #687).
    pub(crate) fn is_builtin_unavailable(&self, name: &str) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .unavailable
            .contains(name)
    }

    /// Whether a built-in tool shows (gh #67).
    ///
    /// The default set (`None`) is every built-in **except** the opt-in ones
    /// (gh #409 §4.2): `delegate` is reserved and selectable, but is declared
    /// only when the user names it in `--tools`. A pinned selection
    /// (`Some`) is exact, so `--no-builtin-tools` and `--exclude-tools` switch
    /// it off through the same path as every other built-in. A built-in this
    /// build cannot run is never active (gh #687).
    pub fn is_builtin_active(&self, name: &str) -> bool {
        let active = self
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if active.unavailable.contains(name) {
            return false;
        }
        match &active.builtin {
            None => !super::registry::is_opt_in_builtin(name),
            Some(names) => names.contains(name),
        }
    }

    /// Whether no tool-selection flag pinned the built-in set.
    pub(crate) fn builtin_selection_is_default(&self) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .builtin
            .is_none()
    }

    /// Whether the model discovered this deferred tool through `tool_search`
    /// (gh #55), so it may now be declared and called (gh #622's predicate).
    pub(crate) fn is_discovered(&self, name: &str) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .discovered
            .contains(name)
    }

    /// Whether `tool_search` is offered by this session's selection (gh #67):
    /// the pinned answer when a tool-selection flag pinned one, else the standing
    /// rule (only while undisclosed tools exist). The request builder and the
    /// callability predicate both ask this one question (gh #622).
    pub(crate) fn tool_search_offered(&self) -> bool {
        match self.tool_search_pinned() {
            Some(show) => show,
            None => !self.tool_search("").is_empty(),
        }
    }

    /// Pin the `tool_search` offer (gh #67): `None` restores the
    /// standing rule. A tool-selection flag pins it off unless the
    /// flag names `tool_search` explicitly.
    pub fn set_tool_search(&self, show: Option<bool>) {
        self.active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .tool_search = show;
    }

    /// Whether the `tool_search` offer shows (gh #67).
    pub fn tool_search_pinned(&self) -> Option<bool> {
        self.active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .tool_search
    }

    /// The active set's revision: the turn compares it across requests
    /// to record transcript entries for mid-turn changes (gh #77).
    /// Discovery bumps it too (#55), so a search records like any
    /// other mid-turn change.
    pub fn active_revision(&self) -> u64 {
        self.active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .revision
    }

    /// Note a change that alters **what may run**, without touching the set
    /// itself (gh #622): a disabled extension's tools, or a re-plan that landed
    /// or withdrew names. The turn compares the revision across requests and
    /// records `tool-set-change` when it moved (gh #77).
    pub(crate) fn bump_active_revision(&self) {
        self.active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .revision += 1;
    }

    /// Record `tool_search` hits as discovered (#55): only registered
    /// names take effect. Bumps the revision when anything is newly
    /// added, so the turn's per-request check records the change.
    /// Returns the newly added names, sorted.
    pub fn note_discovered(&self, names: &[String]) -> Vec<String> {
        // Gh #584: the registered-name question is asked **before** the active
        // lock, because reading the table takes the table lock and every other
        // path here nests that way round (`table` then `active`, never the
        // reverse). Asking it inside this guard would be a lock inversion.
        let registered: Vec<&String> = names.iter().filter(|name| self.has_tool(name)).collect();
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut added = Vec::new();
        for name in registered {
            if active.discovered.insert(name.clone()) {
                added.push(name.clone());
            }
        }
        added.sort();
        if !added.is_empty() {
            active.revision += 1;
        }
        added
    }
}
