//! The `/config` resource manager (gh #397): one list of the user's themes,
//! skills, prompts, extensions and MCP servers, grouped by owning package and
//! scope, with a packaged resource toggled by synthesizing a `+`/`-` rule in
//! the owning scope's selection file.
//!
//! **This module owns the vocabulary and the overlay state.** The host scans
//! the real directories and files and returns [`ConfigData`]; the interface
//! paints it, moves the cursor (skipping group headers), toggles rows, and
//! queues the write behind the frame using the same optimistic path `/settings`
//! uses (gh #397 slice 1).

use std::sync::Arc;

/// Which scope `/config` is showing and writing to (gh #397).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResourceScope {
    /// `~/.lca`: the user's global resources.
    #[default]
    Global,
    /// The project's `.lca`: this project's rows and its selection overrides.
    Project,
}

impl ResourceScope {
    /// The word the header and rows spell the scope with (NFR-28: never
    /// colour alone).
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            ResourceScope::Global => "global",
            ResourceScope::Project => "project",
        }
    }

    /// The other scope (`Tab` cycles between the two).
    #[must_use]
    pub fn other(self) -> ResourceScope {
        match self {
            ResourceScope::Global => ResourceScope::Project,
            ResourceScope::Project => ResourceScope::Global,
        }
    }
}

/// What kind of resource a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    /// A theme file.
    Theme,
    /// A skill directory (`SKILL.md` names its parent folder).
    Skill,
    /// A prompt template file.
    Prompt,
    /// An installed or project-local extension.
    Extension,
    /// An MCP server entry from `mcp.json`.
    Mcp,
}

impl ResourceKind {
    /// The word shown beside a resource.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            ResourceKind::Theme => "theme",
            ResourceKind::Skill => "skill",
            ResourceKind::Prompt => "prompt",
            ResourceKind::Extension => "extension",
            ResourceKind::Mcp => "mcp",
        }
    }
}

/// One resource row as the host reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceRow {
    /// The owning package, or `User`/`Project`/`Built-in` for top-level files.
    pub owner: String,
    /// The owning package's version, when it has one (installed bundles).
    pub version: Option<String>,
    /// The owning package's source (installed bundles nest under it).
    pub source: Option<String>,
    /// What kind of resource this is.
    pub kind: ResourceKind,
    /// Display name (`SKILL.md` shows its parent folder).
    pub name: String,
    /// The pattern target inside the package, e.g. `skills/demo/SKILL.md`.
    /// Top-level rows carry their relative path for display only.
    pub path: String,
    /// Whether the resource loads in the effective selection.
    pub enabled: bool,
    /// The rule that hid it, when a pattern disabled it (`-path` or `!glob`).
    pub pattern: Option<String>,
    /// Whether toggling this row writes a selection rule (packaged resources).
    pub packaged: bool,
}

impl ResourceRow {
    /// The rule a toggle writes for this row: `-<path>` when disabling and
    /// `+<path>` when enabling, using the one existing `+`/`-`/`!` vocabulary.
    #[must_use]
    pub fn rule_for(&self, enable: bool) -> String {
        format!("{}{}", if enable { "+" } else { "-" }, self.path)
    }
}

/// One scope's resources and its safety banner, when the project is untrusted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeResources {
    /// The rows in display order, grouped by consecutive `owner` runs.
    pub rows: Vec<ResourceRow>,
    /// The safety banner reuse (`not loaded because this folder is not trusted`).
    pub banner: Option<String>,
}

/// Every scope's resources, fetched in one synchronous host call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigData {
    /// Global scope rows.
    pub global: ScopeResources,
    /// Project scope rows.
    pub project: ScopeResources,
}

impl ConfigData {
    /// One scope's resources.
    #[must_use]
    pub fn scope(&self, scope: ResourceScope) -> &ScopeResources {
        match scope {
            ResourceScope::Global => &self.global,
            ResourceScope::Project => &self.project,
        }
    }
}

/// One rule the manager asks the host to write: the owning scope, package,
/// target path and synthesized `+`/`-` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceRuleWrite {
    /// Which selection file to write.
    pub scope: ResourceScope,
    /// The owning package's name.
    pub package: String,
    /// The target path the rule names.
    pub path: String,
    /// The synthesized rule (sigil included).
    pub rule: String,
}

/// The host's synchronous resource fetch.
pub type ListConfig = Arc<dyn Fn() -> ConfigData + Send + Sync>;

/// The host's synchronous resource-rule writer. `Err` is shown as the
/// optimistic render's failed-write notice.
pub type PersistResourceRule = Arc<dyn Fn(&ResourceRuleWrite) -> Result<(), String> + Send + Sync>;
