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

impl ConfigData {
    /// One scope's resources, mutably (the optimistic toggle path).
    pub fn scope_mut(&mut self, scope: ResourceScope) -> &mut ScopeResources {
        match scope {
            ResourceScope::Global => &mut self.global,
            ResourceScope::Project => &mut self.project,
        }
    }
}

/// The open `/config` manager overlay: both scopes' rows plus the cursor and
/// the scope currently shown.
#[derive(Debug, Clone, Default)]
pub struct ConfigManager {
    /// The host snapshot, both scopes.
    pub data: ConfigData,
    /// Which scope the list shows and a toggle writes to (`Tab` cycles).
    pub scope: ResourceScope,
    /// The selected row index inside the current scope's `rows` (never a group
    /// header: headers are derived, not selectable).
    pub selected: usize,
}

impl ConfigManager {
    /// Open over a host fetch.
    pub fn ready(data: ConfigData) -> ConfigManager {
        ConfigManager {
            data,
            scope: ResourceScope::Global,
            selected: 0,
        }
    }

    /// The rows the current scope shows.
    pub fn rows(&self) -> &[ResourceRow] {
        &self.data.scope(self.scope).rows
    }

    fn clamp(&mut self) {
        let len = self.rows().len();
        self.selected = self.selected.min(len.saturating_sub(1));
    }
}

/// One resource-rule write waiting behind the frame: the optimistic row has
/// already flipped, and a failed write has to restore what the file held.
#[derive(Debug, Clone)]
pub(crate) struct PendingConfigWrite {
    pub(crate) scope: ResourceScope,
    pub(crate) package: String,
    pub(crate) path: String,
    pub(crate) rule: String,
    pub(crate) was: Option<(bool, Option<String>)>,
}

/// The painted `/config` body and the body-row indices the mouse can hit.
pub(crate) struct ConfigOverlayBody {
    pub(crate) body: Vec<String>,
    pub(crate) selected: Option<usize>,
    pub(crate) item_rows: Vec<usize>,
}

/// Build the painted body for one manager snapshot: a scope marker, the
/// untrusted banner when present, owner group headers (with package version
/// and source), and rows with disabled-via-pattern rows dimmed and naming
/// their pattern.
pub(crate) fn config_overlay_body(
    manager: &ConfigManager,
    theme: &crate::theme::Theme,
) -> ConfigOverlayBody {
    use crate::theme::Role;
    let scope_data = manager.data.scope(manager.scope);
    let rows = &scope_data.rows;
    let mut body = vec![format!("  scope: {} · tab switches", manager.scope.word())];
    if let Some(banner) = &scope_data.banner {
        body.push(theme.role(Role::Warning)(&format!("  {banner}")));
    }
    if rows.is_empty() {
        body.push(String::new());
        body.push(format!(
            "  {}",
            crate::empty_states::empty_state(crate::empty_states::EmptySurface::ConfigNoResources)
        ));
        return ConfigOverlayBody {
            body,
            selected: None,
            item_rows: Vec::new(),
        };
    }
    let mut item_rows = Vec::with_capacity(rows.len());
    let mut selected = None;
    let mut last_group: Option<(String, Option<String>, Option<String>)> = None;
    for (index, row) in rows.iter().enumerate() {
        let group = (row.owner.clone(), row.version.clone(), row.source.clone());
        if last_group.as_ref() != Some(&group) {
            body.push(String::new());
            let mut header = format!("  {}", row.owner);
            if let Some(version) = &row.version {
                header.push(' ');
                header.push_str(version);
            }
            if let Some(source) = &row.source {
                header.push_str(" · ");
                header.push_str(source);
            }
            body.push(header);
            last_group = Some(group);
        }
        let cur = if index == manager.selected { '>' } else { ' ' };
        let state = if row.enabled {
            "on".to_string()
        } else if let Some(pattern) = &row.pattern {
            format!("off · {pattern}")
        } else {
            "off".to_string()
        };
        let raw = format!(" {cur} {} {} [{}]", row.kind.word(), row.name, state);
        let line = if !row.enabled {
            theme.role(Role::Dim)(&raw)
        } else if index == manager.selected {
            theme.role(Role::Accent)(&raw)
        } else {
            raw
        };
        item_rows.push(body.len());
        if index == manager.selected {
            selected = Some(body.len());
        }
        body.push(line);
    }
    body.push(format!("  ({}/{})", manager.selected + 1, rows.len()));
    ConfigOverlayBody {
        body,
        selected,
        item_rows,
    }
}

use crate::chat::Chat;
use crate::state::Action;

impl Chat {
    /// Paint the `/config` resource manager over the viewport when it is open
    /// (gh #397 slice 3): grouped by owning package and scope; disabled-via-
    /// pattern rows are painted dim with their pattern named. Returns whether
    /// this surface was painted.
    pub(crate) fn compose_config_overlay(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
    ) -> bool {
        let Some(manager) = self.world.overlays.get::<ConfigManager>() else {
            return false;
        };
        let painted = config_overlay_body(manager, &self.theme);
        self.picker_overlay(
            viewport,
            width,
            height,
            "config",
            &painted.body,
            "↑↓ move · enter toggle · tab scope · esc close",
            &self.theme,
            painted.selected,
        );
        true
    }

    /// Open `/config` over a synchronous host fetch.
    pub(crate) fn open_config_manager(&mut self) {
        let Some(list) = self.world.options.hooks.list_config.clone() else {
            self.say("resources are not available in this host".to_string());
            return;
        };
        self.world.overlays.set(ConfigManager::ready(list()));
    }

    /// Whether `/config` is open.
    pub fn config_manager_open(&self) -> bool {
        self.world.overlays.has::<ConfigManager>()
    }

    /// The `/config` entry.
    pub(crate) fn dispatch_config(&mut self) -> Action {
        self.open_config_manager();
        Action::Continue
    }

    /// Handle a key while `/config` owns the keyboard: navigate rows (group
    /// headers are skipped, never selected), `Tab` switches scope, `Enter`
    /// toggles a packaged resource, `Escape` closes.
    pub(crate) fn handle_config_manager_key(
        &mut self,
        _data: &str,
        key: Option<&str>,
    ) -> Option<Action> {
        let mut manager = self.world.overlays.take::<ConfigManager>()?;
        match key {
            Some("escape") => return Some(Action::Continue),
            Some("tab") => {
                manager.scope = manager.scope.other();
                manager.clamp();
            }
            Some("up") => {
                manager.selected = manager.selected.saturating_sub(1);
            }
            Some("down") => {
                if !manager.rows().is_empty() {
                    manager.selected = (manager.selected + 1).min(manager.rows().len() - 1);
                }
            }
            Some("pageup" | "pageUp") => {
                manager.selected = manager.selected.saturating_sub(Self::PICKER_PAGE_STRIDE);
            }
            Some("pagedown" | "pageDown") => {
                if !manager.rows().is_empty() {
                    manager.selected =
                        (manager.selected + Self::PICKER_PAGE_STRIDE).min(manager.rows().len() - 1);
                }
            }
            Some("home") => manager.selected = 0,
            Some("end") => {
                manager.selected = manager.rows().len().saturating_sub(1);
            }
            Some("enter") => {
                let scope = manager.scope;
                let row = manager
                    .data
                    .scope(scope)
                    .rows
                    .get(manager.selected)
                    .cloned();
                match row {
                    Some(row) if row.packaged => {
                        let enable = !row.enabled;
                        let rule = row.rule_for(enable);
                        let was = Some((row.enabled, row.pattern.clone()));
                        if let Some(target) =
                            manager.data.scope_mut(scope).rows.get_mut(manager.selected)
                        {
                            target.enabled = enable;
                            target.pattern = if enable { None } else { Some(rule.clone()) };
                        }
                        self.queue_config_write(PendingConfigWrite {
                            scope,
                            package: row.owner.clone(),
                            path: row.path.clone(),
                            rule,
                            was,
                        });
                    }
                    Some(row) => {
                        self.say(format!(
                            "{} is a top-level resource; only packaged resources use filter rules",
                            row.name
                        ));
                    }
                    None => {}
                }
            }
            _ => {}
        }
        self.world.overlays.set(manager);
        Some(Action::Continue)
    }

    /// Whether a `/config` rule write is queued for the next flush.
    pub fn has_pending_config(&self) -> bool {
        !self.pending_config.is_empty()
    }

    /// Queue (or coalesce) one resource rule write. The row has already
    /// flipped optimistically; the first `was` is kept so a failed burst puts
    /// back the file's truth, not an intermediate keystroke's value.
    fn queue_config_write(&mut self, write: PendingConfigWrite) {
        if let Some(slot) = self.pending_config.iter_mut().find(|queued| {
            queued.scope == write.scope
                && queued.package == write.package
                && queued.path == write.path
        }) {
            slot.rule = write.rule;
            return;
        }
        self.pending_config.push(write);
    }

    /// Write queued `/config` rule changes behind the frame (gh #397 slice 1's
    /// optimistic render + failed-write notice, shared with settings). Called by
    /// [`Self::flush_pending_settings`].
    pub(crate) fn flush_pending_config(&mut self) -> bool {
        if self.pending_config.is_empty() {
            return false;
        }
        let pending = std::mem::take(&mut self.pending_config);
        let mut wrote = false;
        let mut failures: Vec<(PendingConfigWrite, String)> = Vec::new();
        for write in pending {
            let outcome = match self.world.options.hooks.persist_resource_rule.clone() {
                Some(persist) => persist(&ResourceRuleWrite {
                    scope: write.scope,
                    package: write.package.clone(),
                    path: write.path.clone(),
                    rule: write.rule.clone(),
                }),
                None => Err("this host cannot write resource filters".to_string()),
            };
            match outcome {
                Ok(()) => wrote = true,
                Err(reason) => failures.push((write, reason)),
            }
        }
        if wrote {
            self.refresh_config_manager();
            // Gh #669: a resource rule can change a packaged skill's `/skill:`
            // command and the next turn's loadout, so pull the live lists back.
            self.refresh_registry_views();
        }
        let mut lines = Vec::with_capacity(failures.len());
        for (failed, reason) in &failures {
            if let Some(manager) = self.world.overlays.get_mut::<ConfigManager>()
                && manager.scope == failed.scope
                && let Some(row) = manager
                    .data
                    .scope_mut(failed.scope)
                    .rows
                    .iter_mut()
                    .find(|row| row.owner == failed.package && row.path == failed.path)
                && let Some((enabled, pattern)) = &failed.was
            {
                row.enabled = *enabled;
                row.pattern = pattern.clone();
            }
            lines.push(format!(
                "could not save {} for {} ({reason}) - nothing changed",
                failed.rule, failed.package
            ));
        }
        let surfaced = !lines.is_empty();
        for line in lines {
            self.toast_error(line.clone());
            self.say(line);
        }
        wrote || surfaced
    }

    /// Re-fetch the manager's rows through the host, keeping the scope and the
    /// cursor when it still lands.
    fn refresh_config_manager(&mut self) {
        let Some(list) = self.world.options.hooks.list_config.clone() else {
            return;
        };
        let Some(manager) = self.world.overlays.take::<ConfigManager>() else {
            return;
        };
        let (scope, selected) = (manager.scope, manager.selected);
        let mut fresh = ConfigManager::ready(list());
        fresh.scope = scope;
        fresh.selected = selected;
        fresh.clamp();
        self.world.overlays.set(fresh);
    }
}
