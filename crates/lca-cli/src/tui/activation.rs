//! The one live registry-change path (gh #664): rebuild or narrow-apply a
//! change, swap the registry cell, install the per-handle sources, refresh
//! caches/agent config, and reconcile the inbound HTTP listener.
//!
//! `/reload`, `/ext` enable/disable and hub install completion all come
//! through [`Ui::apply_registry_change`]. The seam exists so an extension that
//! becomes installed or enabled mid-session is actually usable in the running
//! session instead of only on disk or only in a swapped registry.

use std::sync::Arc;

use lca_config::Config;

use super::Ui;

/// Why the live registry is changing (gh #664).
pub(super) enum RegistryChange {
    /// `/reload` re-read the config; rebuild the whole registry with it.
    Reloaded {
        /// The freshly loaded configuration to activate.
        config: Box<Config>,
    },
    /// A hub install wrote files; rebuild so the new extension is loaded.
    Installed {
        /// The installed extension's manifest name (for a provider reload hint).
        name: String,
    },
    /// `/ext` persisted enablement for one extension; apply it live.
    Toggled {
        /// Extension manifest name (already stripped of `builtin:`).
        name: String,
        /// New enablement for this project.
        enabled: bool,
    },
}

/// What a live registry change applied (gh #664).
pub(super) struct RegistryChangeReport {
    /// Registered extensions in the live registry after the change.
    pub(super) extensions: usize,
    /// Non-fatal load/tool-selection warnings to show in the transcript.
    pub(super) warnings: Vec<String>,
    /// Host notices produced by the change (HTTP URL / degradation).
    pub(super) notices: Vec<String>,
    /// Why the change could not be applied (the session keeps running).
    pub(super) error: Option<String>,
}

impl Ui {
    /// Apply one live registry change through the single activation path
    /// (gh #664): persist-visible enablement, registry swap, handle sources,
    /// cache/agent-config refresh, then listener reconciliation.
    pub(super) fn apply_registry_change(&self, change: RegistryChange) -> RegistryChangeReport {
        match change {
            RegistryChange::Toggled { name, enabled } => self.apply_toggle_change(&name, enabled),
            RegistryChange::Reloaded { config } => {
                self.rebuild_registry_change(Some(*config), None)
            }
            RegistryChange::Installed { name } => {
                self.rebuild_registry_change(None, Some(name.as_str()))
            }
        }
    }

    /// A `/ext` toggle already persisted by the caller: flip the live handle
    /// and reconcile the listener without recompiling every component.
    fn apply_toggle_change(&self, name: &str, enabled: bool) -> RegistryChangeReport {
        self.registry().set_enabled(name, enabled);
        self.offered_cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        let config = crate::lock(&self.config).clone();
        let registry = self.registry();
        let (provider, live_name, model_id) = {
            let live = crate::lock(&self.live);
            (
                live.provider.clone(),
                live.name.clone(),
                crate::lock(&self.model_cell).id.clone(),
            )
        };
        let window = super::model_context_window(provider.as_ref(), &model_id);
        let image_policy = crate::models::image_policy_for(&provider.list_models(), &model_id);
        let completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>> = self
            .backend
            .current()
            .map(|_| Arc::new(self.backend.clone()) as Arc<dyn lca_tools::CompletionBackend>);
        let trusted = crate::lock(&self.grants).is_trusted(&self.cwd);
        match super::agent_config_for(
            &config,
            &live_name,
            &model_id,
            window,
            image_policy,
            &registry,
            completion_backend,
            &self.cwd,
            &self.flags,
            trusted,
        ) {
            Ok(agent_config) => {
                crate::lock(&self.live).agent_config = agent_config;
            }
            Err(err) => {
                return RegistryChangeReport {
                    extensions: registry.registered_names().len(),
                    warnings: Vec::new(),
                    notices: Vec::new(),
                    error: Some(err),
                };
            }
        }
        let notices = self.reconcile_http_notice();
        RegistryChangeReport {
            extensions: registry.registered_names().len(),
            warnings: Vec::new(),
            notices,
            error: None,
        }
    }

    /// Rebuild the registry from disk with `config` (or the current cell when
    /// `None`), swap it in, and run the complete activation step.
    fn rebuild_registry_change(
        &self,
        config: Option<Config>,
        installed_name: Option<&str>,
    ) -> RegistryChangeReport {
        let (config, update_config) = match config {
            Some(config) => (config, true),
            None => (crate::lock(&self.config).clone(), false),
        };
        let temp_dir = self.temp_dir();
        let freshness = self.freshness.clone();
        let (mut fresh, mcp_manager, mcp_warnings) = super::startup::load_registry(
            &self.cwd,
            &config,
            self.shared_prompt.clone(),
            self.shared_dialogs.clone(),
            self.shared_ui.clone(),
            &self.grants,
            &self.store,
            &self.current_session,
            &temp_dir,
            &self.flags,
            Some(freshness),
        );
        let (provider, live_name, model_id, session_id) = {
            let live = crate::lock(&self.live);
            (
                live.provider.clone(),
                live.name.clone(),
                crate::lock(&self.model_cell).id.clone(),
                crate::lock(&self.current_session).id().to_string(),
            )
        };
        crate::registry::register_compaction(
            &mut fresh,
            &self.backend,
            &provider,
            &model_id,
            &session_id,
            &self.cwd,
            self.shared_prompt.clone(),
            &self.grants,
            &temp_dir,
        );
        let fresh = Arc::new(fresh);
        let mut warnings = mcp_warnings;
        warnings.extend(crate::invoke::apply_tool_selection(&fresh, &self.flags));
        super::startup::install_handle_sources(
            &fresh,
            &self.store,
            &self.cwd,
            &self.current_session,
            &self.session_control,
            &self.screen,
        );
        let window = super::model_context_window(provider.as_ref(), &model_id);
        let max_output = super::model_max_output(provider.as_ref(), &model_id);
        if let Some(backend) = self.backend.current() {
            super::apply_summarization_budget(&backend, &config, window, max_output);
        }
        let image_policy = crate::models::image_policy_for(&provider.list_models(), &model_id);
        let completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>> = self
            .backend
            .current()
            .map(|_| Arc::new(self.backend.clone()) as Arc<dyn lca_tools::CompletionBackend>);
        let trusted = crate::lock(&self.grants).is_trusted(&self.cwd);
        let agent_config = match super::agent_config_for(
            &config,
            &live_name,
            &model_id,
            window,
            image_policy,
            &fresh,
            completion_backend,
            &self.cwd,
            &self.flags,
            trusted,
        ) {
            Ok(agent_config) => agent_config,
            Err(err) => {
                return RegistryChangeReport {
                    extensions: fresh.registered_names().len(),
                    warnings,
                    notices: Vec::new(),
                    error: Some(err),
                };
            }
        };
        crate::lock(&self.live).agent_config = agent_config;
        *crate::lock(&self.registry) = fresh.clone();
        *crate::lock(&self.mcp) = mcp_manager;
        if update_config {
            *crate::lock(&self.config) = config;
        }
        self.offered_cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        let mut notices = Vec::new();
        if let Some(name) = installed_name
            && fresh.provider(name).is_some()
        {
            // Provider adapters are bound to the live login/settings cell;
            // tools/commands/HTTP all activate now, a provider needs a reload.
            notices.push(format!("run /reload to use {name}"));
        }
        notices.extend(self.reconcile_http_notice());
        RegistryChangeReport {
            extensions: fresh.registered_names().len(),
            warnings,
            notices,
            error: None,
        }
    }

    /// Reconcile the inbound HTTP listener and return its transition notice.
    fn reconcile_http_notice(&self) -> Vec<String> {
        crate::lock(&self.session_http)
            .reconcile()
            .into_iter()
            .collect()
    }
}
