//! The embedding API for host applications (SRDD's Embedding SDK: a
//! session handle, an event stream, and an input channel - a host
//! creates a session, subscribes to events, and sends input).
//!
//! The native half ships here. The same API's WASM build and the
//! JavaScript module around it are in development (gh #681) and not
//! released.
//!
//! Hosts hand in a provider directly - instantiate a provider
//! extension with `lca-ext-host` and wrap it in
//! `lca_core::ExtensionProvider`, or pass any `lca_provider::Provider`
//! implementation. The agent loop, the append-only session log, and
//! the built-in tools come from the core. An action that would need a
//! human's approval is denied (the headless rule, `docs/headless.md`);
//! standing grants already written to the data directory's grant store
//! still apply. Turns run one at a time per session: `send` waits for
//! its turn, and the next `send` queues on the same lock.
//!
//! Two rules keep that serialization honest (gh #563):
//!
//! 1. **The turn-exclusive state lives inside the gate.** [`Session`] has one
//!    `turn` mutex, and it holds the [`ToolExecutor`] rather than guarding an
//!    empty `()` beside a second mutex for the executor. The executor is
//!    touched only by the turn that owns the gate, so a second lock nested a
//!    second async guard across `.await` for nothing - and the type now says
//!    "one turn owns the executor" without a comment.
//! 2. **A per-turn flag is re-armed after the gate is held, never before.**
//!    [`Session::send`] used to replace the session's cancel flag before it
//!    reached the gate, so a `send` waiting its turn swapped the flag out from
//!    under the turn that was running: [`Session::cancel`] then stopped the
//!    queued call and the live turn ran on unstoppable. The flag is now
//!    re-armed inside `run`, once the gate is held, and only when the caller
//!    did not hand one in (`send_with_cancel` owns its flag, gh #309).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use lca_core::{Agent, TurnSink};
use lca_permissions::{Decision, GrantStore, PermissionPrompt};
use lca_session::SessionStore;
use lca_tools::{CancelFlag, ToolExecutor, ToolOps};

pub use lca_core::{AgentConfig, ExtensionProvider, ExtensionRegistry};
pub use lca_core::{TurnEvent, TurnOutcome};

/// Events buffered per subscriber before late ones start dropping
/// (a host that stops reading must not stall the turn).
const EVENT_CAPACITY: usize = 256;
/// The built-in tools' result cap and timeout: the documented
/// defaults from `docs/configuration.md`.
const TOOL_RESULT_LIMIT: usize = 65_536;
const TOOL_TIMEOUT_SECS: u64 = 120;

pub mod setup;

/// The host's approval callback (gh #14): the action verbatim as the
/// TUI modal would show it in, the host's verdict out - once, always,
/// deny, or [`Decision::PublicSites`] (gh #777), the same vocabulary the
/// grant store persists.
///
/// `Decision::PublicSites` counts only when the action is an extension's
/// request to a public website; on any other question the permission layer
/// treats it as a denial and stores nothing.
pub type PermissionCallback = Arc<dyn Fn(String) -> Decision + Send + Sync>;

/// One embedding session: handle, stream, and input in one value.
///
/// Without [`Session::with_permission_prompt`], an action that would
/// need a human's approval is declined and recorded (deny-by-default,
/// NFR-13) - the headless rule, `docs/headless.md`.
pub struct Session {
    /// Where the append-only log and the grant store live.
    store: Arc<SessionStore>,
    /// The session handle (its id is the host's resume key).
    session: lca_session::Session,
    /// The provider this session talks through.
    provider: Arc<dyn lca_provider::Provider>,
    /// Standing grants, shared with every capability engine; the store is
    /// locked per authorize call, never for a whole turn.
    grants: Arc<std::sync::Mutex<GrantStore>>,
    /// The host's approval callback, when one is registered
    /// ([`Session::with_permission_prompt`]).
    approval: Option<PermissionCallback>,
    /// Ordered observer called before the broadcast (gh #690), so a long reply
    /// cannot lose events no subscriber drains.
    observer: Option<Arc<EventObserver>>,
    /// Whether the resumed history carried a truncation warning (gh #690).
    loaded_truncated: bool,
    /// Host-supplied permission records appended by the first turn (gh #690).
    pending_records: std::sync::Mutex<Vec<lca_protocol::Record>>,
    /// Whether this session was built through [`setup::HostState`] and so
    /// installs the per-turn nested-completion backend (gh #690).
    host_built: bool,
    /// Serializes turns **and** owns the tool executor (gh #563).
    ///
    /// One mutex, not two: the executor is touched only inside the turn it
    /// serializes, so a second lock around it bought nothing and nested two
    /// async guards across `.await` points. The type now carries the invariant
    /// - one turn owns the executor - and there is exactly one acquisition.
    ///
    /// The executor is built once (gh #310): its `ReadTracker` and
    /// loaded-instruction dedup are per session, not per turn, so
    /// `edit_requires_read` and "inject a subfolder AGENTS.md once" mean what
    /// they say across a conversation. A per-turn executor wiped both.
    turn: tokio::sync::Mutex<ToolExecutor>,
    /// The agent configuration, owned by the session (gh #310). Its `Arc`
    /// fields - `sent_stable`, `instruction_baseline`, `skills_cache`,
    /// `steer`, `extensions` - are the cross-turn state FR-CACHE-6's
    /// divergence check depends on; rebuilding it per turn reset them all.
    config: std::sync::Mutex<AgentConfig>,
    /// The session's turn state (gh #309, gh #622): which flag [`Session::cancel`]
    /// reaches, and what a cancel that arrives between turns means.
    ///
    /// One state machine, not two cells: the shipped split - a `turn` mutex for
    /// serialization and a separate `cancel: Mutex<CancelFlag>` - let a cancel
    /// name a turn that was not the caller's (the flag was re-armed for `send` but
    /// never for `send_with_cancel`, so `cancel()` cancelled a dead flag) and let
    /// a cancel that raced a `send` be overwritten before it was read.
    state: std::sync::Mutex<TurnState>,
    /// The event stream's fan-out point.
    events: tokio::sync::broadcast::Sender<TurnEvent>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The provider, the tool executor, and the config are trait objects or
        // holders with no `Debug` of their own; identity and a live-turn flag
        // are what a log line needs.
        f.debug_struct("Session")
            .field("id", &self.session.id())
            .field("provider", &self.provider.name())
            .finish_non_exhaustive()
    }
}

/// The session's turn state (gh #622).
///
/// `Idle` carries the cancel that arrived with no turn inside the gate: the next
/// `send` starts with it, which is how "cancel the send I just started" survives
/// the window before that send takes the gate. `Running` carries the flag the
/// running turn is actually reading.
enum TurnState {
    /// No turn is inside the gate.
    Idle {
        /// A cancel that arrived while idle, already cancelled.
        staged: Option<CancelFlag>,
    },
    /// A turn holds the gate; `cancel` reaches this flag.
    Running {
        /// The flag the turn is reading.
        active: CancelFlag,
    },
}

/// Why a session could not start.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The session log or the grant store refused the operation.
    #[error("cannot start the session: {0}")]
    Start(String),
    /// The session could not be closed.
    #[error("cannot close the session: {0}")]
    Close(String),
}

/// The prompt policy when no host callback is registered: deny what
/// would ask a human, exactly like headless mode (deny-by-default).
struct DenyAll;

/// The host's approval callback as a [`PermissionPrompt`] (gh #14):
/// the action's display text - verbatim what the TUI modal would show -
/// goes in, the host's verdict comes out, and the grant store and the
/// session log treat the answer exactly like a human's (an `always`
/// persists its pattern; a prompted answer writes its `permission`
/// record either way).
struct CallbackPrompt {
    callback: PermissionCallback,
}

impl PermissionPrompt for CallbackPrompt {
    fn ask(&mut self, action: &lca_permissions::Action) -> Decision {
        (self.callback)(action.display())
    }

    fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
        false
    }
}

impl PermissionPrompt for DenyAll {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Denied
    }

    fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
        false
    }
}

/// One ordered event observer registered by the host.
type EventObserver = dyn Fn(&TurnEvent) + Send + Sync;

/// Every event the turn produces, copied to every subscriber.
struct Fanout {
    events: tokio::sync::broadcast::Sender<TurnEvent>,
    observer: Option<Arc<EventObserver>>,
}

impl TurnSink for Fanout {
    fn on_event(&mut self, event: TurnEvent) {
        if let Some(observer) = &self.observer {
            observer(&event);
        }
        let _ = self.events.send(event);
    }
}

impl Session {
    /// Create a session on disk under `cwd`, rooted at `data_dir`,
    /// talking through `provider` with `model` (empty selects the
    /// provider's first offer, falling back to the provider's name -
    /// the configured-model rule from `docs/configuration.md`).
    pub fn create(
        cwd: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
        provider: Arc<dyn lca_provider::Provider>,
        model: impl Into<String>,
    ) -> Result<Session, Error> {
        Session::open(
            cwd,
            data_dir,
            provider,
            model,
            |store, cwd| store.create_session(cwd, lca_session::DEFAULT_TITLE),
            false,
        )
    }

    /// The prologue [`Session::create`] and [`Session::resume`] share (gh #563):
    /// the data directory, the store, the grants, the configured-model
    /// fallback, and the assembly. `open_record` is the one thing that differs
    /// between them - which record the store opens - so it is the whole of the
    /// difference and nothing else is duplicated.
    fn open(
        cwd: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
        provider: Arc<dyn lca_provider::Provider>,
        model: impl Into<String>,
        open_record: impl FnOnce(
            &SessionStore,
            &std::path::Path,
        ) -> lca_session::Result<lca_session::Session>,
        resume: bool,
    ) -> Result<Session, Error> {
        let cwd = cwd.into();
        let data = data_dir.into();
        let store = Arc::new(SessionStore::new(data.clone()));
        let session = open_record(&store, &cwd).map_err(|err| Error::Start(err.to_string()))?;
        let loaded_truncated = resume
            && store
                .read(&session)
                .map(|read| read.truncated)
                .unwrap_or(false);
        let grants = GrantStore::open(&data.join("grants.json"))
            .map_err(|err| Error::Start(err.to_string()))?;
        // The configured-model rule from `docs/configuration.md`: an empty
        // request takes the provider's first offer, else its own name.
        let requested = model.into();
        let model = if requested.is_empty() {
            provider
                .list_models()
                .first()
                .map(|model| model.id.clone())
                .unwrap_or_else(|| provider.name().to_string())
        } else {
            requested
        };
        let mut session = Session::assemble(
            cwd,
            data,
            store,
            session,
            provider,
            model,
            Arc::new(std::sync::Mutex::new(grants)),
        );
        session.loaded_truncated = loaded_truncated;
        Ok(session)
    }

    /// The shared tail of [`Session::create`] and [`Session::resume`]: build
    /// the session-scoped state that must outlive every turn (gh #309,
    /// #310).
    fn assemble(
        cwd: PathBuf,
        data_dir: PathBuf,
        store: Arc<SessionStore>,
        session: lca_session::Session,
        provider: Arc<dyn lca_provider::Provider>,
        model: String,
        grants: Arc<std::sync::Mutex<GrantStore>>,
    ) -> Session {
        let ops = lca_tools::default_ops();
        let tools = ToolExecutor::new(
            ops,
            cwd.clone(),
            cwd.clone(),
            TOOL_RESULT_LIMIT,
            Some(Duration::from_secs(TOOL_TIMEOUT_SECS)),
        );
        let config = AgentConfig {
            provider: provider.name().to_string(),
            model: model.clone(),
            // Gh #309: the documented `LCA_*` row - a shell child reads the
            // agent's data home from here. `AgentConfig::default()` leaves it
            // empty, which is what every embedder's shell children saw.
            data_dir: data_dir.clone(),
            ..AgentConfig::default()
        };
        let (events, _first_subscriber) = tokio::sync::broadcast::channel(EVENT_CAPACITY);
        Session {
            store,
            session,
            provider,
            grants,
            approval: None,
            observer: None,
            loaded_truncated: false,
            pending_records: std::sync::Mutex::new(Vec::new()),
            host_built: false,
            turn: tokio::sync::Mutex::new(tools),
            config: std::sync::Mutex::new(config),
            state: std::sync::Mutex::new(TurnState::Idle { staged: None }),
            events,
        }
    }

    /// Build a session from host setup (gh #690): the host supplies the
    /// executor, the configuration and the deferred permission records.
    #[allow(clippy::too_many_arguments)] // the host assembly is one constructor with named parts.
    pub(crate) fn from_host(
        store: Arc<SessionStore>,
        session: lca_session::Session,
        provider: Arc<dyn lca_provider::Provider>,
        grants: Arc<std::sync::Mutex<GrantStore>>,
        config: AgentConfig,
        tools: ToolExecutor,
        loaded_truncated: bool,
        pending_records: Vec<lca_protocol::Record>,
    ) -> Session {
        let (events, _first_subscriber) = tokio::sync::broadcast::channel(EVENT_CAPACITY);
        Session {
            store,
            session,
            provider,
            grants,
            approval: None,
            observer: None,
            loaded_truncated,
            pending_records: std::sync::Mutex::new(pending_records),
            host_built: true,
            turn: tokio::sync::Mutex::new(tools),
            config: std::sync::Mutex::new(config),
            state: std::sync::Mutex::new(TurnState::Idle { staged: None }),
            events,
        }
    }

    /// Reopen an existing session by id (gh #309) and append to its log.
    ///
    /// `Session::create` always starts a new session; the embeddings that keep
    /// their own handle (`id()` is documented as "resume tools take it") had
    /// no way back in, even though `SessionStore::session` existed.
    pub fn resume(
        cwd: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
        session_id: &str,
        provider: Arc<dyn lca_provider::Provider>,
        model: impl Into<String>,
    ) -> Result<Session, Error> {
        Session::open(
            cwd,
            data_dir,
            provider,
            model,
            |store, cwd| store.session(cwd, session_id),
            true,
        )
    }

    /// Register the host's approval callback (gh #14): wherever the
    /// interactive UI would open the permission modal, the host's
    /// `authorize` path calls this instead - the action verbatim as the
    /// modal would show it in, once/always/deny out, persisted and
    /// recorded exactly like a human's answer.
    ///
    /// # Default
    ///
    /// With no callback registered, an action that would need approval
    /// is declined and the denial is recorded (deny-by-default is
    /// load-bearing product law, NFR-13) - the headless rule. Registering
    /// a callback replaces the decline, never the record.
    ///
    /// Yolo-mode equivalence is out of scope: yolo is an agent-level
    /// mode, not an SDK switch.
    pub fn with_permission_prompt(
        mut self,
        callback: impl Fn(String) -> Decision + Send + Sync + 'static,
    ) -> Self {
        self.approval = Some(Arc::new(callback));
        self
    }

    /// Replace the tool backend. Call before the first turn.
    ///
    /// Swaps the backend only, so the freshness record `freshness()` may
    /// already have handed out stays the same object (gh #688).
    pub fn with_tool_ops(mut self, ops: Arc<dyn ToolOps>) -> Session {
        self.turn.get_mut().set_ops(ops);
        self
    }

    /// The session identifier (its handle: resume tools take it).
    pub fn id(&self) -> &str {
        self.session.id()
    }

    /// This session's file-freshness record (gh #628).
    ///
    /// The executor owns it, and the built-in `read`/`edit`/`write` share it
    /// with every extension the session's host loads. An embedder that builds
    /// its own `lca_ext_host::ExtHost` hands it this value
    /// (`ExtHost::with_freshness`) so an extension's `fs_read`/`fs_write` obey
    /// the same read-before-edit rule as the built-in tools; without it an
    /// extension-only host keeps a private record and the two sides cannot see
    /// each other (the defect gh #628 fixed in the CLI).
    pub async fn freshness(&self) -> std::sync::Arc<lca_tools::FileFreshnessTracker> {
        // The turn mutex is tokio's, and a host that reads this outside a turn
        // waits at most for the turn in flight - the same wait every tool call
        // makes.
        self.turn.lock().await.freshness()
    }

    /// Subscribe to this session's event stream: text as it arrives,
    /// tool lifecycle, usage, and the turn's end (FR-CORE-4's shape at
    /// the embedding surface). Subscribe before `send`.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<TurnEvent> {
        self.events.subscribe()
    }

    /// Observe every event in order before it is broadcast to subscribers
    /// (gh #690). The broadcast holds only `EVENT_CAPACITY` (256) events and nobody
    /// drains it while the sole thread runs the turn, so a long reply's tail
    /// would otherwise be dropped.
    pub fn with_event_observer(
        mut self,
        observer: impl Fn(&TurnEvent) + Send + Sync + 'static,
    ) -> Self {
        self.observer = Some(Arc::new(observer));
        self
    }

    /// Whether the resumed history was loaded with a truncation warning
    /// (gh #690): false for a newly created session.
    pub fn loaded_truncated(&self) -> bool {
        self.loaded_truncated
    }

    /// Close the session (gh #690): run the extensions' close hooks, then
    /// write the session's close marker. Calling it twice is harmless at the
    /// store, and a second hook run is the extension's own idempotency.
    ///
    /// # Errors
    ///
    /// Returns the store's close failure text.
    pub async fn close(&self) -> Result<(), Error> {
        let registry = self.config_guard().extensions.clone();
        registry.on_session_close().await;
        self.store
            .close(&self.session)
            .map_err(|err| Error::Close(err.to_string()))
    }

    /// Use the host's grant store instead of the one opened from the data directory (gh #716).
    ///
    /// A host that changed its store for this run - session trust, a refusal, a host allowed for one
    /// run - must pass it here, or the turn asks a store that knows nothing of it. Call it before the
    /// first turn.
    pub fn with_grants(mut self, grants: Arc<std::sync::Mutex<GrantStore>>) -> Self {
        self.grants = grants;
        self
    }

    /// Attach an extension registry (gh #309): the dispatch table the turn's
    /// tool calls, hooks, and context transforms run through. Registering
    /// here replaces whatever was set before, so it is meant for setup.
    pub fn with_extensions(self, extensions: Arc<lca_core::ExtensionRegistry>) -> Self {
        let mut config = self.config_guard();
        config.extensions = extensions;
        drop(config);
        self
    }

    /// Tune the agent configuration (gh #309): `edit_requires_read`,
    /// `system_prompt`, `max_iterations`, retry knobs, and the rest.
    ///
    /// The closure receives the live config, so `provider`, `model`, and
    /// `data_dir` stay coherent with the session unless the caller
    /// deliberately changes them.
    pub fn with_agent_config(self, f: impl FnOnce(&mut AgentConfig)) -> Self {
        let mut config = self.config_guard();
        f(&mut config);
        drop(config);
        self
    }

    /// The shared stable-prefix cell (gh #310): the observable seam for
    /// FR-CACHE-6, so an embedder can see what the last turn sent.
    pub fn sent_stable_handle(&self) -> Arc<std::sync::Mutex<Option<Vec<String>>>> {
        self.config_guard().sent_stable.clone()
    }

    /// Whether the session's config holds `registry` (gh #309): the
    /// observable seam for [`Session::with_extensions`], so an embedder can
    /// assert what it attached.
    pub fn shares_extensions(&self, registry: &Arc<lca_core::ExtensionRegistry>) -> bool {
        let config = self.config_guard();
        Arc::ptr_eq(&config.extensions, registry)
    }

    /// The lock over the session's config (poison-tolerant: one poisoned
    /// guard must not take the session down).
    fn config_guard(&self) -> std::sync::MutexGuard<'_, AgentConfig> {
        self.config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The lock over the session's turn state.
    fn state_guard(&self) -> std::sync::MutexGuard<'_, TurnState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Cancel the turn that is running now, or **stage** a cancel for the turn
    /// that is about to start (gh #309, gh #622).
    ///
    /// The two answers, stated rather than incidental:
    ///
    /// * **A turn is inside the gate** - its flag is cancelled, so the turn stops
    ///   at its next cancellation check, including inside a running tool call
    ///   (the flag is threaded into every tool).
    /// * **No turn is inside the gate** - the cancel is *staged*: the next `send`
    ///   starts already cancelled and ends at its first check. That is what a host
    ///   means when it cancels a `send` it has just started on its own runtime; the
    ///   shipped code re-armed a fresh flag on entry and lost the cancel. A host
    ///   that wants to cancel nothing should not call `cancel()` - there is no
    ///   "cancel the previous turn" arm, because a previous turn is over.
    ///
    /// Gh #563's rule still holds: the running flag is installed **inside** the
    /// gate, so a second `send` waiting its turn cannot swap the flag out from
    /// under the running one.
    pub fn cancel(&self) {
        let active = {
            let mut state = self.state_guard();
            match &mut *state {
                TurnState::Running { active } => active.clone(),
                TurnState::Idle { staged } => {
                    let flag = staged.clone().unwrap_or_else(CancelFlag::new);
                    *staged = Some(flag.clone());
                    flag
                }
            }
        };
        // Release the state lock before `cancel()`: it runs every listener,
        // and a listener may call back into this session (gh #688). On wasm a
        // recursive std lock panics instead of deadlocking.
        active.cancel();
    }

    /// Send one input, letting the caller own the cancel flag (gh #309): the
    /// alternative to [`Session::cancel`] for hosts that would rather hold the
    /// handle themselves.
    pub async fn send_with_cancel(&self, input: &str, cancel: &CancelFlag) -> TurnOutcome {
        self.run(input, Some(cancel)).await
    }

    /// Send one input through the agent loop: events reach every
    /// subscriber while the turn runs, records land in the log before
    /// this returns, and the outcome answers like headless mode's.
    pub async fn send(&self, input: &str) -> TurnOutcome {
        // The session flag is re-armed inside `run`, once the turn gate is
        // held (gh #563). Re-arming here instead let a queued `send` replace
        // the *running* turn's flag before it ever reached the gate, so
        // `cancel()` cancelled the queued call and the live turn ran on
        // unstoppable.
        self.run(input, None).await
    }

    /// The shared body of `send` and `send_with_cancel`: `external` is the
    /// caller's flag when one was handed in, else the session's.
    async fn run(&self, input: &str, external: Option<&CancelFlag>) -> TurnOutcome {
        // The one acquisition (gh #563): holding the gate means owning this
        // session's turn *and* its tool executor.
        let mut tools = self.turn.lock().await;
        // Gh #688: the shell reading follows the backend that runs the command
        // and the store the turn will consult, so it is refreshed here, after
        // both builders (`with_tool_ops`, `with_grants`) had their say.
        if let Ok(mut store) = self.grants.lock() {
            store.set_shell(tools.resolved_shell().map(|shell| shell.kind.reading()));
        }
        // Re-arm the session's flag **here**, after the gate is held (gh #563),
        // so the flag always belongs to the turn inside the gate: a `send`
        // waiting its turn cannot swap the flag out from under the running
        // turn, and a `cancel()` issued now reaches the live turn.
        //
        // A caller-owned flag is never touched (gh #309): `send_with_cancel`
        // handed it in, so it is not ours to replace - and the clone shares
        // the cancel state (`CancelFlag` is an `Arc` pair inside).
        //
        // Gh #622: the flag the turn reads is the caller's when `send_with_cancel`
        // handed one in (so `cancel()` reaches it too), else the staged one (a
        // cancel that arrived before the gate - it is already cancelled, so the
        // turn ends at its first check), else a fresh one. The state is set
        // **inside** the gate, which is gh #563's contract.
        let cancel: CancelFlag = match external {
            Some(flag) => flag.clone(),
            None => {
                let staged = match &mut *self.state_guard() {
                    TurnState::Idle { staged } => staged.take(),
                    TurnState::Running { .. } => None,
                };
                staged.unwrap_or_else(CancelFlag::new)
            }
        };
        *self.state_guard() = TurnState::Running {
            active: cancel.clone(),
        };
        // Gh #310: the config is cloned per turn, and its `Arc` fields are
        // shared - so `sent_stable`, `instruction_baseline`, `skills_cache`,
        // and `extensions` carry across turns instead of resetting.
        let config = self.config_guard().clone();
        let mut deny_all = DenyAll;
        let mut callback = self
            .approval
            .clone()
            .map(|callback| CallbackPrompt { callback });
        let prompt: &mut dyn PermissionPrompt = match callback.as_mut() {
            Some(prompt) => prompt,
            None => &mut deny_all,
        };
        let pending = {
            let mut records = self
                .pending_records
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *records)
        };
        for record in pending {
            let _ = self.store.append(&self.session, record);
        }
        let model = config.model.clone();
        let mut sink = Fanout {
            events: self.events.clone(),
            observer: self.observer.clone(),
        };
        let mut agent = Agent::new(
            &self.store,
            &self.session,
            self.provider.as_ref(),
            &mut tools,
            self.grants.clone(),
            prompt,
            None,
            config,
        );
        if self.host_built {
            setup::attach_nested_backend(&mut agent, &self.provider, &model, self.session.id());
        }
        let outcome = agent.run_turn(input, &mut sink, &cancel).await;
        // The turn is over: nothing is running, and the staged cancel it may have
        // consumed is spent. A `cancel()` from here on names the *next* turn,
        // which is the only turn it could mean.
        *self.state_guard() = TurnState::Idle { staged: None };
        outcome
    }
}
