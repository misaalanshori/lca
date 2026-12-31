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

use super::{Followed, Ui};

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
    /// The current session's extension overrides (gh #3), read from its meta
    /// or its pending creation spec.
    pub(super) fn session_extension_overrides(&self) -> std::collections::BTreeMap<String, bool> {
        let session = crate::lock(&self.current_session).clone();
        self.store.extension_overrides(&session)
    }

    /// Apply the live session's overrides to the shared registry after a
    /// session switch (gh #3), then refresh the next turn's agent config and
    /// the listener exactly as a toggle does.
    pub(super) fn apply_session_enablement(&self) -> RegistryChangeReport {
        let _live_change = crate::lock(&self.live_change);
        let registry = self.registry();
        let overrides = self.session_extension_overrides();
        let grants = crate::lock(&self.grants);
        for name in registry.registered_names() {
            let enabled = crate::ext::effective_enabled(&overrides, &grants, &self.cwd, &name);
            registry.set_enabled(&name, enabled);
        }
        drop(grants);
        self.offered_cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        if let Err(err) = self.refresh_live_agent_config_locked() {
            return RegistryChangeReport {
                extensions: registry.registered_names().len(),
                warnings: Vec::new(),
                notices: Vec::new(),
                error: Some(err),
            };
        }
        let notices = self.reconcile_http_notice();
        RegistryChangeReport {
            extensions: registry.registered_names().len(),
            warnings: Vec::new(),
            notices,
            error: None,
        }
    }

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
                let warning = self.reread_grants();
                let mut report = self.rebuild_registry_change(None, Some(name.as_str()));
                if let Some(warning) = warning {
                    report.warnings.insert(0, warning);
                }
                report
            }
        }
    }

    /// Take over what another LCA process saved in `grants.json` (gh #724).
    /// Returns a warning when it cannot.
    pub(super) fn reread_grants(&self) -> Option<String> {
        crate::lock(&self.grants).reload().err().map(|err| {
            format!("could not read the saved permissions again, so the earlier ones stay: {err}")
        })
    }

    /// Rebuild the live agent config from the current cells without moving the
    /// provider or registry (gh #669/#679): used after `/settings` and `/config`
    /// writes so the next turn sees the fresh config loadout/prompt state.
    pub(super) fn refresh_live_agent_config(&self) -> Result<(), String> {
        let _live_change = crate::lock(&self.live_change);
        self.refresh_live_agent_config_locked()
    }

    /// The body of [`Self::refresh_live_agent_config`] for callers that already
    /// hold `live_change` (the `/ext` toggle path), because the lock cannot be
    /// taken twice (gh #725).
    fn refresh_live_agent_config_locked(&self) -> Result<(), String> {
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
        let trusted = crate::lock(&self.grants).is_trusted_here(&self.cwd);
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
        let _live_change = crate::lock(&self.live_change);
        let registry = self.registry();
        registry.set_enabled(name, enabled);
        self.offered_cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        if let Err(err) = self.refresh_live_agent_config_locked() {
            return RegistryChangeReport {
                extensions: registry.registered_names().len(),
                warnings: Vec::new(),
                notices: Vec::new(),
                error: Some(err),
            };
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
    /// `None`), swap it in, and run the complete activation step (gh #668):
    /// keep the session's live provider/model while they still exist (gh #725),
    /// re-apply the run's tool selection/persona loadout, rebuild the
    /// adapter/cells and compaction backend, install handle sources, then
    /// reconcile the listener.
    fn rebuild_registry_change(
        &self,
        config: Option<Config>,
        installed_name: Option<&str>,
    ) -> RegistryChangeReport {
        let reload = config.is_some();
        let rebuild_guard = if reload {
            match self.rebuild.try_lock() {
                Ok(guard) => guard,
                Err(std::sync::TryLockError::Poisoned(poison)) => poison.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    return RegistryChangeReport {
                        extensions: self.registry().registered_names().len(),
                        warnings: Vec::new(),
                        notices: Vec::new(),
                        error: Some(
                            "an extension is still being installed; try /reload again when it is done"
                                .to_string(),
                        ),
                    };
                }
            }
        } else {
            self.rebuild
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
        };
        let disabled_before = crate::lock(&self.grants).disabled_extensions(&self.cwd);
        let config_for_load = match &config {
            Some(config) => config.clone(),
            None => crate::lock(&self.config).clone(),
        };
        let temp_dir = self.temp_dir();
        let freshness = self.freshness.clone();
        // Gh #736: stop the old MCP servers and let their processes exit before
        // the new registry spawns fresh ones.
        let old_mcp = self.mcp_manager();
        let stopped_sign_in = old_mcp.shutdown();
        let (mut fresh, mcp_manager, mcp_warnings) = super::startup::load_registry(
            &self.cwd,
            &config_for_load,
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

        let outcome = loop {
            let (live_name, live_model, snapshot_config, followed) = {
                let _live_change = crate::lock(&self.live_change);
                (
                    self.live_name(),
                    crate::lock(&self.model_cell).id.clone(),
                    match &config {
                        Some(config) => config.clone(),
                        None => crate::lock(&self.config).clone(),
                    },
                    crate::lock(&self.followed).clone(),
                )
            };
            let configured = Followed::from_config(&snapshot_config);
            let live_registered = fresh.provider(&live_name).is_some();
            let configured_model_changed = reload && configured.model != followed.model;
            let configured_model_for_offer = configured.model.clone();
            let live_name_for_offer = live_name.clone();
            let settings_cell = self.settings_cell.clone();
            let provider_name = super::cells::provider_after_rebuild(
                reload,
                &configured,
                &followed,
                &live_name,
                live_registered,
                || {
                    let Some(model) = configured_model_for_offer.as_deref() else {
                        return false;
                    };
                    if !crate::provider_ready(&live_name_for_offer, &self.data) {
                        return false;
                    }
                    let (_, provider, found) = super::cells::resolve_provider(
                        &fresh,
                        &live_name_for_offer,
                        &settings_cell,
                    );
                    found
                        && provider
                            .list_models()
                            .iter()
                            .any(|listed| listed.id == model)
                },
            );
            let (provider_name, provider, provider_found) =
                super::cells::resolve_provider(&fresh, &provider_name, &self.settings_cell);
            let provider_is_ready = crate::provider_ready(&provider_name, &self.data);
            let listed = provider.list_models();
            let (model_id, model_notice) = super::cells::reload_model_choice(
                &snapshot_config,
                configured_model_changed,
                &live_name,
                &live_model,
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

            let live_change = crate::lock(&self.live_change);
            let now_live_name = self.live_name();
            let now_live_model = crate::lock(&self.model_cell).id.clone();
            let now_config = match &config {
                Some(config) => config.clone(),
                None => crate::lock(&self.config).clone(),
            };
            let now_configured = Followed::from_config(&now_config);
            if now_live_name != live_name
                || now_live_model != live_model
                || now_configured.provider != configured.provider
                || now_configured.model != configured.model
            {
                drop(live_change);
                continue;
            }
            let disabled_now = crate::lock(&self.grants).disabled_extensions(&self.cwd);
            for name in &disabled_before {
                if !disabled_now.contains(name) {
                    fresh.set_enabled(name, true);
                }
            }
            for name in &disabled_now {
                if !disabled_before.contains(name) {
                    fresh.set_enabled(name, false);
                }
            }
            // A session override still wins over a grant change that arrived
            // while the registry was loading (gh #3).
            let overrides = self.session_extension_overrides();
            for (name, enabled) in &overrides {
                fresh.set_enabled(name, *enabled);
            }
            fresh.set_preferred_compaction(now_config.compaction_strategy().map(str::to_string));
            warnings.extend(crate::invoke::apply_tool_selection(&fresh, &self.flags));
            // Gh #662: a persona loadout lives in the ActiveSet, not in persisted
            // extension enablement; a fresh registry must reapply it or `/reload`
            // would resurrect the run's full tool set.
            if let Some(tools) = crate::lock(&self.tool_loadout).clone() {
                let (selection, _unknown) = crate::invoke::select_tool_allowlist(&fresh, &tools);
                crate::invoke::apply_tool_selection_to_registry(&fresh, &selection);
            }
            let session_id = crate::lock(&self.current_session).id().to_string();
            let session_overrides = self.session_extension_overrides();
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
                &session_overrides,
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
                super::apply_summarization_budget(&backend, &now_config, window, max_output);
            }
            let completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>> = self
                .backend
                .current()
                .map(|_| Arc::new(self.backend.clone()) as Arc<dyn lca_tools::CompletionBackend>);
            let trusted = crate::lock(&self.grants).is_trusted_here(&self.cwd);
            let delegate_policy = self.delegate_policy(&now_config);
            let agent_config = match super::agent_config_for(
                &now_config,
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
                    mcp_manager.shutdown();
                    old_mcp.restart();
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
            if !model_id.is_empty() && model_id != live_model {
                let current_thinking = crate::lock(&self.thinking_cell).clone();
                let effective = now_config.switch_thinking(current_thinking.as_deref(), &model_id);
                *crate::lock(&self.thinking_cell) = effective;
            }
            *crate::lock(&self.registry) = fresh.clone();
            *crate::lock(&self.mcp) = mcp_manager;
            if reload {
                *crate::lock(&self.config) = now_config.clone();
                *crate::lock(&self.followed) = Followed::from_config(&now_config);
            }
            self.offered_cache
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clear();
            let profile = listed
                .iter()
                .find(|model| model.id == model_id)
                .and_then(|model| model.extras.get("profile").cloned());
            let rule2_applied =
                !live_registered && !(reload && configured.provider != followed.provider);
            let provider_installed =
                installed_name.is_some_and(|name| fresh.provider(name).is_some());
            drop(live_change);
            break (
                live_name,
                live_model,
                provider_name,
                model_id,
                model_notice,
                profile,
                rule2_applied,
                provider_installed,
            );
        };
        drop(rebuild_guard);

        let (
            old_name,
            old_model,
            provider_name,
            model_id,
            model_notice,
            profile,
            rule2_applied,
            provider_installed,
        ) = outcome;
        let changed = old_name != provider_name || old_model != model_id;
        let mut change_notice = changed.then(|| {
            format!("provider/model: {old_name}/{old_model} -> {provider_name}/{model_id}")
        });
        if changed && !model_id.is_empty() {
            let session = self.session();
            let record = crate::models::model_change_record(
                Some(&old_model),
                &model_id,
                &provider_name,
                profile.as_deref(),
            );
            if let Err(err) = self.store.append(&session, record) {
                if let Some(notice) = change_notice.as_mut() {
                    notice.push_str(&format!(" - not recorded: {err}"));
                }
            } else if let Err(err) =
                self.store
                    .record_model_used(&session, &provider_name, &model_id)
                && let Some(notice) = change_notice.as_mut()
            {
                notice.push_str(&format!(" - not recorded: {err}"));
            }
        }
        let mut notices = Vec::new();
        if changed {
            if let Some(notice) = change_notice {
                notices.push(notice);
            }
            if rule2_applied {
                notices.push(format!(
                    "{old_name} is no longer available, so the session uses the provider from your configuration"
                ));
            }
        } else if reload {
            notices.push(format!(
                "provider/model unchanged: {provider_name}/{model_id}"
            ));
        }
        if let Some(notice) = model_notice {
            notices.push(notice);
        }
        if let Some(name) = installed_name
            && provider_installed
        {
            notices.push(format!("run /reload to use {name}"));
        }
        if let Some(name) = stopped_sign_in {
            notices.push(format!(
                "the sign-in to \"{name}\" was stopped by the reload; start it again with /mcp login {name}"
            ));
        }
        notices.extend(self.reconcile_http_notice());
        RegistryChangeReport {
            extensions: self.registry().registered_names().len(),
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
