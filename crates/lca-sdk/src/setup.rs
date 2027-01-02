//! Host setup without `lca-cli` (gh #690): configuration, trust, the system
//! prompt, skills, the tool executor and the compaction/nested completion
//! backends the embedding SDK's host needs.
//!
//! The native headless mode and this module build the same agent configuration
//! from the same merged [`Config`]; a comparison test in `lca-cli` pins the
//! two field by field. Loading is separate from opening because extensions
//! load between them and need the grants first.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_config::{Config, LoadInput, MergeSource};
use lca_core::ext_provider::{BackendSlot, ProviderBackend};
use lca_core::{AgentConfig, ExtensionRegistry};
use lca_permissions::{Action, GrantStore, PermissionMode};
use lca_protocol::{FORMAT_VERSION, ModelInfo, PermissionDecision, Record};
use lca_provider::Provider;
use lca_session::SessionStore;
use lca_tools::ToolExecutor;

use crate::{Error, Session};

/// Everything a host supplies to [`HostState::load`] before opening a session.
#[derive(Debug, Clone)]
pub struct HostSetup {
    /// The working directory the session runs in.
    pub cwd: PathBuf,
    /// The data home (`<data>/config.toml`, `<data>/grants.json`, sessions).
    pub data_dir: PathBuf,
    /// Host-level configuration flags, the loudest config layer.
    pub config: BTreeMap<String, String>,
    /// Trust the workspace for this session only.
    pub trust_workspace: bool,
    /// Host names granted for this session only, recorded as `once`.
    pub allow_hosts: Vec<String>,
    /// The platform name the identity preamble names.
    pub platform: String,
}

/// The session record to open.
pub enum OpenRecord {
    /// A fresh pending session: no folder lands until the first prompt.
    New,
    /// An existing session by id.
    Resume(String),
}

/// The loaded host state shared between setup and every opened session.
pub struct HostState {
    /// The merged configuration (flags, user file, trusted project file).
    pub config: Config,
    /// Standing grants and this session's trust.
    pub grants: Arc<Mutex<GrantStore>>,
    /// The append-only session store.
    pub store: Arc<SessionStore>,
    /// The compaction completion backend, installed when a session opens.
    pub completion: BackendSlot,
    cwd: PathBuf,
    data_dir: PathBuf,
    allow_hosts: Vec<String>,
    platform: String,
    net_error: Option<String>,
}

/// The configuration-derived fields of [`AgentConfig`] (gh #690): the same
/// values the headless runner's `wire` fills from the same merged config and
/// model list.
pub fn agent_config(config: &Config, models: &[ModelInfo], model: &str) -> AgentConfig {
    let model_context_window = models
        .iter()
        .find(|info| info.id == model)
        .map(|info| info.context_window)
        .unwrap_or(0);
    let reasoning_effort =
        config.switch_thinking(config.thinking().map(str::to_string).as_deref(), model);
    let thinking_budget = config.budget_for_level(reasoning_effort.as_deref());
    AgentConfig {
        image_policy: lca_tools::ImagePolicy::for_model(models, model),
        retry_limit: config.provider_retry_limit() as u32,
        retry_base_delay: Duration::from_millis(config.provider_retry_base_delay_ms()),
        retry_max_delay: Duration::from_millis(config.provider_retry_max_delay_ms()),
        max_iterations: config.tool_max_iterations() as u32,
        steering_mode: lca_protocol::QueueMode::parse(config.queue_steering_mode())
            .unwrap_or_default(),
        compaction_threshold: config.compaction_threshold(),
        compaction_enabled: config.compaction_enabled(),
        compaction_reserve_tokens: config.compaction_reserve_tokens(),
        compaction_keep_recent_tokens: config.compaction_keep_recent_tokens(),
        model_context_window,
        skills_inject_matched: config.skills_inject_matched(),
        edit_requires_read: config.tool_edit_requires_read(),
        auto_resize_images: config.images_auto_resize(),
        reasoning_effort,
        thinking_budget,
        ..AgentConfig::default()
    }
}

impl HostState {
    /// Open the grant store, apply trust and allow-host patterns, and merge the
    /// host configuration. Opening a session writes nothing; the allow-host
    /// `permission` records are appended by its first turn.
    ///
    /// # Errors
    ///
    /// Returns the grant store's or the configuration loader's error text.
    pub fn load(setup: HostSetup) -> Result<HostState, Error> {
        let store = Arc::new(SessionStore::new(setup.data_dir.clone()));
        let mut grants = GrantStore::open(&setup.data_dir.join("grants.json"))
            .map_err(|err| Error::Start(err.to_string()))?;
        if setup.trust_workspace {
            grants.trust_for_session(&setup.cwd);
        }
        // The table's "bad pattern is an error of open": load keeps the first
        // failure and open refuses before anything is written.
        let mut net_error = None;
        for host in &setup.allow_hosts {
            if let Err(err) = grants.attach_session_net_pattern(&setup.cwd, host)
                && net_error.is_none()
            {
                net_error = Some(err.to_string());
            }
        }
        let trusted = grants.is_trusted_here(&setup.cwd);
        let user_file = setup.data_dir.join("config.toml");
        let project_file = setup.cwd.join(".lca").join("config.toml");
        let config = Config::load(&LoadInput {
            flags: setup.config,
            env: BTreeMap::new(),
            project_file: (trusted && project_file.is_file()).then_some(project_file),
            trusted,
            user_file: user_file.is_file().then_some(user_file),
            headless: true,
        })
        .map_err(|err| Error::Start(err.to_string()))?;
        // ADR-0042's one mapping; no shell reading is set on the web target
        // (gh #756), so commands are read as POSIX.
        let mode = config
            .permissions_mode()
            .and_then(PermissionMode::parse)
            .unwrap_or_default();
        grants.set_permission_mode(mode);
        Ok(HostState {
            config,
            grants: Arc::new(Mutex::new(grants)),
            store,
            completion: BackendSlot::new(),
            cwd: setup.cwd,
            data_dir: setup.data_dir,
            allow_hosts: setup.allow_hosts,
            platform: setup.platform,
            net_error,
        })
    }

    /// Open or resume a session with the host's registry and provider.
    ///
    /// # Errors
    ///
    /// Returns a bad allow-host pattern, the session store's resume error, or
    /// a prompt-file read error.
    pub fn open(
        self,
        record: OpenRecord,
        provider: Arc<dyn Provider>,
        model: &str,
        registry: ExtensionRegistry,
    ) -> Result<Session, Error> {
        if let Some(err) = self.net_error {
            return Err(Error::Start(err));
        }
        let resumes = matches!(record, OpenRecord::Resume(_));
        let session = match record {
            OpenRecord::New => self
                .store
                .new_pending(&self.cwd, lca_session::DEFAULT_TITLE),
            OpenRecord::Resume(id) => self
                .store
                .session(&self.cwd, &id)
                .map_err(|err| Error::Start(err.to_string()))?,
        };
        let loaded_truncated = resumes
            && self
                .store
                .read(&session)
                .map(|read| read.truncated)
                .unwrap_or(false);
        let models = provider.list_models();
        let model_id = if !model.is_empty() {
            model.to_string()
        } else if let Some(configured) = self.config.model() {
            configured.to_string()
        } else if let Some(first) = models.first() {
            first.id.clone()
        } else {
            provider.name().to_string()
        };
        let (trusted, disabled) = {
            let grants = self
                .grants
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (
                grants.is_trusted_here(&self.cwd),
                grants.disabled_extensions(&self.cwd),
            )
        };
        let registry = registry;
        for name in registry.registered_names() {
            let enabled = {
                let grants = self
                    .grants
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                grants.extension_enabled(&self.cwd, &name).unwrap_or(true)
            };
            if !enabled {
                registry.set_enabled(&name, false);
            }
        }
        let skills = lca_tools::skills::SkillsRoots {
            project: self.cwd.clone(),
            project_trusted: trusted,
            user: self.data_dir.join("skills"),
            extensions: self.data_dir.join("extensions"),
            disabled,
            extra: Vec::new(),
            resource_selection: BTreeMap::new(),
        };
        let effective = lca_core::prompt::effective_tools(&registry);
        let names: Vec<&str> = effective.iter().map(String::as_str).collect();
        let system_prompt = lca_core::prompt::system_prompt(&lca_core::prompt::PromptOptions {
            data_dir: &self.data_dir,
            cwd: &self.cwd,
            model: &model_id,
            platform: &self.platform,
            trusted,
            no_context_files: false,
            system_file: None,
            append_file: None,
            skills: &skills,
            tools: &names,
            mcp_servers: None,
        })
        .map_err(Error::Start)?;
        let instruction_sources =
            lca_core::prompt::context_sources(&self.data_dir, &self.cwd, trusted, false);
        let timeout = if self.config.source_of("tool.timeout_seconds") != MergeSource::Default {
            Duration::from_secs(self.config.tool_timeout_seconds())
        } else {
            Duration::from_secs(crate::TOOL_TIMEOUT_SECS)
        };
        let tools = ToolExecutor::new(
            lca_tools::default_ops(),
            self.cwd.clone(),
            self.cwd.clone(),
            self.config.tool_result_limit_bytes() as usize,
            Some(timeout),
        );
        let model_context_window = models
            .iter()
            .find(|info| info.id == model_id)
            .map(|info| info.context_window)
            .unwrap_or(0);
        let model_max_output = models
            .iter()
            .find(|info| info.id == model_id)
            .map(|info| info.max_tokens)
            .unwrap_or(0);
        let backend = Arc::new(ProviderBackend::new(
            provider.clone(),
            model_id.clone(),
            session.id().to_string(),
        ));
        backend.set_summarization_budget(lca_core::ext_provider::summarization_budget(
            self.config.compaction_threshold(),
            self.config.compaction_reserve_tokens(),
            model_context_window,
            model_max_output,
        ));
        backend.set_summarization_ceiling(model_max_output);
        self.completion.install(backend);
        let mut config = agent_config(&self.config, &models, &model_id);
        config.provider = provider.name().to_string();
        config.model = model_id;
        config.extensions = Arc::new(registry);
        config.system_prompt = system_prompt;
        config.skills_roots = skills;
        config.instruction_sources = instruction_sources;
        config.data_dir = self.data_dir.clone();
        config.completion_backend = Some(Arc::new(self.completion.clone()));
        let pending = self
            .allow_hosts
            .iter()
            .map(|host| {
                let action = Action::Net {
                    host: host.clone(),
                    public_site: false,
                };
                Record::Permission {
                    v: FORMAT_VERSION,
                    ts: lca_session::now_ms(),
                    id: lca_session::new_record_id(),
                    parent: None,
                    action: action.display(),
                    decision: PermissionDecision::Once,
                    pattern: None,
                }
            })
            .collect();
        Ok(Session::from_host(
            self.store,
            session,
            provider,
            self.grants,
            config,
            tools,
            loaded_truncated,
            pending,
        ))
    }
}

/// Install the per-turn nested-completion backend on a host-built session's
/// agent (gh #690).
pub(crate) fn attach_nested_backend(
    agent: &mut lca_core::Agent<'_>,
    provider: &Arc<dyn Provider>,
    model: &str,
    session_id: &str,
) {
    let backend = Arc::new(ProviderBackend::new(
        provider.clone(),
        model.to_string(),
        session_id.to_string(),
    ));
    agent.set_nested_backend(backend);
}
