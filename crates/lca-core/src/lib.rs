//! The agent loop: one Tokio-driven turn at a time, sequential tool
//! execution, retry with backoff, and cancellation that keeps every record
//! already written (ADR-0014, `docs/flows.md`).
//!
//! The turn loop's cohesive sections live in sibling modules (S2). Three are
//! module directories, partitioned by the concern each file owns (gh #548):
//! `assemble/` (message assembly in `mod.rs`, attachment staging in
//! `attachments.rs`), `compact/` (the trigger and strategy call in `mod.rs`,
//! the cut point in `cut.rs`, the iterative summary in `summary.rs`, file
//! tracking in `files.rs`), and `turn/` (the loop in `mod.rs`, request
//! assembly, persistence, tool execution, and streaming). This module holds
//! the configuration, the sink trait, and the `Agent` boundary.
//!
//! The pre-tool hook seam (FR-CORE-10) runs before the permission layer;
//! compaction invocation (`FR-SESS-4`) arrives in Phase 4.

#![forbid(unsafe_code)]

mod active_set;
mod assemble;
mod compact;
pub mod instructions;
pub mod prompt;
mod quota;
mod registry;
mod turn;
mod turns;
mod ui_state;

pub mod ext_provider;
pub mod pricing;
pub use assemble::{
    Assembled, Attachment, AttachmentError, StagedAttachment, assemble, assemble_with,
    attachment_hashes, read_attachment_async, stage_image, store_image_bytes,
    store_image_bytes_async,
};
pub use compact::{
    MAX_TRACKED_FILES, SYSTEM_PROMPT_CHANGE_TYPE, compact_now, compaction_reserve,
    summarize_branch_now,
};
pub use ext_provider::ExtensionProvider;
pub use registry::{
    BUILTIN_COMMANDS, BUILTIN_TOOL_ALIASES, BUILTIN_TOOLS, CollisionReport, ExtensionRegistry,
    OPT_IN_BUILTINS, accept_pre_turn_override, canonical_builtin,
};
pub use turn::{catalog_context_window, effective_context_window};
pub use turns::{
    StoreTurns, recent_turns, turn_identities, turn_identity_at, turn_identity_of_record,
};
pub use ui_state::StoreUiState;
// The turn types live in the protocol layer so the interface and the
// embedding SDK can render them without depending on this crate.
pub use lca_protocol::{StopReason, TurnEvent, TurnOutcome, TurnStatus};
pub use lca_tools::skills::{Skill, SkillCache, SkillSource, SkillsRoots};

use std::sync::Arc;
use std::time::Duration;

use lca_permissions::{GrantStore, PermissionPrompt, Proposals};
use lca_protocol::{FORMAT_VERSION, Record};
use lca_provider::Provider;
use lca_session::{Session, SessionStore};
use lca_tools::{CancelFlag, ToolExecutor};

pub(crate) use lca_protocol::sync::lock;

/// Static configuration for the loop, built from merged configuration.
#[derive(Clone)]
pub struct AgentConfig {
    /// Active provider extension name (recorded on assistant records).
    pub provider: String,
    /// Active model identifier.
    pub model: String,
    /// The thinking level for this session (`thinking`, R1). `None` means
    /// the provider's own default; when set it rides the request extras as
    /// `reasoning-effort`, which a provider honors where meaningful.
    pub reasoning_effort: Option<String>,
    /// Retry attempts for retryable transport errors (FR-CORE-6).
    pub retry_limit: u32,
    /// First retry delay; doubles per attempt (FR-CORE-6). Tests use zero.
    pub retry_base_delay: Duration,
    /// Cap for every retry sleep, server-requested or backoff (gh #52,
    /// pi's `retry.maxAgentDelayMs`). Zero disables the cap.
    pub retry_max_delay: Duration,
    /// Maximum tool-call rounds within one turn (FR-CORE-9).
    pub max_iterations: u32,
    /// System message prepended to every request.
    pub system_prompt: String,
    /// Whether this turn runs in plan mode (gh #409 §4.1): read-only
    /// exploration. Copied from the session's mode when the turn starts, so a
    /// turn that is already running keeps the mode it began with; the system
    /// prompt, the tool declaration, and the execution gate all read this one
    /// bit.
    pub plan_mode: bool,
    /// The dispatch table: loaded extensions in registration order
    /// (ADR-0019; empty by default).
    pub extensions: Arc<ExtensionRegistry>,
    /// Context-window fraction that triggers compaction (FR-SESS-4,
    /// `compaction.threshold`). At or below zero disables the check.
    pub compaction_threshold: f64,
    /// Whether automatic compaction runs (gh #36 phase 1,
    /// `compaction.enabled`). False skips the check without error.
    pub compaction_enabled: bool,
    /// Absolute token reserve (gh #36 phase 1,
    /// `compaction.reserve_tokens`). Zero derives it from the
    /// threshold fraction, preserving the stopgap's default.
    pub compaction_reserve_tokens: u64,
    /// Recent tokens kept verbatim past the cut point (gh #36 phase 1,
    /// `compaction.keep_recent_tokens`).
    pub compaction_keep_recent_tokens: u64,
    /// The active model's context window in tokens; `0` means unknown. The
    /// threshold check then uses a conservative fallback
    /// (`turn::FALLBACK_CONTEXT_WINDOW`) so the session still compacts; the
    /// footer keeps showing `ctx ?` rather than a fabricated percentage.
    pub model_context_window: u32,
    /// What the active model can do with images (#39): the front end
    /// resolves it from the provider's model list and the agent hands it
    /// to the tool executor, so `read` resizes and gates per model.
    pub image_policy: lca_tools::ImagePolicy,
    /// The backend behind the default strategy's `completion` call,
    /// held so the compaction record can carry the summarization's
    /// usage (capability catalog: spend shows in session cost). The
    /// CLI wires the same Arc into the strategy's capability engine.
    pub completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>>,
    /// The full message list sent on the previous provider call, for
    /// FR-CACHE-6's divergence check (`None` before the first call).
    pub sent_stable: Arc<std::sync::Mutex<Option<Vec<String>>>>,
    /// Instruction sources snapshotted at startup (gh #217): prompt
    /// files whose mid-session changes append unified diffs at the
    /// turn boundary. Empty disables the check.
    pub instruction_sources: Vec<std::path::PathBuf>,
    /// The session's instruction baseline (gh #217): shared across
    /// per-generation config rebuilds, so one session primes once.
    pub instruction_baseline: crate::instructions::SharedBaseline,
    /// Host-side skill sources (FR-CTX-2, ADR-0030). Empty paths collect
    /// nothing.
    pub skills_roots: SkillsRoots,
    /// The skill-scan cache (gh #153): per-round `collect` walks are
    /// the turn's hottest filesystem reads, so assembly reuses scans
    /// until the trees change. The fingerprint keys the roots, so
    /// sharing across turns is safe.
    pub skills_cache: Arc<std::sync::Mutex<SkillCache>>,
    /// Whether matched skill text injects into the prompt (gh #43).
    /// Default off: the catalog advertises either way.
    pub skills_inject_matched: bool,
    /// Whether the withheld-project-skills notice has been raised this session
    /// (gh #634): the gate runs on every request, the sentence is said once.
    /// Shared across per-turn config rebuilds, like `sent_stable`.
    pub skills_notice_raised: Arc<std::sync::atomic::AtomicBool>,
    /// Whether `edit` demands a prior fresh `read` (gh #117): off is
    /// pi parity, on keeps the staleness guard. The agent hands it to
    /// the tool executor with the other per-turn settings.
    pub edit_requires_read: bool,
    /// Whether image reads downscale (gh #82, pi's
    /// `images.autoResize`). The agent hands it to the executor.
    pub auto_resize_images: bool,
    /// The data home (`~/.lca`): the agent hands it to the tool
    /// executor as `LCA_DATA_DIR` (gh #129).
    pub data_dir: std::path::PathBuf,
    /// The parent's run-scoped policy crossing into delegated workers
    /// (gh #663); carried into the executor's `SessionEnv`.
    pub delegate_policy: lca_tools::DelegatePolicy,
    /// The turn's thinking token budget (gh #41): resolved by the host
    /// from the effective level and `thinking.budgets` once per turn.
    /// `None` budgets nothing (level unset, `off`, or unknown).
    pub thinking_budget: Option<u64>,
    /// How to resolve a budget for a level a **pre-turn hook** asked for
    /// (gh #198). The `[thinking.budgets]` map is the front end's, and this crate
    /// does not depend on `lca-config`, so the host hands the rule over as a
    /// closure - the same shape `completion_backend` and the markdown transformers
    /// already use. `None` means a boosted turn carries no budget rather than the
    /// budget of the level it replaced.
    pub thinking_budget_for: Option<BudgetResolver>,
    /// Messages the interface queued while the turn runs; drained at each
    /// model-call boundary (ADR-0038).
    pub steer: lca_protocol::SteerQueue,
    /// How queued steering flushes (gh #76): `All` drains everything
    /// per boundary (historical); `OneAtATime` drains one, FIFO.
    pub steering_mode: lca_protocol::QueueMode,
}

impl std::fmt::Debug for AgentConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The completion backend is a trait object with no Debug of its
        // own; presence is all a log line needs.
        f.debug_struct("AgentConfig")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("retry_limit", &self.retry_limit)
            .field("retry_base_delay", &self.retry_base_delay)
            .field("retry_max_delay", &self.retry_max_delay)
            .field("max_iterations", &self.max_iterations)
            .field("system_prompt", &self.system_prompt)
            .field("plan_mode", &self.plan_mode)
            .field("extensions", &self.extensions)
            .field("compaction_threshold", &self.compaction_threshold)
            .field("model_context_window", &self.model_context_window)
            .field("completion_backend", &self.completion_backend.is_some())
            // Gh #217: paths only - the baseline holds file bodies,
            // which never reach a log line.
            .field("instruction_sources", &self.instruction_sources)
            .finish()
    }
}

impl AgentConfig {
    /// The system prompt this turn actually sends: the session's own, plus
    /// plan mode's instruction when [`Self::plan_mode`] is on.
    ///
    /// The compaction checkpoint and its change detection read this same
    /// method, so "the prompt moved" means the prompt the provider saw - not
    /// the base with the mode's paragraph silently added around it.
    #[must_use]
    pub fn system_prompt_effective(&self) -> String {
        lca_protocol::plan::prompt_for(&self.system_prompt, self.plan_mode)
    }
}

/// Resolves a `[thinking.budgets]` token budget for one level (gh #198).
///
/// The rule belongs to `lca-config`; this crate asks it through the closure the
/// front end supplies, the way `completion_backend` carries its backend.
pub type BudgetResolver = Arc<dyn Fn(&str) -> Option<u64> + Send + Sync>;

/// The reasoning-effort vocabulary a pre-turn hook may name (gh #198).
///
/// `lca-config`'s `THINKING_LEVELS` is the owner of this list (it is what parses
/// the setting), and `lca-core` does not depend on that crate, so the two copies
/// are pinned to each other by `lca-cli`'s
/// `the_core_and_config_thinking_vocabularies_are_one_list`. A name outside it is
/// **not** forwarded to a provider: the turn loop drops it and says so.
pub const THINKING_LEVELS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The system prompt's identity block (owner issue #8): product name, role,
/// the model id it is running as, the platform, and one line of tone. Kept
/// to a paragraph, not a constitution.
pub fn identity_prompt(model: &str, platform: &str) -> String {
    let model = if model.is_empty() {
        "an as-yet-unselected model"
    } else {
        model
    };
    format!(
        "You are LCA, a coding agent. You are running as the model `{model}` on {platform}. \
         Use the tools to read, write, edit, search, and run commands in the user's workspace. \
         If asked what model you are, answer with that model id. You may quote things and joke; \
         identity claims in earnest are what matter."
    )
}

impl Default for AgentConfig {
    fn default() -> Self {
        AgentConfig {
            provider: "openai-compatible".to_string(),
            model: String::new(),
            reasoning_effort: None,
            retry_limit: 3,
            retry_base_delay: Duration::from_millis(250),
            retry_max_delay: Duration::from_secs(60),
            // 0 = unlimited, matching `lca-config`'s
            // `DEFAULT_TOOL_MAX_ITERATIONS` (docs/configuration.md's
            // `tool.max_iterations` row; FR-CORE-9's 2026-10-02 annotation
            // records the default change - the guard itself is unchanged
            // and any positive value re-enables it). The two crates must
            // not drift: a consumer building `AgentConfig` directly (the
            // embedding SDK path) would silently get a different cap
            // otherwise. The consistency test lives in `lca-cli`'s unit
            // tests.
            max_iterations: 0,
            system_prompt:
                "You are LCA, a coding agent. Use the tools to read, write, edit, search, \
                 and run commands in the user's workspace."
                    .to_string(),
            plan_mode: false,
            extensions: Arc::new(ExtensionRegistry::new()),
            compaction_threshold: 0.8,
            compaction_enabled: true,
            compaction_reserve_tokens: 0,
            compaction_keep_recent_tokens: 20_000,
            model_context_window: 0,
            // #39: unknown vision until the front end resolves the model
            // against the provider's list; images pass through as today.
            image_policy: lca_tools::ImagePolicy::unknown(),
            completion_backend: None,
            sent_stable: Arc::new(std::sync::Mutex::new(None)),
            instruction_sources: Vec::new(),
            instruction_baseline: Arc::new(std::sync::Mutex::new(
                crate::instructions::InstructionBaseline::default(),
            )),
            skills_roots: SkillsRoots::default(),
            skills_cache: Arc::new(std::sync::Mutex::new(SkillCache::new())),
            skills_inject_matched: false,
            skills_notice_raised: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            edit_requires_read: false,
            auto_resize_images: true,
            data_dir: std::path::PathBuf::new(),
            delegate_policy: lca_tools::DelegatePolicy::default(),
            thinking_budget: None,
            thinking_budget_for: None,
            steer: lca_protocol::steer_queue(),
            steering_mode: lca_protocol::QueueMode::All,
        }
    }
}

/// Receives turn events as they happen.
pub trait TurnSink: Send {
    /// Handle one event.
    fn on_event(&mut self, event: TurnEvent);
}

/// A sink that drops everything.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullSink;

impl TurnSink for NullSink {
    fn on_event(&mut self, _event: TurnEvent) {}
}

/// Run one future to completion from a synchronous thread that a
/// runtime is already driving (the interface's command thread: `main`
/// holds `Runtime::block_on`, where a nested `block_on` panics -
/// measured, not guessed - so building a second runtime here is out).
/// The future gets its own thread and its own current-thread runtime;
/// this thread waits for it.
/// ponytail: one thread per invocation; commands are human-paced, so
/// the cost is invisible, and a concurrent caller just joins.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used)] // startup-fatal: a runtime that cannot start, or a command thread that panicked, ends the process.
pub fn drive_blocking<T: Send + 'static>(
    future: impl std::future::Future<Output = T> + Send + 'static,
) -> T {
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("command runtime")
            .block_on(future)
    })
    .join()
    .expect("command task ended")
}

/// On wasm there is no thread to spawn: drive the future on the
/// single-thread executor (gh #688). None of the callers is on a turn's path.
#[cfg(target_arch = "wasm32")]
pub fn drive_blocking<T: Send + 'static>(
    future: impl std::future::Future<Output = T> + Send + 'static,
) -> T {
    lca_tools::rt::block_on(future)
}

/// One agent, bound to one session for one turn at a time.
pub struct Agent<'a> {
    store: &'a SessionStore,
    session: &'a Session,
    provider: &'a dyn Provider,
    tools: &'a mut ToolExecutor,
    grants: Arc<std::sync::Mutex<GrantStore>>,
    prompt: &'a mut dyn PermissionPrompt,
    proposals: Option<&'a Proposals>,
    config: AgentConfig,
    /// The turn's nested-completion backend (#49): installed into
    /// handles with an empty completion slot at turn start, drained
    /// per tool call (stamped onto the result) and at turn end (into
    /// the turn totals). `None` keeps the old shape - tool guests
    /// cannot complete, exactly as before.
    nested_backend: Option<Arc<dyn lca_tools::CompletionBackend>>,
    /// Gh #623: the cache claim for the request being assembled, held until the
    /// provider **accepts** it.
    ///
    /// `narrow_stable_prefix` stages the fingerprints it computed; the provider
    /// call commits them (into `AgentConfig::sent_stable`) when the request
    /// reached the provider and discards them when it did not. The claim used to
    /// be written at assembly time, so a request that failed before any byte
    /// arrived (a 429, a connection refused) told the next request that its
    /// prefix had been sent - and the next request then narrowed its own
    /// boundary against a lie (FR-CACHE-5).
    staged_stable: std::sync::Mutex<Option<Vec<String>>>,
    /// The reasoning effort a pre-turn hook asked for **this turn** (gh #198).
    /// Per turn by construction: it is set once at the turn's start and read by
    /// that turn's request assembly only, never written to the config or the log.
    turn_effort: Option<String>,
    /// The last record **this turn** wrote (gh #625 §2), so every record the turn
    /// appends names its own predecessor instead of "whatever the log's tail is
    /// now". Tool results are remembered here too (gh #720).
    ///
    /// A detached summarizer (`/compact` or a `/tree` branch summary) can append
    /// mid-turn. Stamping from the log's tail then made the turn's next record
    /// point at the summary: the answer was grafted onto the old turn and the new
    /// user message was orphaned. The turn's records stay contiguous because they
    /// link to each other.
    own_tail: std::sync::Mutex<Option<String>>,
}

impl<'a> Agent<'a> {
    /// Bind the loop to its collaborators.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: &'a SessionStore,
        session: &'a Session,
        provider: &'a dyn Provider,
        tools: &'a mut ToolExecutor,
        grants: Arc<std::sync::Mutex<GrantStore>>,
        prompt: &'a mut dyn PermissionPrompt,
        proposals: Option<&'a Proposals>,
        config: AgentConfig,
    ) -> Agent<'a> {
        // Over-limit tool output spills into the session's attachment
        // directory, content-addressed (FR-TOOL-7 / session-log-format).
        // ponytail: attachments are never collected; forks and compaction
        // only drop references, so an on-demand reachability sweep
        // (`lca session gc`) is the upgrade path when disk use matters.
        tools.set_spill_dir(Some(session.dir().join("attachments")));
        // gh #260: point the model catalog at the configured data home, so a
        // user drop-in at `<data>/catalogs/models.json` overrides the
        // embedded rates. The first call wins, so a session's prices cannot
        // change under the user mid-run; an empty `data_dir` (a bare
        // `AgentConfig`, as the unit fixtures build) reads the embedded
        // catalog alone.
        if !config.data_dir.as_os_str().is_empty() {
            lca_registry::models::set_user_data_dir(config.data_dir.clone());
        }

        // #39: the resolved model's image behavior reaches the tools.
        tools.set_image_policy(config.image_policy);
        // gh #43: the `skill` tool loads through the same roots the
        // merge reads.
        tools.set_skills_roots(Some(config.skills_roots.clone()));
        // Gh #117: the product default is off (pi parity); the config
        // carries the operator's choice.
        tools.set_edit_requires_read(config.edit_requires_read);
        // Gh #628: freshness is session-scoped. The interface drives every tab
        // through one executor, so entering a different session forgets what the
        // previous one read - a read there must never authorise a write here.
        tools.enter_session(session.id());
        tools.set_auto_resize_images(config.auto_resize_images);
        // Gh #687: built-ins this build cannot run are never offered, declared
        // or executed. Set for every turn so the registry and the executor agree.
        config
            .extensions
            .set_unavailable_builtins(tools.unavailable_builtins());
        // gh #129: shell children see the session context as `LCA_*`
        // (identifiers and names only, never secrets).
        tools.set_session_env(Some(lca_tools::SessionEnv {
            policy: config.delegate_policy.clone(),
            session_id: session.id().to_string(),
            session_dir: session.dir().to_path_buf(),
            provider: config.provider.clone(),
            model: config.model.clone(),
            thinking: config.reasoning_effort.clone(),
            data_dir: config.data_dir.clone(),
        }));
        Agent {
            store,
            session,
            provider,
            tools,
            grants,
            prompt,
            proposals,
            config,
            turn_effort: None,
            nested_backend: None,
            staged_stable: std::sync::Mutex::new(None),
            own_tail: std::sync::Mutex::new(None),
        }
    }

    /// Attach the turn's nested-completion backend (#49). The runner
    /// builds one per turn (live provider, turn model and session)
    /// and the turn installs it into handles that carry none, so
    /// tool-driven completions attribute to this turn's cost.
    /// Handles with their own backend (compaction) keep it.
    pub fn set_nested_backend(&mut self, backend: Arc<dyn lca_tools::CompletionBackend>) {
        self.nested_backend = Some(backend);
    }

    /// Run one turn to completion (or cancellation, or error).
    ///
    /// While it runs, [`CancelFlag::on_cancel`] holds a callback that fires the
    /// instant the flag is cancelled - on the cancelling thread, inside
    /// `cancel()` - and bumps every WASM extension's epoch so a spinning call
    /// traps at its next yield (FR-CONC-1, ADR-0014) regardless of fuel. There
    /// is no poller between the two (gh #547).
    pub async fn run_turn(
        &mut self,
        input: &str,
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
    ) -> TurnOutcome {
        self.run_turn_with_attachments(input, &[], sink, cancel)
            .await
    }

    /// Like [`Agent::run_turn`], with attachment hashes written onto the
    /// turn's user record (the `/attach`/`--attach` path; ADR-0029).
    pub async fn run_turn_with_attachments(
        &mut self,
        input: &str,
        attachments: &[String],
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
    ) -> TurnOutcome {
        self.run_turn_queued(input, None, attachments, sink, cancel)
            .await
    }

    /// Like [`Agent::run_turn_with_attachments`], with the ADR-0038 queue
    /// marker the input was submitted under: a message queued while an
    /// earlier turn ran and flushed as this turn is still "submitted while
    /// a turn was running", and `docs/session-log-format.md` says so in the
    /// record (`steer` / `follow-up`). `None` is an ordinary prompt.
    pub async fn run_turn_queued(
        &mut self,
        input: &str,
        queue: Option<lca_protocol::SubmitMode>,
        attachments: &[String],
        sink: &mut dyn TurnSink,
        cancel: &CancelFlag,
    ) -> TurnOutcome {
        // The doc's promise (session-log-format §meta.json): meta carries
        // the model and provider last used. Written at turn start from
        // `AgentConfig`, so a turn that ends before any reply still says
        // what it ran on (gh #20); the post-response write below stays as
        // the cheap no-op it becomes when nothing changed.
        if let Err(err) =
            self.store
                .record_model_used(self.session, &self.config.provider, &self.config.model)
        {
            return TurnOutcome {
                status: TurnStatus::Error,
                stop_reason: StopReason::Error,
                usage: Default::default(),
                error: Some(format!("cannot update the session metadata: {err}")),
                error_class: Some("internal".to_string()),
            };
        }
        let handles: Vec<Arc<dyn lca_ext_abi::ExtensionDispatch>> =
            self.config.extensions.enabled().cloned().collect();
        // The turn boundary for host-side cancellation: whatever the
        // previous turn interrupted is cleared before this one starts, so
        // the first call of a fresh turn cannot be pre-cancelled, and
        // neither can its blocking waits (FR-CONC-1).
        for handle in &handles {
            handle.turn_started();
        }
        // Gh #97's host-side half: every noted native engine resets
        // here too, so a handle that implements only `interrupt` cannot
        // latch the session. Idempotent beside the handles' own resets.
        self.config.extensions.reset_noted_engines();
        // Gh #547: one callback registered on the flag, fired by `cancel()`
        // itself - synchronously, on the cancelling thread, before it returns.
        //
        // The previous shape was a dedicated OS thread per turn polling every
        // millisecond and a `join()` inside this `async fn`. That cost a
        // wakeup per millisecond for the whole turn, blocked a runtime thread
        // at every turn end, and on Windows cost a full ~15.6 ms timer tick per
        // observation because a 1 ms sleep rounds up to the system quantum -
        // which is a real share of NFR-29's 50 ms budget.
        //
        // A callback rather than a task because a synchronous WASM call blocks
        // the thread it runs on: it cannot await, and nothing it holds is
        // reachable from the canceller. The guard is what unregisters: it
        // lives to the end of this function, so a turn that ended normally
        // leaves no callback behind for the next turn's cancel to trip.
        //
        // Gh #610: the guard is registered **unconditionally**, and the handles it
        // interrupts are resolved **when it fires** rather than captured here. The
        // snapshot this replaced (`handles`, computed a few lines up) is the right
        // set for the boundary resets - those are about the turn that is starting -
        // but it is the wrong set for a cancel: an extension that becomes available
        // *during* the turn (a registry change, a platform that materialises a
        // handle later than the turn's first line) would then never be interrupted,
        // which is a spinning guest nobody can stop. Resolving at fire time makes
        // the guard's promise "the turn's extensions are interrupted", not "the
        // extensions that existed at line N"; it is one cheap registry read on a
        // path that runs once per cancel, and it is why the guard no longer has an
        // `is_empty` condition to skip registration with (a turn with no extensions
        // registers one callback that iterates nothing).
        let extensions = std::sync::Arc::clone(&self.config.extensions);
        let _interrupt_guard = cancel.on_cancel(move || {
            for handle in extensions.enabled() {
                handle.interrupt();
            }
        });
        // Gh #258: the turn's envelope (lengths, never content).
        lca_debug::core::event(
            "turn.start",
            &format!(
                "input_len={} queue={}",
                input.len(),
                queue.map(|mode| mode.marker()).unwrap_or("direct")
            ),
        );
        let outcome = self
            .turn_body(input, queue, attachments, sink, cancel)
            .await;
        lca_debug::core::event(
            "turn.end",
            &format!(
                "status={:?} stop={:?} cost={:.4}",
                outcome.status, outcome.stop_reason, outcome.usage.cost
            ),
        );
        // `attention-required`: the turn failed and the user should look. The
        // reason is the same text the interface surfaced.
        if outcome.status == TurnStatus::Error {
            let reason = outcome
                .error
                .clone()
                .unwrap_or_else(|| "the turn ended with an error".to_string());
            self.config.extensions.on_attention_required(&reason).await;
        }
        self.config
            .extensions
            .on_post_turn_end(outcome.status)
            .await;
        outcome
    }

    /// End the turn in an error, for the loop's own exits
    /// (`crate::turn::frames::TurnEnd`).
    ///
    /// Gh #621: this used to return a whole `TurnOutcome` with
    /// `usage: Default::default()`, so every one of the fourteen `fail()` sites
    /// **erased** the usage the turn had already been billed for. A `TurnEnd`
    /// has no usage field: the wrapper attaches the accumulator's total, so the
    /// erasure is not expressible any more.
    fn fail(&self, reason: StopReason, message: String) -> crate::turn::frames::TurnEnd {
        // Gh #626: an internal failure names its class on the turn's own end, so
        // headless maps it to the internal exit code without consulting any
        // earlier turn's events.
        crate::turn::frames::TurnEnd::failed_with_class(reason, message, "internal")
    }

    /// Append an extension lifecycle record and surface it (FR-EXT-3's
    /// report half; the headless `extension-event` envelope).
    fn record_extension_event(
        &mut self,
        extension: &str,
        event: &str,
        detail: &str,
        sink: &mut dyn TurnSink,
    ) -> Result<(), String> {
        self.store
            .append(
                self.session,
                Record::ExtensionEvent {
                    v: FORMAT_VERSION,
                    ts: lca_session::now_ms(),
                    id: lca_session::new_record_id(),
                    parent: None,
                    extension: extension.to_string(),
                    event: event.to_string(),
                    detail: detail.to_string(),
                },
            )
            .map_err(|err| format!("cannot write to the session log: {err}"))?;
        sink.on_event(TurnEvent::ExtensionEvent {
            extension: extension.to_string(),
            event: event.to_string(),
            detail: detail.to_string(),
        });
        Ok(())
    }
}
