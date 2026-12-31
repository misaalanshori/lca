//! The `/ext` manager host side (gh #3): list installed extensions
//! with states, toggle enable/disable (grant store + live registry),
//! pick the compaction strategy (config + live preference). Split
//! for the line ceiling; the hooks live in `hooks.rs`.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::Ui;

/// The manager's rows plus the preferred strategy, assembled
/// host-side (the Hub #227 discovers; this manages).
pub fn assemble_rows(
    entries: Vec<(String, bool, Vec<lca_ext_abi::World>)>,
    preferred: Option<String>,
    overrides: &BTreeMap<String, bool>,
) -> lca_ui::ManagedData {
    let extensions = entries
        .into_iter()
        .map(|(name, enabled, worlds)| {
            let session_override = overrides
                .get(name.strip_prefix("builtin:").unwrap_or(&name))
                .copied();
            lca_ui::ManagedEntry {
                compaction: worlds.contains(&lca_ext_abi::World::Compaction),
                name,
                enabled,
                session_override,
            }
        })
        .collect();
    lca_ui::ManagedData {
        extensions,
        strategy: preferred,
    }
}

impl Ui {
    /// List installed extensions with states plus the strategy.
    pub(super) fn managed_rows(&self) -> lca_ui::ManagedData {
        let registry = self.registry();
        let overrides = self.session_extension_overrides();
        assemble_rows(
            registry.managed_entries(),
            registry.preferred_compaction(),
            &overrides,
        )
    }

    /// Toggle one extension: persist per project, apply live through the one
    /// activation path (registry, caches, HTTP reconcile), report.
    pub(super) fn toggle_managed(&self, name: String, enabled: bool) -> String {
        let saved = crate::ext::set_extension_enabled(
            &mut crate::lock(&self.grants),
            &self.cwd,
            &name,
            enabled,
        );
        match saved {
            Ok(notice) => {
                let plain = name
                    .strip_prefix("builtin:")
                    .unwrap_or(name.as_str())
                    .to_string();
                let overrides = self.session_extension_overrides();
                let effective = crate::ext::effective_enabled(
                    &overrides,
                    &crate::lock(&self.grants),
                    &self.cwd,
                    &plain,
                );
                let report =
                    self.apply_registry_change(super::activation::RegistryChange::Toggled {
                        name: plain,
                        enabled: effective,
                    });
                let mut lines = vec![notice];
                if let Some(err) = report.error {
                    lines.push(format!("could not apply {name} live: {err}"));
                }
                for warning in report.warnings {
                    lines.push(format!("warning: {warning}"));
                }
                lines.extend(report.notices);
                lines.join("\n")
            }
            Err(err) => format!("could not toggle {name}: {err}"),
        }
    }

    /// Cycle one extension's per-session override: this session on, this
    /// session off, as in the project (gh #3). Persists on the session meta
    /// only, then applies through the same registry-change path as a project
    /// toggle.
    pub(super) fn cycle_managed(&self, name: String) -> String {
        let plain = name
            .strip_prefix("builtin:")
            .unwrap_or(name.as_str())
            .to_string();
        let session = crate::lock(&self.current_session).clone();
        let current = self
            .store
            .extension_overrides(&session)
            .get(&plain)
            .copied();
        let next = match crate::ext::cycle_override(&self.store, &session, &plain, current) {
            Ok(next) => next,
            Err(err) => return format!("could not set {plain} for this session: {err}"),
        };
        let overrides = self.store.extension_overrides(&session);
        let effective = crate::ext::effective_enabled(
            &overrides,
            &crate::lock(&self.grants),
            &self.cwd,
            &plain,
        );
        let report = self.apply_registry_change(super::activation::RegistryChange::Toggled {
            name: plain.clone(),
            enabled: effective,
        });
        let mut lines = vec![match next {
            Some(true) => format!("enabled {plain} for this session"),
            Some(false) => format!("disabled {plain} for this session"),
            None => format!("{plain} follows the project setting"),
        }];
        if let Some(err) = report.error {
            lines.push(format!("could not apply {name} live: {err}"));
        }
        for warning in report.warnings {
            lines.push(format!("warning: {warning}"));
        }
        lines.extend(report.notices);
        lines.join("\n")
    }

    /// Pick the compaction strategy: persist the key, apply live, report.
    ///
    /// Gh #397 §4.3: the writer answers `Result` now, and this path is a `/ext`
    /// manager action rather than a `/settings` cycle, so it reports inline - the
    /// strategy is applied either way, and a file that refused it says so in the
    /// same sentence rather than only in a log.
    pub(super) fn set_managed_strategy(&self, name: Option<String>) -> String {
        let saved = super::hooks::persist_ui_setting("compaction.strategy", name.clone());
        self.registry().set_preferred_compaction(name.clone());
        let chosen = match name {
            Some(name) => format!("compaction strategy: {name}"),
            None => "compaction strategy: automatic".to_string(),
        };
        match saved {
            Ok(()) => {
                // Gh #725: the next rebuild reads the merged config cell, so a
                // strategy saved to the file must reach memory now.
                if let Err(err) = self.refresh_config_cell() {
                    format!("{chosen} (saved, but not applied to the live config: {err})")
                } else {
                    chosen
                }
            }
            Err(reason) => format!("{chosen} (not saved: {reason})"),
        }
    }

    /// The `/ext` manager hooks (gh #3): list, toggle, strategy.
    /// Built here beside the row assembly so `hooks.rs` only assigns.
    /// `Arc` self like the hub hooks: the closures share the live
    /// wiring instead of cloning it.
    pub(super) fn extman_hooks(
        self: &Arc<Self>,
    ) -> (
        lca_ui::ListManaged,
        lca_ui::ToggleManaged,
        lca_ui::CycleManaged,
        lca_ui::SetManagedStrategy,
    ) {
        let list = self.clone();
        let toggle = self.clone();
        let cycle = self.clone();
        let strategy = self.clone();
        (
            Arc::new(move || list.managed_rows()) as lca_ui::ListManaged,
            Arc::new(move |name, enabled| toggle.toggle_managed(name, enabled))
                as lca_ui::ToggleManaged,
            Arc::new(move |name| cycle.cycle_managed(name)) as lca_ui::CycleManaged,
            Arc::new(move |name| strategy.set_managed_strategy(name)) as lca_ui::SetManagedStrategy,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::assemble_rows;
    use lca_ext_abi::World;
    use std::collections::BTreeMap;

    // Verifies: gh #3 - the manager rows carry states and the strategy
    // the registry holds (the UI marks from these, no second source).
    #[test]
    fn managed_rows_carry_states_and_strategy() {
        let mut overrides = BTreeMap::new();
        overrides.insert("b".to_string(), false);
        let data = assemble_rows(
            vec![
                ("a".to_string(), true, vec![World::Tool]),
                ("b".to_string(), false, vec![World::Compaction]),
            ],
            Some("b".to_string()),
            &overrides,
        );
        assert_eq!(data.extensions.len(), 2);
        assert!(data.extensions[0].enabled);
        assert_eq!(data.extensions[0].session_override, None);
        assert!(!data.extensions[0].compaction);
        assert!(data.extensions[1].compaction);
        assert_eq!(data.extensions[1].session_override, Some(false));
        assert_eq!(data.strategy, Some("b".to_string()));
    }
}
