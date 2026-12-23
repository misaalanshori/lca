//! The one live registry-change path (gh #664): rebuild or narrow-apply a
//! change, swap the registry cell, install the per-handle sources, refresh
//! caches/agent config, and reconcile the inbound HTTP listener.
//!
//! `/reload`, `/ext` enable/disable and hub install completion all come
//! through [`Ui::apply_registry_change`]. The seam exists so an extension that
//! becomes installed or enabled mid-session is actually usable in the running
//! session instead of only on disk or only in a swapped registry. It also
//! recomposes the provider/model wiring and config-derived agent state on
//! reload (gh #668) and rebuilds the live agent config after `/config`/settings
//! writes (gh #669, gh #679).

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
    /// Host notices produced by the change (HTTP URL / degradation/provider).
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

    /// Rebuild the live agent config from the current cells without moving the
    /// provider or registry (gh #669/#679): used after `/settings` and `/config`
    /// writes so the next turn sees the fresh config loadout/prompt state.
    pub(super) fn refresh_live_agent_config(&self) -> Result<(), String> {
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
        let max_output = super::model_max_output(provider.as_ref(), &model_id);
        let image_policy = crate::models::image_policy_for(&provider.list_models(), &model_id);
        if let Some(backend) = self.backend.current() {
            super::apply_summarization_budget(&backend, &config, window, max_output);
        }
        let completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>> = self
            .backend
            .current()
            .map(|_| Arc::new(self.backend.clone()) as Arc<dyn lca_tools::CompletionBackend>);
        let trusted = crate::lock(&self.grants).is_trusted(&self.cwd);
        let delegate_policy = self.delegate_policy(&config);
        let agent_config = super::agent_config_for(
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
            delegate_policy,
        )?;
        crate::lock(&self.live).agent_config = agent_config;
        Ok(())
    }

    /// A `/ext` toggle already persisted by the caller: flip the live handle
    /// and reconcile the listener without recompiling every component.
    fn apply_toggle_change(&self, name: &str, enabled: bool) -> RegistryChangeReport {
        self.registry().set_enabled(name, enabled);
        self.offered_cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        if let Err(err) = self.refresh_live_agent_config() {
            return RegistryChangeReport {
                extensions: self.registry().registered_names().len(),
                warnings: Vec::new(),
                notices: Vec::new(),
                error: Some(err),
            };
        }
        let notices = self.reconcile_http_notice();
        RegistryChangeReport {
            extensions: self.registry().registered_names().len(),
            warnings: Vec::new(),
            notices,
            error: None,
        }
    }

    /// Rebuild the registry from disk with `config` (or the current cell when
    /// `None`), swap it in, and run the complete activation step (gh #668):
    /// re-apply the run's tool selection, resolve the configured provider and
    /// model against the fresh registry/config, rebuild the adapter/cells and
    /// compaction backend, install handle sources, then reconcile the listener.
    fn rebuild_registry_change(
        &self,
        config: Option<Config>,
        installed_name: Option<&str>,
    ) -> RegistryChangeReport {
        let old_config = crate::lock(&self.config).clone();
        let (config, update_config) = match config {
            Some(config) => (config, true),
            None => (old_config.clone(), false),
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
        let mut warnings = mcp_warnings;
        warnings.extend(crate::invoke::apply_tool_selection(&fresh, &self.flags));
        // Gh #662: a persona loadout lives in the ActiveSet, not in persisted
        // extension enablement; a fresh registry must reapply it or `/reload`
        // would resurrect the run's full tool set.
        if let Some(tools) = crate::lock(&self.tool_loadout).clone() {
            let (selection, _unknown) = crate::invoke::select_tool_allowlist(&fresh, &tools);
            crate::invoke::apply_tool_selection_to_registry(&fresh, &selection);
        }
        // Enablement was already swept by `assemble`; `register_compaction`
        // gates its own late handle through `register_gated` (gh #266).
        let (provider_name, provider, provider_found) =
            super::cells::resolve_provider(&fresh, &config, &self.settings_cell);
        let old_name = self.live_name();
        let old_model = crate::lock(&self.model_cell).id.clone();
        let session_id = crate::lock(&self.current_session).id().to_string();
        let provider_is_ready = crate::provider_ready(&provider_name, &self.data);
        let listed = provider.list_models();
        let (model_id, model_notice) = super::cells::reload_model_choice(
            &old_config,
            &config,
            &old_name,
            &old_model,
            &provider_name,
            provider_found,
            provider_is_ready,
            &listed,
        );
        let window = listed
            .iter()
            .find(|model| model.id == model_id)
            .map(|model| model.context_window)
            .unwrap_or(0);
        let max_output = listed
            .iter()
            .find(|model| model.id == model_id)
            .map(|model| model.max_tokens)
            .unwrap_or(0);
        let image_policy = crate::models::image_policy_for(&listed, &model_id);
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
        super::startup::install_handle_sources(
            &fresh,
            &self.store,
            &self.cwd,
            &self.current_session,
            &self.session_control,
            &self.screen,
        );
        if let Some(backend) = self.backend.current() {
            super::apply_summarization_budget(&backend, &config, window, max_output);
        }
        let completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>> = self
            .backend
            .current()
            .map(|_| Arc::new(self.backend.clone()) as Arc<dyn lca_tools::CompletionBackend>);
        let trusted = crate::lock(&self.grants).is_trusted(&self.cwd);
        let delegate_policy = self.delegate_policy(&config);
        let agent_config = match super::agent_config_for(
            &config,
            &provider_name,
            &model_id,
            window,
            image_policy,
            &fresh,
            completion_backend,
            &self.cwd,
            &self.flags,
            trusted,
            delegate_policy,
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
        let identity = crate::stored_provider_preset(&self.data, &provider_name)
            .unwrap_or_else(|| provider_name.clone());
        {
            let mut live = crate::lock(&self.live);
            live.name = provider_name.clone();
            live.provider = provider;
            live.agent_config = agent_config;
        }
        *crate::lock(&self.model_cell) = super::ModelChoice {
            id: model_id.clone(),
            window,
        };
        *crate::lock(&self.context_window_cell) = u64::from(window);
        *crate::lock(&self.label_cell) = if model_id.is_empty() {
            String::new()
        } else {
            format!("{identity}/{model_id}")
        };
        *crate::lock(&self.identity_cell) = identity;
        if !model_id.is_empty() && model_id != old_model {
            let current_thinking = crate::lock(&self.thinking_cell).clone();
            let effective = config.switch_thinking(current_thinking.as_deref(), &model_id);
            *crate::lock(&self.thinking_cell) = effective;
        }
        *crate::lock(&self.registry) = fresh.clone();
        *crate::lock(&self.mcp) = mcp_manager;
        if update_config {
            *crate::lock(&self.config) = config.clone();
        }
        self.offered_cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        let mut notices = Vec::new();
        if update_config && installed_name.is_none() {
            if old_name != provider_name || old_model != model_id {
                notices.push(format!(
                    "provider/model: {old_name}/{old_model} -> {provider_name}/{model_id}"
                ));
            } else {
                notices.push(format!(
                    "provider/model unchanged: {provider_name}/{model_id}"
                ));
            }
        }
        if let Some(notice) = model_notice {
            notices.push(notice);
        }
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
