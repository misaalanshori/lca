//! The live cells, the model resolution helpers, and the agent config: everything
//! that turns a resolved provider/model into the wiring `Ui` holds.
//!
//! Split from `tui/mod.rs` at gate 11's 1,200-line ceiling (gh #543). The seam
//! is *what the cells are*: `Cells` and the four functions that build or update
//! one (`live_cells`, `adopt_login_identity`, `model_context_window`,
//! `apply_models_scope`), plus `agent_config_for`, which reads the same resolved
//! model. None of them needs a `Ui` - they take the pieces - so this file has
//! no `impl Ui` at all, and `Ui::new` is the single caller.
//!
//! Visibility is unchanged by the move: `pub(super)` inside `crate::tui` is
//! exactly what `pub(super)` was in `tui/mod.rs` (`crate`), so `hooks.rs` and
//! `attach.rs`'s tests reach the same names at the same path.

use std::path::Path;
use std::sync::{Arc, Mutex};

use lca_config::Config;
use lca_core::{AgentConfig, ExtensionRegistry};
use lca_provider::Provider;

use super::ModelChoice;

/// The live cells the footer and `/model`/`/thinking` share.
pub(super) struct Cells {
    // `pub(super)` here is `pub(in crate::tui)`, which is exactly the reach these
    // fields had as private fields of `tui/mod.rs`: readable from `tui` and its
    // descendants, writable nowhere else. The move did not widen them - and the
    // only reader either way is `Ui::new` in `tui`, which is `super`.
    pub(super) model: Arc<Mutex<ModelChoice>>,
    pub(super) label: Arc<Mutex<String>>,
    pub(super) context_window: Arc<Mutex<u64>>,
    pub(super) thinking: Arc<Mutex<Option<String>>>,
    pub(super) identity: Arc<Mutex<String>>,
}

/// Build the live cells from the resolved model (FR-UI-20, R1). `identity`
/// is the preset id when the login stored one, else the extension name (E5).
pub(super) fn live_cells(
    identity: &str,
    model_id: &str,
    context_window: u32,
    thinking: Option<String>,
) -> Cells {
    Cells {
        model: Arc::new(Mutex::new(ModelChoice {
            id: model_id.to_string(),
            window: context_window,
        })),
        label: Arc::new(Mutex::new(if model_id.is_empty() {
            String::new()
        } else {
            format!("{identity}/{model_id}")
        })),
        context_window: Arc::new(Mutex::new(u64::from(context_window))),
        thinking: Arc::new(Mutex::new(thinking)),
        identity: Arc::new(Mutex::new(identity.to_string())),
    }
}

/// Adopt a finished login's identity into the live cell (E5, the cycle-6
/// drive's regression). The login updated only the label, so a later
/// `/model` switch read the stale startup identity and the footer reverted
/// from the login preset to the extension name. Named so the
/// mid-session-login regression is testable without a live provider.
pub(super) fn adopt_login_identity(identity_cell: &Arc<Mutex<String>>, identity: &str) {
    *identity_cell
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = identity.to_string();
}

/// The active model's published output ceiling, or 0 when the provider does not
/// publish one (gh #594: the summarization budget is then uncapped by it).
pub(super) fn model_max_output(provider: &dyn Provider, model_id: &str) -> u32 {
    provider
        .list_models()
        .iter()
        .find(|model| model.id == model_id)
        .map(|model| model.max_tokens)
        .unwrap_or(0)
}

/// The active model's context window, or 0 when the provider does not
/// publish one (the threshold check then skips, FR-SESS-4).
pub(super) fn model_context_window(provider: &dyn Provider, model_id: &str) -> u32 {
    provider
        .list_models()
        .iter()
        .find(|model| model.id == model_id)
        .map(|model| model.context_window)
        .unwrap_or(0)
}

/// Point the session's compaction backend at the summarization budget its
/// **current** model window earns (gh #594).
///
/// **Where this belongs, and why here.** The budget is a property of the pair
/// (reserve, model window), and the window moves at runtime (`/model`, a
/// cross-provider switch, a login that resolves the first model, `/reload`).
/// Gh #594 shipped because the interface never derived one at all, so every
/// interactive compaction asked for the 4096-token stopgap
/// ([`lca_core::ext_provider::SUMMARIZATION_MAX_TOKENS`]) no matter how large
/// the transcript or the model. Deriving it inside the `/compact` handler was
/// the alternative and is wrong on purpose: a per-command budget would be a
/// second owner of a session-scoped fact and would drift from the model the
/// session is actually running.
///
/// So there is one rule and it lives in `lca_core`
/// (`ext_provider::summarization_budget`), and this is the interface's single
/// application site. Every path that lands a new model calls it, so the
/// backend the next compaction reaches was derived from the model that is
/// live now; a model whose window the provider does not publish falls back to
/// the same conservative estimate the trigger uses, never to a fabricated one.
pub(super) fn apply_summarization_budget(
    backend: &lca_core::ext_provider::ProviderBackend,
    config: &Config,
    context_window: u32,
    max_output: u32,
) {
    backend.set_summarization_budget_with_ceiling(
        lca_core::ext_provider::summarization_budget(
            config.compaction_threshold(),
            config.compaction_reserve_tokens(),
            context_window,
            max_output,
        ),
        max_output,
    );
}

/// The same call, for the regression suite's read of the wiring (gh #594): the row
/// has to drive what the interface drives and then inspect what the backend
/// actually carries, rather than re-derive the arithmetic in the test and pin a
/// copy of the rule. Re-exported from `tui` as
/// `apply_summarization_budget_for_tests`; the module here is private, so nothing
/// becomes reachable that was not.
#[doc(hidden)]
pub fn summarization_budget_site_for_tests(
    backend: &lca_core::ext_provider::ProviderBackend,
    config: &Config,
    context_window: u32,
    max_output: u32,
) {
    apply_summarization_budget(backend, config, context_window, max_output);
}

/// Swap the live configuration scope (gh #204): the `/scoped-models`
/// checklist writes through this cell, so the model cycle reads the
/// live scope without a restart. `/reload` swaps the whole cell.
// `pub(crate)`, not `pub(super)`: in `tui/mod.rs` this function's `pub(super)`
// meant "visible in the crate root", i.e. `pub(crate)`. From `tui/cells.rs`,
// `pub(super)` would be `pub(in crate::tui)` - a *narrowing*, and a narrowing
// written by a refactor is a silent loss of a surface. Kept exactly as it was.
pub(crate) fn apply_models_scope(config: &Mutex<Config>, ids: Vec<String>) {
    crate::lock(config).set_models_enabled(ids);
}

/// Resolve `name` against `registry` and build its live adapter (or the
/// zero-provider stand-in). Shared by startup and `/reload` (gh #725).
pub(super) fn resolve_provider(
    registry: &ExtensionRegistry,
    name: &str,
    settings_cell: &Arc<Mutex<Vec<(String, String)>>>,
) -> (String, Arc<dyn Provider>, bool) {
    let name = name.to_string();
    match registry.provider(&name) {
        Some(handle) => {
            let provider = Arc::new(lca_core::ExtensionProvider::new_with_settings(
                handle.clone(),
                settings_cell.clone(),
            ));
            (name, provider, true)
        }
        None => {
            let provider = Arc::new(lca_provider::NoProvider::new(name.clone()));
            (name, provider, false)
        }
    }
}

/// Which provider a rebuilt registry uses (gh #725), first match:
/// 1. `/reload`, and the configured provider differs from the one the session
///    last followed: the configured one;
/// 2. the live provider is not in the new registry (removed or disabled): the
///    configured one;
/// 3. `/reload`, the configured model changed, and the live provider does not
///    offer it: the configured one;
/// 4. otherwise: the live one.
/// `live_offers_configured` is asked only for rule 3.
#[doc(hidden)]
pub fn provider_after_rebuild(
    reload: bool,
    configured: &super::Followed,
    followed: &super::Followed,
    live: &str,
    live_registered: bool,
    live_offers_configured: impl FnOnce() -> bool,
) -> String {
    if reload && configured.provider != followed.provider {
        return configured.provider.clone();
    }
    if !live_registered {
        return configured.provider.clone();
    }
    if reload
        && configured.model != followed.model
        && configured
            .model
            .as_deref()
            .is_some_and(|model| !model.trim().is_empty())
        && !live_offers_configured()
    {
        return configured.provider.clone();
    }
    live.to_string()
}

/// Re-resolve the session's model after a rebuild against the freshly resolved
/// provider and config. Keeps the session's current model while the provider
/// offers it, adopts a changed configured model on `/reload`, and enters the
/// zero-model state with a recovery notice when the provider is absent or no
/// longer offers the current model.
#[allow(clippy::too_many_arguments)]
pub(super) fn reload_model_choice(
    config: &Config,
    configured_model_changed: bool,
    old_provider: &str,
    old_model: &str,
    provider_name: &str,
    provider_found: bool,
    provider_is_ready: bool,
    listed: &[lca_protocol::ModelInfo],
) -> (String, Option<String>) {
    if !provider_found {
        let configured = config.model().unwrap_or("").trim().to_string();
        return (
            configured,
            Some(format!(
                "{}\nUse /login to sign in to a provider.",
                crate::no_model_message(provider_name)
            )),
        );
    }
    let configured = config.model().unwrap_or("").trim();
    let current = old_model.trim();
    let preferred = if configured_model_changed && !configured.is_empty() {
        configured.to_string()
    } else if !current.is_empty() {
        current.to_string()
    } else if !configured.is_empty() {
        configured.to_string()
    } else if provider_is_ready {
        crate::models::filter_enabled(listed.to_vec(), config.models_enabled())
            .into_iter()
            .map(|model| model.id)
            .find(|id| !id.trim().is_empty())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let offered = |id: &str| listed.iter().any(|model| model.id == id);
    let model_id = if preferred.is_empty() {
        String::new()
    } else if !provider_is_ready {
        // An unready provider has no trustworthy list; startup keeps the
        // configured/current model and lets the auth path answer.
        preferred.clone()
    } else if listed.is_empty() {
        // Same provider with no catalog keeps the session model; a different
        // provider that offers nothing leaves the session with no model.
        if provider_name == old_provider {
            preferred.clone()
        } else {
            String::new()
        }
    } else if offered(&preferred) {
        preferred.clone()
    } else if !configured.is_empty() && preferred != configured && offered(configured) {
        configured.to_string()
    } else {
        String::new()
    };
    let notice = if model_id.is_empty() {
        let reason = if !preferred.is_empty() {
            format!("`{provider_name}` does not offer the current model `{preferred}`")
        } else {
            format!("no model is available for `{provider_name}`")
        };
        Some(format!(
            "No model is active: {reason}. Use /login to sign in, or /model to choose one."
        ))
    } else {
        None
    };
    (model_id, notice)
}

/// The agent config for the resolved model and registry.
#[allow(clippy::too_many_arguments)]
pub(super) fn agent_config_for(
    config: &Config,
    provider_name: &str,
    model_id: &str,
    context_window: u32,
    image_policy: lca_tools::ImagePolicy,
    registry: &Arc<ExtensionRegistry>,
    completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>>,
    cwd: &Path,
    flags: &crate::CliFlags,
    trusted: bool,
    delegate_policy: lca_tools::DelegatePolicy,
) -> Result<AgentConfig, String> {
    // gh #271: advertise what the run offers, from the same resolution the
    // request's declaration uses (never a second filter).
    let effective = crate::prompt::effective_tools(registry);
    let names: Vec<&str> = effective.iter().map(String::as_str).collect();
    let system_prompt =
        crate::prompt::agent_system_prompt_for(cwd, model_id, flags, trusted, &names)?;
    Ok(AgentConfig {
        provider: provider_name.to_string(),
        model: model_id.to_string(),
        image_policy,
        retry_limit: config.provider_retry_limit() as u32,
        retry_base_delay: std::time::Duration::from_millis(config.provider_retry_base_delay_ms()),
        retry_max_delay: std::time::Duration::from_millis(config.provider_retry_max_delay_ms()),
        max_iterations: config.tool_max_iterations() as u32,
        extensions: registry.clone(),
        steering_mode: lca_protocol::QueueMode::parse(config.queue_steering_mode())
            .unwrap_or_default(),
        compaction_threshold: config.compaction_threshold(),
        compaction_enabled: config.compaction_enabled(),
        compaction_reserve_tokens: config.compaction_reserve_tokens(),
        compaction_keep_recent_tokens: config.compaction_keep_recent_tokens(),
        model_context_window: context_window,
        completion_backend,
        system_prompt,
        // Gh #198: the map a pre-turn hook's level is budgeted from. The rule
        // itself stays in `lca-config` (this crate owns it); `lca-core` only
        // asks.
        thinking_budget_for: {
            let budgets = std::sync::Arc::new(config.thinking_budgets().clone());
            Some(std::sync::Arc::new(move |level: &str| {
                lca_config::budget_for_level_in(&budgets, Some(level))
            })
                as std::sync::Arc<dyn Fn(&str) -> Option<u64> + Send + Sync>)
        },
        delegate_policy,
        skills_roots: crate::skills_roots(cwd, flags, trusted),
        // Gh #217: the startup prompt sources, re-scanned every turn
        // for unified-diff updates (empty with `-nc`; the trust rule
        // matches the prompt build above).
        instruction_sources: crate::prompt::context_sources(
            &crate::data_dir(),
            cwd,
            trusted,
            flags.no_context_files,
        ),
        instruction_baseline: Default::default(),
        skills_inject_matched: config.skills_inject_matched(),
        edit_requires_read: config.tool_edit_requires_read(),
        auto_resize_images: config.images_auto_resize(),
        ..AgentConfig::default()
    })
}

#[cfg(test)]
#[path = "cells_tests.rs"]
mod cells_tests;
