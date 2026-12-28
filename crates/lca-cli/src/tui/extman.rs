//! The `/ext` manager host side (gh #3): list installed extensions
//! with states, toggle enable/disable (grant store + live registry),
//! pick the compaction strategy (config + live preference). Split
//! for the line ceiling; the hooks live in `hooks.rs`.

use std::sync::Arc;

use super::Ui;

/// The manager's rows plus the preferred strategy, assembled
/// host-side (the Hub #227 discovers; this manages).
pub fn assemble_rows(
    entries: Vec<(String, bool, Vec<lca_ext_abi::World>)>,
    preferred: Option<String>,
) -> lca_ui::ManagedData {
    let extensions = entries
        .into_iter()
        .map(|(name, enabled, worlds)| lca_ui::ManagedEntry {
            compaction: worlds.contains(&lca_ext_abi::World::Compaction),
            name,
            enabled,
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
        assemble_rows(registry.managed_entries(), registry.preferred_compaction())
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
                let report =
                    self.apply_registry_change(super::activation::RegistryChange::Toggled {
                        name: plain,
                        enabled,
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
        lca_ui::SetManagedStrategy,
    ) {
        let list = self.clone();
        let toggle = self.clone();
        let strategy = self.clone();
        (
            Arc::new(move || list.managed_rows()) as lca_ui::ListManaged,
            Arc::new(move |name, enabled| toggle.toggle_managed(name, enabled))
                as lca_ui::ToggleManaged,
            Arc::new(move |name| strategy.set_managed_strategy(name)) as lca_ui::SetManagedStrategy,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::assemble_rows;
    use lca_ext_abi::World;

    // Verifies: gh #3 - the manager rows carry states and the strategy
    // the registry holds (the UI marks from these, no second source).
    #[test]
    fn managed_rows_carry_states_and_strategy() {
        let data = assemble_rows(
            vec![
                ("a".to_string(), true, vec![World::Tool]),
                ("b".to_string(), false, vec![World::Compaction]),
            ],
            Some("b".to_string()),
        );
        assert_eq!(data.extensions.len(), 2);
        assert!(data.extensions[0].enabled);
        assert!(!data.extensions[0].compaction);
        assert!(data.extensions[1].compaction);
        assert_eq!(data.strategy, Some("b".to_string()));
    }
}
