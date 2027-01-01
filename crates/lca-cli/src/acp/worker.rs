//! The ACP session worker: owns `lca_sdk::Session` values on one thread and
//! runs one turn at a time, streaming `session/update` lines straight to the
//! shared stdout writer.
//!
//! The SDK turn future is not `Send`, so the worker drives it on its own
//! thread using the main runtime's handle. The protocol loop stays free to read
//! stdin (cancel flags, permission answers) while a turn runs, because
//! cancellation is a shared `CancelFlag` and permission asks register in a
//! shared table the loop resolves.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::time::Instant;

use lca_core::{TurnOutcome, TurnStatus};
use lca_permissions::{Decision, GrantStore};
use lca_protocol::StopReason;
use lca_tools::CancelFlag;

use super::permission::{BridgePrompt, PermissionBridge};
use super::turn_writer::TurnWriter;
use super::{Event, Out, lock};

/// What one session's `session/new` or `session/resume` needs from the CLI.
pub(crate) struct SessionOptions {
    /// The data home (`~/.lca`).
    pub(crate) data_dir: PathBuf,
    /// CLI flags riding the flag layer and run-scoped switches.
    pub(crate) flags: crate::CliFlags,
    /// `--model` pattern, when given.
    pub(crate) model_override: Option<String>,
    /// `--yolo`.
    pub(crate) yolo: bool,
    /// `--allow-host` patterns for this run only.
    pub(crate) allow_host: Vec<String>,
}

/// Main → worker commands. Replies for session creation/resume use a plain
/// channel; prompt completion rides the ordered event channel.
pub(crate) enum WorkerCmd {
    New {
        cwd: PathBuf,
        options: Arc<SessionOptions>,
        bridge: Arc<PermissionBridge>,
        reply: std::sync::mpsc::Sender<Result<String, String>>,
    },
    Resume {
        id: String,
        cwd: PathBuf,
        options: Arc<SessionOptions>,
        bridge: Arc<PermissionBridge>,
        reply: std::sync::mpsc::Sender<Result<String, String>>,
    },
    Prompt {
        session_id: String,
        input: String,
        cancel: CancelFlag,
    },
}

/// The session the worker holds for one ACP id.
struct OpenedSession {
    session: lca_sdk::Session,
    bridge: Arc<PermissionBridge>,
    grants: Arc<Mutex<GrantStore>>,
    store: lca_session::SessionStore,
    session_handle: lca_session::Session,
    endpoint_host: Option<String>,
    yolo: bool,
    _temp: crate::SessionTempGuard,
    mcp: Arc<lca_mcp::manager::McpManager>,
    _cwd: PathBuf,
}

/// The session worker's command channel and the signal its thread dropped.
pub(crate) struct WorkerHandle {
    pub(crate) commands: std::sync::mpsc::Sender<WorkerCmd>,
    pub(crate) finished: std::sync::mpsc::Receiver<()>,
}

/// Start the session worker thread with its own current-thread runtime.
pub(crate) fn spawn(
    events: std::sync::mpsc::Sender<Event>,
    out: Arc<Out>,
) -> Result<WorkerHandle, String> {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    let (finished_tx, finished_rx) = std::sync::mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("lca-acp-session".to_string())
        .spawn(move || {
            worker_loop(cmd_rx, events, out);
            drop(finished_tx);
        })
        .map_err(|err| format!("cannot start the ACP session worker: {err}"))?;
    Ok(WorkerHandle {
        commands: cmd_tx,
        finished: finished_rx,
    })
}

fn worker_loop(
    cmd_rx: std::sync::mpsc::Receiver<WorkerCmd>,
    events_tx: std::sync::mpsc::Sender<Event>,
    out: Arc<Out>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("error: cannot start the ACP session runtime: {err}");
            return;
        }
    };
    let mut sessions: Vec<(String, OpenedSession)> = Vec::new();
    while let Ok(command) = cmd_rx.recv() {
        match command {
            WorkerCmd::New {
                cwd,
                options,
                bridge,
                reply,
            } => {
                let result = match open_session(&cwd, None, &options, bridge.clone()) {
                    Ok(opened) => {
                        let id = opened.session.id().to_string();
                        sessions.retain(|(existing, _)| existing != &id);
                        sessions.push((id.clone(), opened));
                        Ok(id)
                    }
                    Err(err) => {
                        bridge.close();
                        Err(err)
                    }
                };
                let _ = reply.send(result);
            }
            WorkerCmd::Resume {
                id,
                cwd,
                options,
                bridge,
                reply,
            } => {
                let result = match open_session(&cwd, Some(&id), &options, bridge.clone()) {
                    Ok(opened) => {
                        let resumed = opened.session.id().to_string();
                        sessions.retain(|(existing, _)| existing != &resumed);
                        sessions.push((resumed.clone(), opened));
                        Ok(resumed)
                    }
                    Err(err) => {
                        bridge.close();
                        Err(err)
                    }
                };
                let _ = reply.send(result);
            }
            WorkerCmd::Prompt {
                session_id,
                input,
                cancel,
            } => {
                let result = sessions
                    .iter()
                    .find(|(id, _)| id == &session_id)
                    .map(|(_, entry)| {
                        runtime.block_on(run_turn(entry, &session_id, &input, &cancel, &out))
                    });
                let (outcome, error) = result.unwrap_or_else(|| {
                    (
                        TurnOutcome {
                            status: TurnStatus::Error,
                            stop_reason: StopReason::Error,
                            usage: Default::default(),
                            error: Some(format!("session `{session_id}` is not open")),
                            error_class: Some("internal".to_string()),
                        },
                        None,
                    )
                });
                let _ = events_tx.send(Event::Done {
                    session_id,
                    outcome,
                    error,
                });
            }
        }
    }
}

/// Run one turn, writing every mapped update to stdout before returning.
async fn run_turn(
    entry: &OpenedSession,
    session_id: &str,
    input: &str,
    cancel: &CancelFlag,
    out: &Arc<Out>,
) -> (TurnOutcome, Option<String>) {
    let still_connecting = entry.mcp.wait_for_startup();
    if !still_connecting.is_empty() {
        eprintln!(
            "{} still connecting; their tools appear once they land",
            still_connecting.join(", ")
        );
    }
    if cancel.is_cancelled() {
        return (
            TurnOutcome {
                status: TurnStatus::Ok,
                stop_reason: StopReason::Cancelled,
                usage: Default::default(),
                error: None,
                error_class: None,
            },
            None,
        );
    }
    let mut _lease = None;
    if let Some(host) = entry.endpoint_host.as_deref() {
        let mut prompt = BridgePrompt::new(entry.bridge.clone(), entry.yolo);
        match crate::net_consent::endpoint_consent(
            host,
            &entry.grants,
            entry._cwd.as_path(),
            &mut prompt,
            &entry.store,
            &entry.session_handle,
        ) {
            crate::net_consent::EndpointConsent::Denied => {
                return (
                    TurnOutcome {
                        status: TurnStatus::Error,
                        stop_reason: StopReason::Error,
                        usage: Default::default(),
                        error: Some(crate::net_consent::denied_message(host)),
                        error_class: Some("permission".to_string()),
                    },
                    None,
                );
            }
            crate::net_consent::EndpointConsent::AllowedOnce => {
                _lease =
                    lca_permissions::HostLease::open(&entry.grants, entry._cwd.as_path(), host)
                        .ok();
            }
            crate::net_consent::EndpointConsent::Granted
            | crate::net_consent::EndpointConsent::Allowed => {}
        }
    }
    let writer = Arc::new(Mutex::new(TurnWriter::new(
        entry.session.subscribe(),
        session_id.to_string(),
        out.clone(),
    )));
    entry.bridge.set_turn(Some(writer.clone()));
    let mut wake = entry.session.subscribe();
    let mut wake_open = true;
    let outcome = {
        let send = entry.session.send_with_cancel(input, cancel);
        tokio::pin!(send);
        loop {
            let due = lock(&writer).next_flush();
            let sleep = async {
                match due {
                    Some(at) => {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                biased;
                woke = wake.recv(), if wake_open => {
                    match woke {
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            wake_open = false;
                        }
                    }
                    lock(&writer).drain();
                }
                () = sleep => {
                    lock(&writer).flush_due(Instant::now());
                }
                finished = &mut send => break finished,
            }
        }
    };
    // `send` returns after the turn's own TurnEnded event is queued; drain any
    // buffered events so the terminal update never arrives before the text or
    // tool result that preceded it.
    lock(&writer).drain();
    entry.bridge.set_turn(None);
    let error = lock(&writer).error();
    (outcome, error)
}

/// Build one SDK session rooted at `cwd`, wiring config, provider, extension
/// registry, permission bridge and the per-session temp directory.
fn open_session(
    cwd: &Path,
    resume_id: Option<&str>,
    options: &SessionOptions,
    bridge: Arc<PermissionBridge>,
) -> Result<OpenedSession, String> {
    if !cwd.is_absolute() {
        return Err(format!("cwd must be an absolute path: {}", cwd.display()));
    }
    if !cwd.is_dir() {
        return Err(format!("cwd is not a directory: {}", cwd.display()));
    }
    let data = options.data_dir.clone();
    let grants_path = data.join("grants.json");
    let mut grants = GrantStore::open(&grants_path)
        .map_err(|err| format!("cannot open the grant store: {err}"))?;
    let trust_default = crate::trust_default_fallback();
    crate::apply_startup_trust(&mut grants, cwd, &options.flags, &trust_default);
    for host in &options.allow_host {
        grants
            .attach_session_net_pattern(cwd, host)
            .map_err(|err| format!("cannot allow host `{host}`: {err}"))?;
    }
    let config = crate::load_config_flags(cwd, &grants, true, options.yolo, &options.flags)
        .map_err(|err| format!("cannot load config: {err}"))?;
    let yolo = options.yolo || config.permissions_mode() == Some("yolo");
    let _ = crate::apply_permission_mode(&config, &mut grants);
    let grants = Arc::new(Mutex::new(grants));

    let temp_id = format!(
        "acp-{}-{}",
        lca_protocol::instance_id(),
        lca_session::now_ms()
    );
    let temp_path = crate::ensure_session_temp(&data, &temp_id)
        .map_err(|err| format!("cannot create a session temp directory: {err}"))?;
    let temp_guard = crate::SessionTempGuard(temp_path.clone());

    let shared_prompt = lca_permissions::SharedPrompt::default();
    let prompt_adapter: Arc<Mutex<dyn lca_permissions::PermissionPrompt>> =
        Arc::new(Mutex::new(BridgePrompt::new(bridge.clone(), yolo)));
    shared_prompt.set(prompt_adapter);
    let shared_dialogs = lca_permissions::SharedDialogs::default();
    let shared_ui = lca_protocol::ui::SharedUiHost::default();
    let stats: lca_ext_native::StatsSource = Arc::new(String::new);
    let (registry, mcp, warnings) = crate::registry::assemble(
        cwd,
        &config,
        shared_prompt,
        shared_dialogs,
        shared_ui,
        &grants,
        stats,
        &temp_path,
        &options.flags,
        None,
        &std::collections::BTreeMap::new(),
    );
    for warning in warnings {
        eprintln!("{warning}");
    }
    for warning in crate::invoke::apply_tool_selection(&registry, &options.flags) {
        eprintln!("{warning}");
    }

    let provider_name = config.provider().to_string();
    let endpoint_host = if crate::secrets::provider_ready(&provider_name, &data) {
        crate::net_consent::env_configured_host(&data, &provider_name, Some(&registry))
    } else {
        None
    };
    let handle = registry
        .provider(&provider_name)
        .ok_or_else(|| crate::no_model_message(&provider_name))?;
    let provider: Arc<dyn lca_provider::Provider> =
        Arc::new(lca_core::ExtensionProvider::new(handle.clone()));
    let model = resolve_model(&provider, &config, &provider_name, options)?;
    let session = match resume_id {
        Some(id) => lca_sdk::Session::resume(cwd, &data, id, provider.clone(), model.clone())
            .map_err(|err| format!("cannot resume session `{id}`: {err}"))?,
        None => lca_sdk::Session::create(cwd, &data, provider.clone(), model.clone())
            .map_err(|err| format!("cannot create a session: {err}"))?,
    };
    bridge.set_session_id(session.id());
    let store = lca_session::SessionStore::new(data.clone());
    let session_handle = store
        .session(cwd, session.id())
        .map_err(|err| format!("cannot reopen the new session: {err}"))?;

    let models = provider.list_models();
    let model_info = models.iter().find(|entry| entry.id == model);
    let model_context_window = model_info.map(|entry| entry.context_window).unwrap_or(0);
    let image_policy = crate::models::image_policy_for(&models, &model);
    let trusted_now = crate::lock(&grants).is_trusted_here(cwd);
    let system_prompt = {
        let effective = crate::prompt::effective_tools(&registry);
        let names: Vec<&str> = effective.iter().map(String::as_str).collect();
        crate::prompt::agent_system_prompt_for(cwd, &model, &options.flags, trusted_now, &names)
            .map_err(|err| format!("cannot build the system prompt: {err}"))?
    };
    let skills_roots = crate::skills_roots(cwd, &options.flags, trusted_now);
    let instruction_sources =
        crate::prompt::context_sources(&data, cwd, trusted_now, options.flags.no_context_files);
    let reasoning_effort =
        config.switch_thinking(config.thinking().map(str::to_string).as_deref(), &model);
    let thinking_budget = config.budget_for_level(reasoning_effort.as_deref());
    let delegate_policy =
        crate::run_policy::delegate_policy(&options.flags, yolo, &config, &options.allow_host);
    let max_iterations = config.tool_max_iterations() as u32;
    let retry_limit = config.provider_retry_limit() as u32;
    let retry_base_delay = Duration::from_millis(config.provider_retry_base_delay_ms());
    let retry_max_delay = Duration::from_millis(config.provider_retry_max_delay_ms());
    let compaction_threshold = config.compaction_threshold();
    let compaction_enabled = config.compaction_enabled();
    let compaction_reserve_tokens = config.compaction_reserve_tokens();
    let compaction_keep_recent_tokens = config.compaction_keep_recent_tokens();
    let edit_requires_read = config.tool_edit_requires_read();
    let auto_resize_images = config.images_auto_resize();
    let steering_mode =
        lca_protocol::QueueMode::parse(config.queue_steering_mode()).unwrap_or_default();
    let skills_inject_matched = config.skills_inject_matched();

    let prompt_bridge = bridge.clone();
    let session = session
        .with_grants(grants.clone())
        .with_extensions(Arc::new(registry))
        .with_permission_prompt(move |display| {
            if yolo {
                Decision::Always
            } else {
                prompt_bridge.ask(&display, false)
            }
        })
        .with_agent_config(move |cfg| {
            cfg.provider = provider_name;
            cfg.model = model;
            cfg.model_context_window = model_context_window;
            cfg.image_policy = image_policy;
            cfg.max_iterations = max_iterations;
            cfg.retry_limit = retry_limit;
            cfg.retry_base_delay = retry_base_delay;
            cfg.retry_max_delay = retry_max_delay;
            cfg.compaction_threshold = compaction_threshold;
            cfg.compaction_enabled = compaction_enabled;
            cfg.compaction_reserve_tokens = compaction_reserve_tokens;
            cfg.compaction_keep_recent_tokens = compaction_keep_recent_tokens;
            cfg.system_prompt = system_prompt;
            cfg.skills_roots = skills_roots;
            cfg.skills_inject_matched = skills_inject_matched;
            cfg.edit_requires_read = edit_requires_read;
            cfg.auto_resize_images = auto_resize_images;
            cfg.data_dir = data;
            cfg.delegate_policy = delegate_policy;
            cfg.reasoning_effort = reasoning_effort;
            cfg.thinking_budget = thinking_budget;
            cfg.steering_mode = steering_mode;
            cfg.instruction_sources = instruction_sources;
        });
    Ok(OpenedSession {
        session,
        bridge,
        grants,
        store,
        session_handle,
        endpoint_host,
        yolo,
        _temp: temp_guard,
        mcp,
        _cwd: cwd.to_path_buf(),
    })
}

fn resolve_model(
    provider: &Arc<dyn lca_provider::Provider>,
    config: &lca_config::Config,
    provider_name: &str,
    options: &SessionOptions,
) -> Result<String, String> {
    if let Some(pattern) = options.model_override.as_deref() {
        let mut candidates = provider.list_models();
        if let Some(scope) = options.flags.provider.as_deref() {
            candidates.retain(|model| crate::models::in_provider(model, scope, provider_name));
            if candidates.is_empty() {
                return Err(format!(
                    "unknown provider `{scope}`; use --list-models to see available models"
                ));
            }
        }
        return crate::models::resolve_pattern(pattern, &candidates)
            .map(|resolved| resolved.id)
            .map_err(|err| err.to_string());
    }
    let configured = config.model().unwrap_or_default();
    if !configured.is_empty() {
        return Ok(configured.to_string());
    }
    Ok(
        crate::models::filter_enabled(provider.list_models(), config.models_enabled())
            .into_iter()
            .map(|model| model.id)
            .find(|id| !id.is_empty())
            .unwrap_or_else(|| provider_name.to_string()),
    )
}
