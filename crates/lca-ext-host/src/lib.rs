//! The WASM extension host: embeds Wasmtime, instantiates components,
//! wires host imports from the granted set, enforces resource limits, and
//! isolates traps (ADR-0001, ADR-0014, `docs/flows.md`).
//!
//! Capability interfaces (fs, process, pty) are always linked but live in
//! a denied state until the manifest declares them: an undeclared call
//! returns a permission error and is recorded (FR-PERM-3), while grants
//! themselves resolve through [`lca_tools::Capabilities`], the same engine
//! a native-linked extension calls (conformance identity by construction).
//!
//! Every call runs in an armed store carrying the manifest's limits: a
//! memory ceiling, a fuel budget per call (FR-EXT-4), and epoch
//! interruption for cancellation (FR-CONC-1). #103 keeps one live guest
//! per world in an instance cache (see `instance_cache`): checkout
//! re-arms a cached guest, checkin parks it back, and any trap, fuel
//! exhaustion, or cancellation evicts it, so ADR-0014's trap isolation
//! holds. Traps and limit breaches disable the extension for the
//! session while the host continues (FR-EXT-3, FR-EXT-5).
//!
//! The crate needs no `unsafe`: components load through Wasmtime's safe
//! `Component::new`, and calls go through generated typed bindings.
//!
//! **The host-import surface is partitioned by capability domain** (gh #552):
//! `host_imports/` holds `bags` (log/resources/state), `sys` (fs/process/pty),
//! `net_oauth` (net/oauth/credentials), `wit` (the ABI crossing) and `ui_tools`
//! (dialogs and the nested `tools` import), one file per domain and one `mod.rs`
//! that declares them. It is the code a security review reads - the linker's
//! decision surface, `SECURITY.md`'s subject - so a reviewer reads the domain
//! they are reviewing instead of a 1,000-line file, and each domain imports what
//! it uses by name rather than through a glob.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use lca_ext_abi::host::compaction::CompactionPre;
use lca_ext_abi::host::context_transform::ContextTransformPre;
use lca_ext_abi::host::provider::ProviderPre;
use lca_ext_abi::host::tool::{Tool, ToolPre};
use lca_ext_abi::host::ui::UiPre;
use lca_ext_abi::{DeliveryMode, World};
use lca_permissions::{
    GrantStore, OAuthSettings, PermissionPrompt, Proposals, ScopeGrant, ScopeRoots,
    ServeHttpSettings, SharedDialogs,
};
use lca_protocol::{
    CapabilityError, CommandEffect, CompletionRequest, DispatchError, EventSink, HookAction,
    IdentityOutcome, ModelInfo, PostToolObservation, ToolCall, ToolResultStatus, ToolSpec, Usage,
};
use lca_tools::{Capabilities, Denial, ResourceSource};
use std::collections::BTreeMap;
use wasmtime::component::{HasSelf, Linker, ResourceTable};
use wasmtime::{Engine, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

mod dispatch_hooks;
mod driver;
mod failure;
mod host_imports;
mod instance_cache;
mod manifest;
mod provider;
mod scope;
mod serve_http;
mod tool_hooks;
mod transform;
mod ui;

pub use driver::{driver_exits, driver_spawns};
pub use failure::{TrapClass, TrapDetail};
use instance_cache::InstanceCache;
pub use manifest::{LoadError, Manifest};
// Gh #353: the structured-result refusal, for a native handle that wants the same
// guarantee the WASM crossings get (ADR-0053).
pub use tool_hooks::check_structured_result;

#[path = "env_grant.rs"]
mod env_grant;
pub use env_grant::{declared_env, declared_env_approved, declared_env_from_process};
use provider::{
    IdentityOp, identity_simple_work, identity_usage_work, login_options_work, login_submit_work,
    provider_models_work, provider_stream_work,
};
use scope::{CallKind, CallScope, LiveScopes};
use tool_hooks::{
    DispatchCommandSpec, InFlightGuard, catalog_specs_work, command_specs_work,
    execute_catalog_work, execute_work, invoke_work, schema_work,
};
use transform::{compact_work, transform_work};
use ui::{event_work, render_work};

/// Lock a mutex, recovering a poisoned guard rather than panicking.
///
/// A panic while another thread held the lock leaves it poisoned; refusing
/// to recover would take the whole agent down with a lock that is still
/// perfectly usable (S3: one poison-tolerant style everywhere).
pub(crate) fn lock<T: ?Sized>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The ABI lines this host loads: the current minor and the one before it
/// (NFR-19).
///
/// A **string**, and a literal, because thiserror's `#[error]` needs a named
/// field to print - so it is the one place the window is written down twice
/// (`abi_in_window` is the rule). It went stale across the 0.6 line and again
/// before the 0.7 opener (`0.5..=0.6` was still here when the host accepted
/// `0.7`), which is why a row now pins it to [`lca_ext_abi::ABI_VERSION`] by
/// exact equality instead of trusting it.
pub const SUPPORTED_ABI_WINDOW: &str = "0.6..=0.7, plus the 1.0 freeze line";

/// Default per-call fuel for production hosts (gh #236, re-measured gh #614).
///
/// Measured 2026-11-24 on a 4-core x86_64 box against the shipped Antigravity
/// component - `list-models` over a loopback catalog, warm guest, fuel read back
/// from the host (`WasmExtension::last_call_fuel`):
///
/// | catalog              | before gh #614 | after   |
/// |----------------------|----------------|---------|
/// | 12 KiB / 32 models   | 3.84M          | 2.41M   |
/// | 25 KiB / 64 models   | 7.88M          | 4.94M   |
/// | 49 KiB / 128 models  | 16.91M         | **10.21M** |
/// | 100 KiB / 256 models | 35.37M         | 21.00M  |
///
/// 25M lists a 128-model catalog with a **2.45x** margin - 1.22x even at half the
/// budget, which is the margin row's assertion - and covers ~145 KiB / ~370
/// models. That is the "~150 KiB" this comment claimed when gh #236 wrote it;
/// what it *recorded* (`~1.5M` at 32 models, `~6M` at 128) described the
/// component from before gh #241's catalog grouping, which landed three days
/// after that fixture refresh. Grouping is real work (46% of the listing's
/// cost), and inside it the sort re-lowercased and re-parsed both ids on every
/// comparison while the group lookup scanned the vector linearly - quadratic in
/// the group count, and ~40% of the total at 128 models. Both are gone, no
/// output changed, and the numbers above are the measurement that says so:
/// `the_listing_cost_per_model_does_not_grow_with_the_catalog` pins the scaling
/// and `ninety_six_extra_models_render_the_golden_rows` the rows.
///
/// Raise only with a new measurement, never blindly: the half-budget row
/// (`a_four_times_catalog_lists_within_the_production_fuel_budget`) proves this
/// budget still lists a 4x catalog today.
pub const DEFAULT_FUEL_PER_CALL: u64 = 25_000_000;

/// Resource limits applied to every call, resolved from the manifest and
/// clamped to host maximums (`docs/flows.md`).
#[derive(Debug, Clone)]
pub struct ExtensionLimits {
    /// Linear memory ceiling per instance.
    pub memory_bytes: usize,
    /// Fuel budget for one call.
    pub fuel_per_call: u64,
    /// Extension log messages above this many bytes truncate (FR-EXT-10).
    pub log_limit_bytes: usize,
}

/// What every load needs from the host: where scopes resolve, how user
/// approval is asked, and which project's grant store holds it.
pub struct HostEnvironment {
    /// Scope roots; `private` is the base, each extension gets a
    /// subdirectory inside it (capability catalog).
    pub roots: ScopeRoots,
    /// The approval prompt (TUI modal, headless deny, scripted in tests).
    pub prompt: Arc<Mutex<dyn PermissionPrompt>>,
    /// The dialog prompter (gh #124): host-rendered questions backing
    /// the `ui-dialogs` import. Empty denies (the headless contract);
    /// the interface installs the live one per session.
    pub dialogs: SharedDialogs,
    /// The user grant store (ADR-0006).
    pub grant_store: Arc<Mutex<GrantStore>>,
    /// The current project, keyed into the grant store by canonical path.
    pub project: PathBuf,
    /// Permission proposals from a trusted project file.
    pub proposals: Option<Proposals>,
}

/// Something wrong with one call.
#[derive(Debug, thiserror::Error)]
pub enum CallError {
    /// The extension is disabled for the session (FR-EXT-3, FR-EXT-5).
    #[error("extension is disabled for this session")]
    Disabled,
    /// The call trapped; the extension is now disabled (FR-EXT-3).
    ///
    /// Gh #403 gap 5: the payload is a **class**, not the runtime's text. The
    /// rendered message names the extension (added by `to_dispatch`, which has the
    /// handle), the class, and what to do - and never the guest's own strings.
    /// A wasmtime trap message can carry a guest-internal path or constant
    /// (`unreachable` reading, a module name, a memory address), and the standing
    /// secrets rule is that a hidden detail must not land in scrollback. The raw
    /// text is kept on [`TrapDetail`] for `LCA_DEBUG` and the session log, where a
    /// developer asked for it.
    #[error("{0}")]
    Trap(TrapDetail),
    /// The fuel budget ran out (FR-EXT-4).
    #[error("fuel budget exhausted")]
    FuelExhausted,
    /// Epoch interruption cancelled the call (FR-CONC-1).
    #[error("call cancelled")]
    Cancelled,
    /// The memory ceiling was hit; the extension is now disabled
    /// (FR-EXT-5).
    #[error("memory limit exceeded")]
    MemoryLimit,
    /// The guest's arguments failed the host's shape check.
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
    /// An extension's declaration cannot be read: a spec field the host must
    /// parse (gh #353's `output-schema`) is not what it claims to be. A defect
    /// in the extension, refused where the spec is read rather than carried as a
    /// no-op - a declaration the host silently ignores is worse than none.
    #[error("{0}")]
    BadDeclaration(String),
    /// A provider login submission failed (ADR-0033).
    #[error("login failed: {0}")]
    LoginFailed(String),
    /// The guest answered with a capability-level failure of its own (gh
    /// #363): a `serve-http` handler that refused or reported an internal
    /// problem. Carried rather than pre-formatted so the caller can act on the
    /// variant - the listener puts the text in a 500 body, and a refusal keeps
    /// its `NotGranted` shape.
    #[error("{0}")]
    GuestReason(CapabilityError),
}

type HostLinker = Linker<HostState>;

struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
    logs: Arc<Mutex<Vec<String>>>,
    log_limit: usize,
    cap: Arc<Capabilities>,
    dialogs: SharedDialogs,
    /// The tool registry surface (gh #77): installed per handle by
    /// the running turn, read by the `tools` import from blocking
    /// threads. Empty outside a turn; the import refuses without it.
    tools_view: Arc<Mutex<Option<Arc<dyn lca_ext_abi::ToolsRegistryView>>>>,
    /// The tool call executing on this store, when a guest calls the
    /// `tools` import: its id parents the nested call (gh #77).
    executing_call: Option<String>,
    /// Whether this component declares the single-tool `tool` world
    /// (gh #302). A `net` request from such a component is a
    /// user-initiated tool call - the model chose the URL - so an
    /// ungranted host asks for the ad hoc grant instead of dead-ending
    /// (`net_request_asking`). Every other world keeps the plain deny:
    /// a provider's model-discovery or login probe must never pop a
    /// modal nobody triggered.
    ///
    /// This is the same manifest-driven branch the host already makes
    /// for `provider` (`declares_provider`), not a name check: it says
    /// which world the call came from, which is exactly what "the
    /// model chose this" means.
    tool_world_call: bool,
    /// This call's cancellation scope (gh #627). `None` only between the
    /// store's creation and its first `arm`, which is a window no guest code
    /// runs in; the epoch callback treats it as "not cancelled".
    scope: Option<Arc<CallScope>>,
    /// Whether this workspace is trusted, asked live (gh #634): the `trust`
    /// import's answer. A closure over the grant store, not a bool captured at
    /// load, because a `/trust` decision mid-session must reach the next
    /// request - a frozen bit would leave an untrusted repo's files out for the
    /// rest of the session, and a newly trusted one's in never.
    trusted: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Which `notify-once` notices this extension has already raised (gh #634).
    /// Per **extension**, not per store: a trap evicts the store and must not
    /// resurrect a notice the user has already read.
    notices: Arc<Mutex<NoticeLedger>>,
}

/// The live trust answer a component's `trust` import reads (gh #634).
///
/// A closure over the grant store, not a `bool` captured at load: a `/trust`
/// decision mid-session must reach the next request, and a frozen bit would keep
/// an untrusted repo's files out for the rest of the session and a newly trusted
/// one's in never.
fn trust_source(env: &HostEnvironment) -> Arc<dyn Fn() -> bool + Send + Sync> {
    let store = env.grant_store.clone();
    let project = env.project.clone();
    Arc::new(move || lca_permissions::GrantStore::is_trusted_here(&lock(&store), &project))
}

/// The `notify-once` ledger (gh #634).
///
/// Deduplicated by key, and capped: an extension may raise at most
/// [`MAX_NOTICE_KEYS`] distinct notices per session, so a guest cannot turn the
/// one-line channel into a wall of text.
#[derive(Default)]
struct NoticeLedger {
    seen: std::collections::HashSet<String>,
}

impl NoticeLedger {
    /// Whether this notice should be raised now (gh #634): `true` the first time
    /// a key is seen, `false` for a repeat or once the cap is reached.
    fn admit(&mut self, key: &str) -> bool {
        let known = self.seen.contains(key);
        if !known && self.seen.len() >= MAX_NOTICE_KEYS {
            return false;
        }
        self.seen.insert(key.to_string())
    }
}

/// How many distinct `notify-once` keys one extension may use per session.
const MAX_NOTICE_KEYS: usize = 4;

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// One engine per loaded extension (#150): a shared engine's global
/// epoch bump traps every executing guest, so each extension gets its
/// own engine and its own epoch counter, and a cancel reaches only its
/// target. Construction is load-time (the component compile dominates
/// it); fuel budgets and epoch deadlines are per-store either way, so
/// nothing else changes shape.
///
/// # Errors
///
/// [`LoadError::Link`] when wasmtime refuses the configuration. Gh #553: this
/// used to `expect`, and release builds set `panic = "abort"`, so a refused
/// engine configuration aborted the process instead of failing the one load.
fn build_engine() -> Result<Engine, LoadError> {
    let mut config = wasmtime::Config::new();
    config.wasm_component_model(true);
    config.consume_fuel(true);
    config.epoch_interruption(true);
    Engine::new(&config)
        .map_err(|err| LoadError::Link(format!("wasmtime engine setup failed: {err}")))
}

/// The host: limits and environment shared by every extension load.
/// Epoch scopes are per extension (see `build_engine`), never shared.
pub struct ExtHost {
    limits: ExtensionLimits,
    env: Arc<HostEnvironment>,
    /// The host environment the `env` capability resolves against (gh #170).
    /// `None` means the real process environment, which is what a running
    /// host uses; a test supplies a map so a grant can be exercised without
    /// mutating the process-wide environment (which is unsafe across parallel
    /// tests and would make every row depend on every other row).
    env_vars: Option<BTreeMap<String, String>>,
    /// The session's freshness record every engine this host builds shares
    /// (gh #628). `None` keeps each engine's own.
    freshness: Option<Arc<lca_tools::FileFreshnessTracker>>,
}

impl ExtHost {
    /// Build the host with its resource limits and environment.
    pub fn new(limits: ExtensionLimits, env: Arc<HostEnvironment>) -> ExtHost {
        ExtHost {
            limits,
            env,
            env_vars: None,
            freshness: None,
        }
    }

    /// Share the session's file-freshness record with every engine this host
    /// builds (gh #628).
    ///
    /// The `fs` capability and the built-in `edit` must consult **one** table:
    /// with two, a read through `fs_read` was invisible to `edit` and a session's
    /// reads leaked into the next session's. `None` (the default) leaves each
    /// engine with its own instance and the gate off, which is what an
    /// extension-only host without a session should do.
    pub fn with_freshness(mut self, freshness: Arc<lca_tools::FileFreshnessTracker>) -> ExtHost {
        self.freshness = Some(freshness);
        self
    }

    /// Resolve the `env` capability against a supplied map instead of the
    /// process environment (gh #170). Tests use this so a grant is exercised
    /// by the row that cares about it, rather than by a process-wide variable
    /// every parallel row would also see.
    pub fn with_env_vars(mut self, vars: BTreeMap<String, String>) -> ExtHost {
        self.env_vars = Some(vars);
        self
    }

    /// The resolved limits new stores get.
    pub fn limits(&self) -> &ExtensionLimits {
        &self.limits
    }

    /// One opt-in hooks world (gh #45): instantiate its pre when the
    /// manifest declares it, so a guest that never heard of the world
    /// loads exactly as before.
    fn hooks_pre<T>(
        pre: &wasmtime::component::InstancePre<HostState>,
        worlds: &[String],
        world: &str,
        construct: impl FnOnce(
            wasmtime::component::InstancePre<HostState>,
        ) -> Result<T, wasmtime::Error>,
    ) -> Result<Option<T>, LoadError> {
        worlds
            .iter()
            .any(|declared| declared == world)
            .then(|| construct(pre.clone()).map_err(LoadError::link))
            .transpose()
    }

    /// Load an extension: validate the manifest (identity, capabilities,
    /// ABI window), resolve its grants, then link and probe-instantiate
    /// so a broken component fails here, before the first input
    /// (FR-EXT-1, FR-EXT-2, FR-EXT-8, `docs/flows.md`).
    pub fn load(&mut self, wasm: &[u8], manifest_text: &str) -> Result<WasmExtension, LoadError> {
        let manifest = Manifest::parse(manifest_text)?;
        if !manifest.abi_in_window() {
            return Err(LoadError::AbiUnsupported {
                declared: manifest.abi.clone(),
                window: SUPPORTED_ABI_WINDOW,
            });
        }

        // Gh #456: the grant set comes from the manifest's one mapping, which
        // is the same call `lca-cli`'s native provider path makes. The set is
        // byte-identical to the hand-written literal this replaced - the
        // equality row in `tests/regressions/456-*` proves it field by field -
        // and a future grant field can no longer be added to one path only.
        // `adhoc_net` is empty here by construction: the install flow attaches
        // ad hoc grants (FR-PERM-16) from user consent, never a manifest.
        let mut cap = Capabilities::new(
            manifest.name.clone(),
            manifest.capability_grants(),
            self.env.roots.clone(),
            self.env.prompt.clone(),
            self.env.grant_store.clone(),
            self.env.project.clone(),
            self.env.proposals.clone(),
        );
        // ADR-0030/0032: the extension's own `resources/` bag, served from
        // the installed package directory. `None` when the package ships
        // none, so an extension without a bag lists empty rather than
        // erroring on a missing root. The seam is the same one a compiled-in
        // extension's embedded table uses.
        let resource_dir = self
            .env
            .roots
            .state_dir
            .join("extensions")
            .join(&manifest.name)
            .join("resources");
        if resource_dir.is_dir() {
            cap.set_resources(ResourceSource::Dir(resource_dir));
        }
        // Gh #628: the session's freshness record, so `fs_read`/`fs_write` obey
        // the same rule as the built-in tools.
        if let Some(freshness) = &self.freshness {
            cap.set_freshness(freshness.clone());
        }
        let cap = Arc::new(cap);

        // Which worlds the manifest declares, resolved once (gh #288) so the
        // linking path below never compares a world *string* - a literal there
        // was a second copy of the vocabulary and a typo in it would have been a
        // silent no-op that validation could not catch.
        let declared: Vec<lca_ext_abi::World> = manifest
            .worlds
            .iter()
            .filter_map(|world| lca_ext_abi::parse_world(world))
            .collect();
        // Resource limits come from the manifest, clamped to the
        // host's maxima (flows.md); a manifest without `limits` gets
        // the host's own values (the hints are optional).
        let effective_limits = match manifest.limits {
            Some(requested) => ExtensionLimits {
                memory_bytes: requested.memory_bytes.min(self.limits.memory_bytes),
                fuel_per_call: requested.fuel_per_call.min(self.limits.fuel_per_call),
                log_limit_bytes: self.limits.log_limit_bytes,
            },
            None => self.limits.clone(),
        };
        // Gh #170: resolve the declared `env` grant now, at load, so a bad
        // manifest fails before the first call and the values are a
        // load-time fact rather than something a guest can widen later.
        // A manifest with no `env` capability resolves to an empty map.
        let granted_env = match &self.env_vars {
            Some(vars) => env_grant::declared_env(manifest_text, vars)?,
            None => env_grant::declared_env_from_process(manifest_text)?,
        };
        let engine = build_engine()?;
        let component =
            wasmtime::component::Component::new(&engine, wasm).map_err(LoadError::link)?;
        let mut linker: HostLinker = Linker::new(&engine);
        // Gh #553: every `add_to_linker` below returns `Result` and reports a
        // duplicate definition - a programming error, but one that reached a
        // `panic = "abort"` in release builds. `LoadError::Link` already exists
        // for "linking failed", so a collision now fails this load only.
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|err| LoadError::Link(format!("wasi imports: {err}")))?;
        Tool::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
            .map_err(|err| LoadError::Link(format!("world imports: {err}")))?;
        // The compaction world always imports `completion`; like every
        // capability interface it links in a denied state until the
        // manifest declares it (FR-PERM-3), so this is unconditional
        // and the grant does the gating (`log` is already defined by
        // the tool world above). It must be defined before
        // `instantiate_pre` validates the component against the linker.
        lca_ext_abi::host::compaction::lca::host::completion::add_to_linker::<_, HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|err| LoadError::Link(format!("completion imports: {err}")))?;
        // Gh #634: the `context-transform` world's trust answer and one-line
        // notice. Imported by that world alone, so nothing else's
        // `add_to_linker` defines it; always granted (asking whether the
        // workspace is trusted is not a consent-gated act), so there is no grant
        // to check here. The notice is capped and deduplicated host-side.
        lca_ext_abi::host::context_transform::lca::host::trust::add_to_linker::<_, HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|err| LoadError::Link(format!("trust imports: {err}")))?;
        // Gh #354 (ADR-0052): the `command` world's session-turn feed. It is
        // imported by that world alone, so nothing else's `add_to_linker` would
        // define it, and it must be defined before `instantiate_pre` validates
        // the component. Always granted, so there is no grant to check here -
        // the bound is the engine's (`lca_tools::MAX_TURNS`).
        lca_ext_abi::host::command::lca::host::session_turns::add_to_linker::<_, HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|err| LoadError::Link(format!("session-turns imports: {err}")))?;
        // The provider world's remaining imports link unconditionally, in a
        // denied state until the manifest declares them - the same rule the
        // compaction world's `completion` follows (FR-PERM-3). A component
        // that references them keeps them in its import section even when
        // the manifest declares only the tool world (the conformance probe
        // is exactly that), so the grant does the gating, not the linker.
        {
            use lca_ext_abi::host::provider::lca::host as provider_host;
            // `net` is NOT added here since gh #302: the `tool` world imports
            // it now, so `Tool::add_to_linker` above already defines it, and
            // adding the provider world's copy again is the same interface
            // name registered twice ("map entry `request` defined twice").
            // Both worlds' `net` interfaces are generated from the one
            // `wit/deps/lca-host/capabilities.wit`, so the tool-world entry
            // satisfies a provider-world import as well.
            provider_host::oauth::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                .map_err(|err| LoadError::Link(format!("oauth imports: {err}")))?;
            provider_host::credentials::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                .map_err(|err| LoadError::Link(format!("credentials imports: {err}")))?;
        }
        let declares_provider = declared.contains(&lca_ext_abi::World::Provider);
        let pre = linker
            .instantiate_pre(&component)
            .map_err(LoadError::link)?;
        let hooks_message = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-message",
            lca_ext_abi::host::hooks_message::HooksMessagePre::new,
        )?;
        let hooks_tool_call = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-tool-call",
            lca_ext_abi::host::hooks_tool_call::HooksToolCallPre::new,
        )?;
        let hooks_tool_result = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-tool-result",
            lca_ext_abi::host::hooks_tool_result::HooksToolResultPre::new,
        )?;
        let hooks_stream = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-stream",
            lca_ext_abi::host::hooks_stream::HooksStreamPre::new,
        )?;
        let hooks_settle = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-settle",
            lca_ext_abi::host::hooks_settle::HooksSettlePre::new,
        )?;
        let hooks_compaction = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-compaction",
            lca_ext_abi::host::hooks_compaction::HooksCompactionPre::new,
        )?;
        let hooks_cache = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-cache",
            lca_ext_abi::host::hooks_cache::HooksCachePre::new,
        )?;
        let hooks_trust = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-trust",
            lca_ext_abi::host::hooks_trust::HooksTrustPre::new,
        )?;
        let tool = declared
            .contains(&lca_ext_abi::World::Tool)
            .then(|| ToolPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let tool_catalog = declared
            .contains(&lca_ext_abi::World::ToolCatalog)
            .then(|| {
                lca_ext_abi::host::tool_catalog::ToolCatalogPre::new(pre.clone())
                    .map_err(LoadError::link)
            })
            .transpose()?;
        let command = declared
            .contains(&lca_ext_abi::World::Command)
            .then(|| {
                lca_ext_abi::host::command::CommandPre::new(pre.clone()).map_err(LoadError::link)
            })
            .transpose()?;
        let provider = declares_provider
            .then(|| ProviderPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let hooks = declared
            .contains(&lca_ext_abi::World::Hooks)
            .then(|| lca_ext_abi::host::hooks::HooksPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let compaction = declared
            .contains(&lca_ext_abi::World::Compaction)
            .then(|| CompactionPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let context_transform = declared
            .contains(&lca_ext_abi::World::ContextTransform)
            .then(|| ContextTransformPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let serve_http = declared
            .contains(&lca_ext_abi::World::ServeHttp)
            .then(|| {
                lca_ext_abi::host::serve_http::ServeHttpPre::new(pre.clone())
                    .map_err(LoadError::link)
            })
            .transpose()?;
        let ui = declared
            .contains(&lca_ext_abi::World::Ui)
            .then(|| UiPre::new(pre).map_err(LoadError::link))
            .transpose()?;

        Ok(WasmExtension {
            inner: Arc::new(Inner {
                engine,
                name: manifest.name,
                worlds: manifest.worlds.clone(),
                tool,
                tool_catalog,
                command,
                hooks,
                provider,
                compaction,
                context_transform,
                ui,
                serve_http,
                ui_regions: manifest.ui_regions.clone(),
                declared_specs: Mutex::new(std::collections::HashMap::new()),
                manifest_text: manifest_text.to_string(),
                granted_env,
                limits: effective_limits,
                enabled: Arc::new(AtomicBool::new(true)),
                in_flight: AtomicU64::new(0),
                last_fuel: AtomicU64::new(NO_CALL_YET),
                interrupt_traps: AtomicU64::new(0),
                turn_cancel: AtomicBool::new(false),
                scopes: LiveScopes::default(),
                epoch: AtomicU64::new(0),
                cache: Mutex::new(InstanceCache::default()),
                driver: driver::Driver::new(),
                logs: Arc::new(Mutex::new(Vec::new())),
                cap,
                dialogs: self.env.dialogs.clone(),
                trusted: trust_source(&self.env),
                notices: Arc::new(Mutex::new(NoticeLedger::default())),
                tools_view: Arc::new(Mutex::new(None)),
                hooks_message,
                hooks_tool_call,
                hooks_tool_result,
                hooks_stream,
                hooks_settle,
                hooks_compaction,
                hooks_cache,
                hooks_trust,
            }),
        })
    }
}

/// All pieces one loaded extension needs; behind an `Arc` so every
/// component call can run on its own blocking thread with a cloned
/// handle (synchronous WASI only works where no runtime is polling,
/// ADR-0014).
struct Inner {
    engine: Engine,
    name: String,
    worlds: Vec<String>,
    /// The `env` grant resolved at load (gh #170): the manifest's declared
    /// names, intersected with what the host actually has. Applied to every
    /// store this extension builds, so the enforcement is context
    /// construction rather than a check the guest could reach around. Empty
    /// for a manifest that declares no `env`, which is the pre-#170
    /// behaviour exactly.
    granted_env: BTreeMap<String, String>,
    tool: Option<ToolPre<HostState>>,
    /// The multi-tool suite (gh #77): instantiated when the manifest
    /// declares `tool-catalog`. A guest declaring both worlds serves
    /// every suite tool through the catalog; the single-tool world
    /// stays the legacy path.
    tool_catalog: Option<lca_ext_abi::host::tool_catalog::ToolCatalogPre<HostState>>,
    /// One pre-instance per new hooks world (gh #45), each opt-in by
    /// manifest declaration; the six-point `hooks` world is untouched.
    hooks_message: Option<lca_ext_abi::host::hooks_message::HooksMessagePre<HostState>>,
    hooks_tool_call: Option<lca_ext_abi::host::hooks_tool_call::HooksToolCallPre<HostState>>,
    hooks_tool_result: Option<lca_ext_abi::host::hooks_tool_result::HooksToolResultPre<HostState>>,
    hooks_stream: Option<lca_ext_abi::host::hooks_stream::HooksStreamPre<HostState>>,
    hooks_settle: Option<lca_ext_abi::host::hooks_settle::HooksSettlePre<HostState>>,
    hooks_compaction: Option<lca_ext_abi::host::hooks_compaction::HooksCompactionPre<HostState>>,
    hooks_cache: Option<lca_ext_abi::host::hooks_cache::HooksCachePre<HostState>>,
    hooks_trust: Option<lca_ext_abi::host::hooks_trust::HooksTrustPre<HostState>>,
    /// The `serve-http` world (gh #363, ADR-0049): instantiated when the
    /// manifest declares it, so the host's listener has something to call.
    serve_http: Option<lca_ext_abi::host::serve_http::ServeHttpPre<HostState>>,
    command: Option<lca_ext_abi::host::command::CommandPre<HostState>>,
    hooks: Option<lca_ext_abi::host::hooks::HooksPre<HostState>>,
    provider: Option<ProviderPre<HostState>>,
    compaction: Option<CompactionPre<HostState>>,
    context_transform: Option<ContextTransformPre<HostState>>,
    ui: Option<UiPre<HostState>>,
    /// The manifest's granted ui regions (the host only asks these).
    ui_regions: Vec<lca_protocol::UiRegion>,
    /// The tool specs this host declared, by name (gh #353, ADR-0053): written
    /// by `tool_specs()` on every re-plan and read by the two result crossings,
    /// so a structured result is validated against **the declaration the model
    /// saw** rather than a fresh re-read of the guest. Empty until the registry
    /// first asks, which is when nothing can have run yet.
    declared_specs: Mutex<std::collections::HashMap<String, lca_protocol::ToolSpec>>,
    /// The `extension.toml` text this handle loaded with (gh #157):
    /// the host reads manifest-declared provider needs off it.
    manifest_text: String,
    limits: ExtensionLimits,
    enabled: Arc<AtomicBool>,
    logs: Arc<Mutex<Vec<String>>>,
    cap: Arc<Capabilities>,
    /// The dialog prompter (gh #124): cloned into every store so the
    /// `ui-dialogs` import answers through the session's live slot.
    dialogs: SharedDialogs,
    /// The tool registry surface (gh #77): the running turn
    /// installs it per handle; every store shares the slot, so the
    /// `tools` import lists, activates, and nests through it.
    tools_view: Arc<Mutex<Option<Arc<dyn lca_ext_abi::ToolsRegistryView>>>>,
    /// Gh #634: the trust answer every store asks (see [`HostState::trusted`]).
    trusted: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Gh #634: the extension's `notify-once` ledger, shared across stores.
    notices: Arc<Mutex<NoticeLedger>>,
    /// Calls currently inside the guest: incremented the moment the
    /// component is instantiated and the run begins, decremented when
    /// it returns. Cancellation semantics are about interrupting a
    /// *running* call, so a test that must know the guest is running
    /// (rather than still building its store) watches this.
    in_flight: AtomicU64,
    /// Fuel the guest consumed on the most recent completed call, or
    /// [`NO_CALL_YET`]. Written once per check-in (every world's), so a
    /// budget row can read the number the *shipped* path charged instead
    /// of binary-searching the limit (gh #614).
    last_fuel: AtomicU64,
    /// Guests that trapped on the epoch a cancel bumps (gh #190), counted where
    /// the trap kind is known: [`Inner::classify`] is the one place every failed
    /// call passes through, and `Trap::Interrupt` is the trap a cancel produces.
    ///
    /// Monotonic since the extension loaded, like `last_fuel`'s neighbour
    /// `denials` - a reader takes a delta around the cancel it is asserting. The
    /// number exists because the *turn-level* effect of a cancel (a cancelled
    /// stop reason) is the same whether the guest trapped or the cancel merely
    /// arrived before the guest started, and the row that owns FR-CONC-1 has to
    /// tell those two apart to claim what it says it claims.
    interrupt_traps: AtomicU64,
    /// Whether **the current turn** is cancelled (gh #627): set by
    /// `interrupt`, cleared by `turn_started`, inherited only by a
    /// [`CallKind::Turn`] scope that starts while it stands.
    ///
    /// This is what keeps the 2026-10-01 Windows hang fixed without the old
    /// extension-wide latch: a cancel that races a turn call's setup still
    /// reaches that call, because the call is part of the turn. An out-of-turn
    /// world that starts in the same window does not inherit it, which is the
    /// brick gh #627 is about.
    turn_cancel: AtomicBool,
    /// The call scopes that are live now (gh #627). `interrupt` marks the
    /// turn-scoped ones; a finished call removes its own entry.
    scopes: LiveScopes,
    /// The engine's epoch as the host has driven it (gh #627).
    ///
    /// Wasmtime bumps an epoch but does not expose the current value, and a
    /// scope has to record *which* epoch it armed against - that is the whole
    /// reason a bump older than the scope cannot reach it. One counter, bumped
    /// by [`Inner::bump_epoch`] at every site that bumps the engine, is that
    /// record; `WasmExtension::epoch` and the scope rows read it.
    epoch: AtomicU64,
    /// #103: one live guest per world (the store owning its linear
    /// memory plus the instance bound to it). See `instance_cache`.
    cache: Mutex<InstanceCache>,
    /// Gh #286: the one long-lived thread that runs every synchronous call, so
    /// a per-frame `render` does not spawn a thread per frame. See `driver`.
    driver: driver::Driver,
}

/// [`WasmExtension::last_call_fuel`]'s "no call has completed" value.
const NO_CALL_YET: u64 = u64::MAX;

impl Inner {
    /// Record what this call consumed, at the one point every world passes
    /// through on its way back into the cache: `fuel_per_call` minus what the
    /// store has left. A call that trapped never checks in (the cache was
    /// cleared), so the previous reading survives a trap rather than becoming
    /// a number nobody can explain.
    fn record_fuel(&self, store: &Store<HostState>) {
        if let Ok(remaining) = store.get_fuel() {
            self.last_fuel.store(
                self.limits.fuel_per_call.saturating_sub(remaining),
                Ordering::Relaxed,
            );
        }
    }

    /// Count this call as inside the guest until the guard drops -
    /// including on the error and panic paths, which is exactly when
    /// the count must go back down.
    fn in_flight_guard(&self) -> InFlightGuard<'_> {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        InFlightGuard { inner: self }
    }

    /// Advance the engine's epoch and the host's record of it, together.
    ///
    /// Every bump site goes through here (gh #627): a scope records the epoch
    /// it armed against, and two counters that could disagree would make that
    /// record a guess.
    fn bump_epoch(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.engine.increment_epoch();
    }

    fn disable(&self) {
        self.enabled.store(false, Ordering::SeqCst);
        // #103: a disabled extension never serves from a stale guest.
        lock(&self.cache).clear();
    }

    /// Reset a store for another call: a fresh scope, full fuel, an epoch
    /// deadline installed from the epoch the scope saw, and no parent call.
    /// `build_store` runs this same tail for a fresh store, so both paths arm
    /// identically (#103's per-guest epoch accounting).
    ///
    /// `kind` is the call site's declaration (gh #627): only a turn-scoped call
    /// inherits a turn that is already cancelled, and only turn-scoped scopes are
    /// marked by `interrupt`. The deadline is **always** `current + 1`, never
    /// measured from a latch: a world that starts after a cancel starts clean.
    fn arm(&self, store: &mut Store<HostState>, kind: CallKind) -> Result<(), CallError> {
        // One epoch tick of grace: with epoch interruption enabled a store
        // starts already past its deadline, so give every store one tick and
        // let cancellation consume it (ADR-0014: the host, not the guest,
        // decides when the deadline passes).
        let turn_cancelled = self.turn_cancel.load(Ordering::SeqCst);
        let scope = self
            .scopes
            .begin(kind, turn_cancelled, || self.epoch.load(Ordering::SeqCst));
        let inherited = scope.is_cancelled();
        // The epoch the scope armed against is recorded before the deadline is
        // installed, so the two cannot disagree: `set_epoch_deadline(1)` means
        // "one tick past the epoch I just read".
        store.set_epoch_deadline(1);
        store.data_mut().scope = Some(scope);
        store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(|err| CallError::InvalidArguments(err.to_string()))?;
        // A cached store may carry the previous call's parent: the `tools`
        // import must never parent across calls (gh #77).
        store.data_mut().executing_call = None;
        // A turn call that starts while its turn is already cancelled has
        // inherited the cancel, and no bump is coming for it (the interrupt that
        // cancelled the turn has already run). Bump once so the trap lands at
        // the guest's first checkpoint - the 2026-10-01 hang, scoped to the turn
        // that caused it.
        if inherited {
            self.bump_epoch();
        }
        Ok(())
    }

    /// Finish the call's scope: its bit is cleared and its entry drops out of
    /// the live list, so a cancel that arrives afterwards cannot mark a call that
    /// is over (gh #627).
    fn finish_scope(&self, store: &mut Store<HostState>) {
        let scope = store.data_mut().scope.take();
        if let Some(scope) = scope {
            self.scopes.finish(&scope);
        }
    }

    fn build_store(&self, kind: CallKind) -> Result<Store<HostState>, CallError> {
        if !self.enabled.load(Ordering::SeqCst) {
            return Err(CallError::Disabled);
        }
        // Gh #170: the only variables this component can see are the ones the
        // manifest declared and the host has. Never the ambient environment -
        // not even `PATH` - because a forwarded `PATH` is both an information
        // leak and a native/WASM mode difference nobody would expect.
        let mut wasi_builder = wasmtime_wasi::WasiCtx::builder();
        for (name, value) in &self.granted_env {
            wasi_builder.env(name, value);
        }
        let wasi = wasi_builder.build();
        let mut store = Store::new(
            &self.engine,
            HostState {
                wasi,
                table: ResourceTable::new(),
                limits: StoreLimitsBuilder::new()
                    .memory_size(self.limits.memory_bytes)
                    .build(),
                logs: self.logs.clone(),
                log_limit: self.limits.log_limit_bytes,
                cap: self.cap.clone(),
                dialogs: self.dialogs.clone(),
                trusted: self.trusted.clone(),
                notices: self.notices.clone(),
                tools_view: self.tools_view.clone(),
                executing_call: None,
                tool_world_call: self
                    .worlds
                    .iter()
                    .any(|world| lca_ext_abi::parse_world(world) == Some(lca_ext_abi::World::Tool)),
                scope: None,
            },
        );
        store.limiter(|state| &mut state.limits);
        // Gh #627: **the scope decides**, not the extension. An epoch bump
        // reaches this store wherever it runs; answering `Interrupt` only when
        // this call's own scope says so is what keeps a cancel from trapping a
        // sibling call, and what makes a cancel that landed before this call
        // harmless (the epoch it armed against is already past that bump).
        store
            .epoch_deadline_callback(|ctx| Ok(scope::deadline_action(ctx.data().scope.as_deref())));
        self.arm(&mut store, kind)?;
        Ok(store)
    }
}

/// One loaded extension (ADR-0019's handle for the WASM mode).
#[derive(Clone)]
pub struct WasmExtension {
    inner: Arc<Inner>,
}

/// Run blocking component work on the runtime's blocking pool. A panic in the
/// host glue is caught here and disables the extension rather than the caller
/// on unwind builds; the release profile sets `panic = "abort"`, so there a
/// host panic is fatal and this guard is a test/debug safety net. Guest traps
/// are ordinary `Error`s and are handled regardless (FR-EXT-3).
async fn pool_call<T: Send + 'static>(
    inner: Arc<Inner>,
    work: impl FnOnce(&Inner) -> Result<T, CallError> + Send + 'static,
) -> Result<T, CallError> {
    let inner2 = inner.clone();
    match tokio::task::spawn_blocking(move || work(&inner2)).await {
        Ok(result) => result,
        Err(_) => {
            inner.disable();
            // Gh #403 gap 5: a panic in the **host glue** is LCA's fault, not the
            // extension's. The message says so - a matcher that blamed the guest here
            // would send the user to disable the wrong thing.
            Err(CallError::Trap(TrapDetail::host_panic(
                "host call panicked".to_string(),
            )))
        }
    }
}

impl WasmExtension {
    /// Run blocking component work on a dedicated thread: synchronous
    /// WASI blocks on the ambient handle, which only exists where no
    /// runtime is polling (ADR-0014's blocking-region rule). A panic in the
    /// host glue is caught on unwind builds (the release profile aborts, so
    /// there it is fatal) and disables the extension rather than the caller.
    fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner) -> Result<T, CallError> + Send + 'static,
    ) -> Result<T, CallError> {
        // Gh #286: one driver thread per extension, not one thread per call.
        // This used to be `std::thread::spawn(..).join()`, which minted and
        // reaped a thread for every `render`/`on_event` - i.e. per TUI frame.
        // See `driver` for why a thread is still needed and why this cannot
        // deadlock.
        self.inner.driver.call(&self.inner, work)
    }

    /// The async twin: same work on the runtime's blocking pool.
    async fn on_blocking_pool<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner) -> Result<T, CallError> + Send + 'static,
    ) -> Result<T, CallError> {
        pool_call(self.inner.clone(), work).await
    }

    /// The extension's identity.
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    // (The `engine()` accessor is gone as of gh #627: a bare epoch bump is no
    // longer a cancel - each store's deadline callback asks its own call's
    // scope - so a test that reached for the engine was reaching for a
    // mechanism the product no longer has. `interrupt()` is the cancel, and
    // `epoch()` reports the counter it drives.)

    /// Whether it is still enabled for this session (FR-EXT-7's data, and
    /// the disable bit FR-EXT-3/5 set).
    pub fn is_enabled(&self) -> bool {
        self.inner.enabled.load(Ordering::SeqCst)
    }

    /// Everything this extension logged through the always-granted import,
    /// already truncated at the configured limit (FR-EXT-10).
    pub fn captured_logs(&self) -> Vec<String> {
        lock(&self.inner.logs).clone()
    }

    /// Every capability attempt this extension was refused (FR-EXT-9's
    /// data; `lca ext info` prints the count in Phase 5).
    pub fn denials(&self) -> Vec<Denial> {
        self.inner.cap.denials()
    }

    /// How many capability attempts were refused (FR-EXT-9).
    pub fn denial_count(&self) -> usize {
        self.inner.cap.denial_count()
    }

    /// The shared capability engine, for native-mode twins of this
    /// extension's behavior (conformance identity).
    pub fn capabilities(&self) -> Arc<Capabilities> {
        self.inner.cap.clone()
    }

    /// The tool spec the extension registers (blocking; registration-time
    /// or test use).
    pub fn schema(&self) -> Result<ToolSpec, CallError> {
        self.blocking(schema_work)
    }

    /// How many calls are inside the guest right now: the component
    /// is instantiated and running, not still being built. Cancellation
    /// (NFR-29) acts on calls this counter covers.
    pub fn in_flight(&self) -> u64 {
        self.inner.in_flight.load(Ordering::SeqCst)
    }

    /// Fuel the guest consumed on its most recent completed call, or `None`
    /// before the first one (FR-EXT-4's budget, read back).
    ///
    /// The number the **shipped** path charged - `fuel_per_call` minus the
    /// store's remainder at check-in - so a test can assert what a real call
    /// costs instead of binary-searching the limit until it traps. For a
    /// streaming call it is the work done up to the point the store was parked
    /// (each `next` re-arms nothing; the budget is per call), and a call that
    /// trapped records nothing, because it never checks in.
    pub fn last_call_fuel(&self) -> Option<u64> {
        match self.inner.last_fuel.load(Ordering::Relaxed) {
            NO_CALL_YET => None,
            used => Some(used),
        }
    }

    /// The engine epoch the host has driven this extension to (gh #627).
    ///
    /// Wasmtime bumps an epoch but does not expose the current value, so the
    /// host keeps its own record; every bump goes through `Inner::bump_epoch`,
    /// which moves both. A row reads it to say "a cancel with nothing running
    /// does not bump" and "a cancel with a live call bumps once" without timing
    /// anything.
    pub fn epoch(&self) -> u64 {
        self.inner.epoch.load(Ordering::SeqCst)
    }

    /// The epoch the most recent checkout armed against (gh #627): the number a
    /// call's deadline was installed from.
    pub fn last_armed_epoch(&self) -> u64 {
        self.inner.scopes.last_armed_epoch()
    }

    /// Cancellation scopes that are live right now - a call is between its
    /// checkout and its checkin (gh #627).
    pub fn live_scopes(&self) -> usize {
        self.inner.scopes.live_count()
    }

    /// Guests that trapped on the epoch a cancel bumps, since this extension
    /// loaded (gh #190, FR-CONC-1).
    ///
    /// The receipt a cancellation row needs: the turn's stop reason is
    /// `Cancelled` both when the guest trapped and when the cancel simply landed
    /// before the guest started, so a row that asserts only the stop reason does
    /// not prove the trap path ran at all. Read a delta around the cancel under
    /// test - the counter is monotonic, like [`Self::denial_count`].
    ///
    /// What it deliberately does not count: a cancel with no call running (no
    /// guest to trap, and `arm` carries the flag into the next call), and a
    /// guest that stopped for another reason (fuel, a WASI error, a panic) even
    /// if a cancel was also pending.
    pub fn interrupt_traps(&self) -> u64 {
        self.inner.interrupt_traps.load(Ordering::SeqCst)
    }

    /// Execute one call (blocking; tests use this, the loop awaits
    /// `execute_tool`).
    pub fn execute(&self, call: &ToolCall) -> Result<lca_protocol::ToolResult, CallError> {
        let call = call.clone();
        self.blocking(move |inner| execute_work(inner, call))
    }
}

/// One call's failure, in the shape the dispatcher's callers read.
///
/// Gh #403 gap 5: a trap is the case this function exists for. The message a user
/// eventually sees is `ToolResult::error(.., err.to_string())` in
/// `lca-core`'s tool path, so whatever is built here **is** the diagnosis - and it
/// must name the extension (this is the one place the handle is in scope), say what
/// class of failure it was, and offer a command that runs. A trap therefore goes
/// through [`TrapDetail::message`] rather than being formatted as `{extension}:
/// {err}`, which produced `conformance: extension trapped: wasm trap: wasm
/// `unreachable` instruction executed` - the runtime's words, no remedy, and a
/// guest detail in the scrollback.
fn to_dispatch(call_err: CallError, extension: &str) -> DispatchError {
    match call_err {
        CallError::Disabled => DispatchError::Disabled,
        CallError::Trap(detail) => DispatchError::Failed(detail.message(extension)),
        other => DispatchError::Failed(format!("{extension}: {other}")),
    }
}

#[cfg(test)]
mod trust_tests {
    //! Gh #634: the `trust` import's two answers - the live trust bit and the
    //! one-line notice's dedupe - are the seam the untrusted-memory gate depends
    //! on, so each is pinned here rather than only through a component.

    use super::*;

    /// Nothing in these rows asks for permission; the prompt exists because
    /// `HostEnvironment` requires one.
    struct NeverAsked;
    impl lca_permissions::PermissionPrompt for NeverAsked {
        fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
            lca_permissions::Decision::Denied
        }
        fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
            false
        }
    }

    fn environment(tag: &str) -> (HostEnvironment, std::path::PathBuf) {
        let root = lca_testkit::scratch_path(&format!("lca-trust-{tag}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let project = root.join("workspace");
        std::fs::create_dir_all(&project).expect("mkdir workspace");
        let env = HostEnvironment {
            roots: lca_permissions::ScopeRoots {
                workspace: project.clone(),
                private: root.join("private"),
                home_config: root.join("config"),
                temp: root.join("tmp"),
                state_dir: root.join("data"),
            },
            prompt: Arc::new(Mutex::new(NeverAsked)),
            dialogs: lca_permissions::SharedDialogs::default(),
            grant_store: Arc::new(Mutex::new(
                lca_permissions::GrantStore::open(&root.join("grants.json")).expect("store"),
            )),
            project: project.clone(),
            proposals: None,
        };
        (env, project)
    }

    // Verifies: gh #634 - **the trust answer is live.** The closure reads the
    // grant store on every call, so a `/trust` decision mid-session reaches the
    // next request; a captured `bool` would leave an untrusted repo's files out
    // for the whole session and a newly trusted one's in never.
    #[test]
    fn the_trust_answer_follows_the_grant_store() {
        let (env, project) = environment("live");
        let answer = trust_source(&env);
        assert!(!answer(), "a fresh project is untrusted");
        env.grant_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_trusted(&project, true)
            .expect("persist trust");
        assert!(answer(), "trust arrives on the next ask");
        env.grant_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_trusted(&project, false)
            .expect("revoke trust");
        assert!(!answer(), "and revoking it withholds the answer again");
    }

    // Verifies: gh #634 - **`notify-once` is once.** A transform runs on every
    // turn; the ledger keeps its line to one per key, and caps how many distinct
    // keys an extension may use so the channel cannot become a wall of text.
    #[test]
    fn a_notice_is_raised_once_and_the_keys_are_capped() {
        let mut ledger = NoticeLedger::default();
        assert!(ledger.admit("untrusted"), "the first raise goes through");
        assert!(!ledger.admit("untrusted"), "the repeat is dropped");
        for key in 1..MAX_NOTICE_KEYS {
            assert!(ledger.admit(&format!("k{key}")), "within the cap");
        }
        assert!(
            !ledger.admit("one-too-many"),
            "past {MAX_NOTICE_KEYS} distinct keys the host stops raising"
        );
    }
}
