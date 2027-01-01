//! Interactive mode: resolve sessions, provider, and tools, then run the
//! terminal interface against the real agent loop.
//!
//! **The composition root (S1).** `run` builds one `Ui` — the wiring
//! state every closure here used to capture as a local — and then hands the
//! interface exactly three things: its options, its hooks, and its turn
//! runner. The closures are methods on `Ui` (`commands`, `hooks`, `login`),
//! so `run` is orchestration and its helpers stay under the line budget.
//!
//! **This module is a partition, not a single file** (gh #543). Gate 11 caps a
//! file at 1,200 lines and this one reached it, so the parts that answer a
//! question *before* the interface exists moved beside it: `cells.rs` (the live
//! cells and the model/agent-config resolution), `open.rs` (`open`, the initial
//! view, the registry adapters), `prompt_dialogs.rs` (the CLI's own permission
//! and dialog senders), `reload.rs` (`/reload` and the `ui.json` flag), and
//! `tui/hooks.rs` keeps the `UiHooks` literal and the shell/grants seams. Rust
//! lets an inherent `impl` live in any module of the crate, and a `tui/mod.rs`
//! is the same module as a `tui.rs` would be — so the split moves code and never
//! the path a caller names: every name here was reachable at `tui::<name>`
//! before and still is, proven by a compile probe rather than by inspection.

mod attach;
// Gh #408: the live registry adapter for extension autocomplete triggers.
mod autocomplete_triggers;
// Gh #543: the live cells and the model/agent-config resolution.
mod cells;
// Gh #664: the one live registry-change/activation path.
mod activation;
// Gh #601: the `/tree` `s` key's host side (start + poll).
mod branch_summary;
// Gh #411: the `/bug` summary alternative's host worker.
mod bug;
mod close;
mod commands;
mod commands_list;
mod commands_options;
mod native_clipboard;
pub(crate) use attach::stage_initial_attachments;
pub(crate) use commands::settings_text;
pub(crate) use model_select::OfferedCache;
mod display;
mod editor;
mod extman;
mod hooks;
mod hooks_mcp;
mod hub;
pub(crate) use hub::official_source;
mod label_hooks;
pub mod login;
mod login_grant;
mod model_hooks;
mod model_rows;
mod model_select;
// Gh #543: the pre-interface half of the composition root (`open`, the initial
// view, the registry adapters).
mod open;
mod pending_step;
use pending_step::PendingStep;
mod persona;
#[doc(hidden)]
pub use persona::apply_tool_loadout_for_tests;
// Gh #543: the CLI's own prompt surfaces (`SessionPrompt`, `SessionDialogs`).
mod prompt_dialogs;
// `pub(in crate::tui)`, matching the items' own reach: a re-export may not
// widen what it re-exports, and `pub(super)` here would mean the crate root.
pub(in crate::tui) use prompt_dialogs::{SessionDialogs, SessionPrompt};
// Gh #543: `/reload` and the `ui.json` flag it re-reads.
mod reload;
// Gh #397 slice 3: `/config`'s host inventory and rule writer.
mod resources;
mod runner;
mod screen;
mod session_control;
mod session_hooks;
mod settings_inventory;
pub mod startup;
pub mod tmux_doctor;
mod trust_hook;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lca_config::Config;
use lca_core::{AgentConfig, ExtensionRegistry};
use lca_permissions::{GrantStore, Proposals, SharedPrompt};
use lca_provider::Provider;
use lca_session::{Session, SessionStore};
use lca_tools::ToolExecutor;
use lca_ui::{EditorComponentRenderer, RegionInteractor, RegionRenderer, ToolCardRenderer};

use crate::lock;

// Gh #543: the pre-interface helpers moved to `cells.rs`/`open.rs`; re-exported
// here because sibling modules and one test read `super::<name>`, exactly as
// they did when the definitions lived at the bottom of this file.
// `pub(in crate::tui)`: the same reach a private item at this file used to have
// for its descendants, so nothing is widened by the move.
pub(in crate::tui) use cells::{
    adopt_login_identity, agent_config_for, apply_summarization_budget, live_cells,
    model_context_window, model_max_output,
};
// The regression suite's read of the interface's own application site (gh
// #594): the wiring row drives the call the interface makes, then reads back
// what the backend carries.
/// The rebuild rule table for the gh #725 regression rows.
#[doc(hidden)]
pub use cells::provider_after_rebuild;
#[doc(hidden)]
pub use cells::summarization_budget_site_for_tests as apply_summarization_budget_for_tests;
// Was `pub(super)` in this file, which is `pub(crate)`; see `cells.rs`.
pub(crate) use cells::apply_models_scope;
pub(in crate::tui) use open::{
    editor_component_renderer, region_interactor, region_renderer, resolve_model_id,
    tool_card_renderer,
};

/// Collect pre-parse markdown transforms from extension handles (gh
/// #12): each native handle's optional Rust-side transform becomes one
/// pipeline entry in registration order; absent transforms contribute
/// nothing. WASM handles carry none (no WIT surface yet), so this only
/// ever fires for native handles.
pub fn collect_markdown_transformers(
    handles: &[lca_ext_native::NativeHandle],
) -> Vec<lca_ui::MarkdownTransformer> {
    handles
        .iter()
        .filter_map(|handle| {
            let transform = handle.markdown_transformer()?;
            let adapted: lca_ui::MarkdownTransformer = Arc::new(move |text, context| {
                transform(
                    text,
                    &lca_ext_abi::MarkdownTransformContext {
                        message_type: match context.message_type {
                            lca_ui::MarkdownMessageType::User => {
                                lca_ext_abi::MarkdownMessageType::User
                            }
                            lca_ui::MarkdownMessageType::Assistant => {
                                lca_ext_abi::MarkdownMessageType::Assistant
                            }
                            // Gh #390 gap 2: a reasoning run is forwarded as
                            // itself, not folded into `Assistant` - an extension
                            // that registers an artefact transformer needs the
                            // same distinction the built-in mermaid path uses.
                            lca_ui::MarkdownMessageType::AssistantThinking => {
                                lca_ext_abi::MarkdownMessageType::AssistantThinking
                            }
                        },
                        is_streaming: context.is_streaming,
                        available_width: context.available_width,
                    },
                )
            });
            Some(adapted)
        })
        .collect()
}

pub(crate) use display::session_stats;

/// The session's live model: the runner reads it per turn, the
/// status-line label follows it, and the compaction backend is moved
/// with `set_model` - `/model` rewrites all three.
#[derive(Clone, Debug)]
pub(crate) struct ModelChoice {
    /// The model identifier.
    pub(crate) id: String,
    /// Its context window (the threshold math needs it).
    pub(crate) window: u32,
}

/// The provider and model the configuration named when the session last
/// followed it (gh #725).
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Followed {
    /// The configured provider extension name.
    pub provider: String,
    /// The configured model id, when one is named.
    pub model: Option<String>,
}

impl Followed {
    /// The provider and model `config` names, normalized the way the
    /// config cell reads them.
    pub(crate) fn from_config(config: &Config) -> Self {
        Self {
            provider: config.provider().to_string(),
            model: config
                .model()
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .map(str::to_string),
        }
    }
}

/// The composition root's wiring state. Every field was a `run` local a
/// closure captured; the closures are methods now.
pub(crate) struct Ui {
    /// The workspace the interface opened in.
    cwd: PathBuf,
    /// The data directory (grant store, credentials, sessions).
    data: PathBuf,
    /// This session's temp dir (gh #160), owned by the session (gh #626).
    temp: crate::SessionTemp,
    /// The command line's flag layer (gh #30): re-read with the config
    /// whenever the `/settings` selector asks for rows, so a flag-set
    /// value keeps its `flag` source after a write.
    flags: crate::CliFlags,
    /// Exact tool loadout last applied by `/persona` (gh #662): re-applied
    /// after `/reload` rebuilds the registry, so the persona gate survives the
    /// fresh ActiveSet without persisting an enablement change.
    tool_loadout: Mutex<Option<Vec<String>>>,
    /// The session store.
    store: Arc<SessionStore>,
    /// The merged configuration, swappable at runtime (gh #204's
    /// checklist and gh #130's reload both write through this cell, so
    /// the cycle always reads the live scope, never a stale copy).
    config: Mutex<Config>,
    /// The shared grant store (one owner: ADR-0006).
    grants: Arc<Mutex<GrantStore>>,
    /// The session-control mailbox shared with every loaded handle (gh #135).
    session_control: Arc<session_control::SessionControlBridge>,
    /// The screen/keys bridge shared with every loaded handle (gh #168).
    screen: Arc<screen::ScreenBridge>,
    /// The session the interface is showing; swappable (`/tree`, `/resume`).
    current_session: Arc<Mutex<Session>>,
    /// Every session id this run opened (gh #209): tabs, switches,
    /// and resumes all land here, so `close` ends each one cleanly
    /// instead of leaving background tabs crash-shaped.
    opened_sessions: Arc<Mutex<Vec<String>>>,
    /// The session ids open in tabs right now (gh #665): Chat syncs this set
    /// from its tab list and the inbound HTTP listener mounts each id.
    open_sessions: Arc<Mutex<std::collections::BTreeSet<String>>>,
    /// Open the session picker instead of a fresh session (gh #110:
    /// bare `-r`), carried into `UiOptions` for the run loop.
    resume_picker: bool,
    /// The live provider generation (gh #177): the name, the resolved
    /// provider, and the agent config built for them, under one lock so
    /// a `/model` switch or a `/login` move never mixes generations.
    /// A turn clones this whole; the compaction backend is stable (its
    /// own `set_provider` follows the switch in place).
    live: Arc<Mutex<LiveTarget>>,
    /// The provider and model the configuration named when the session last
    /// followed it (gh #725): at start and at each `/reload`. Comparing with
    /// the previous config cell is not enough because every `/settings` save
    /// re-reads the file.
    followed: Mutex<Followed>,
    /// One registry rebuild at a time. Held from loading to the swap.
    rebuild: Mutex<()>,
    /// The live provider, model, agent config and registry change together.
    /// Held for a moment, never while extension code runs. Take it after
    /// `rebuild`, before any single cell.
    live_change: Mutex<()>,
    /// The loaded extension registry, behind a lock so `/reload` (gh
    /// #130) can swap in a fresh discovery while turns hold their own
    /// clone - a swap never disturbs a running turn.
    /// Behind an `Arc` as well as a `Mutex` because the inbound listener's mount
    /// source holds a handle to it (gh #626): a `/reload` swaps the contents, and
    /// the listener sees the new registry on the next request.
    registry: Arc<Mutex<Arc<ExtensionRegistry>>>,
    /// The session's inbound HTTP listener (gh #363, ADR-0049), behind a lock
    /// because `Ui` is shared via `Arc` and stopping needs `&mut`. `Drop` also
    /// stops it, so an exiting session leaves no bound port.
    session_http: Mutex<crate::session_http::SessionHttp>,
    /// The terminal taken before this load, with what was typed into it
    /// (gh #400). Behind a lock because `options` takes `&Arc<Self>` and the
    /// loop takes ownership exactly once.
    early_input: Mutex<Option<lca_ui::run_early_input::EarlyInput>>,
    /// The adapter's settings cell (ADR-0035).
    settings_cell: Arc<Mutex<Vec<(String, String)>>>,
    /// The live model (`/model`).
    model_cell: Arc<Mutex<ModelChoice>>,
    /// The status-line label cell.
    label_cell: Arc<Mutex<String>>,
    /// The display identity (E5): the login preset when one is known
    /// (`opencode-go`), else the extension name. `/model` reads it so a
    /// switch keeps the preset label.
    identity_cell: Arc<Mutex<String>>,
    /// The live context window (FR-UI-20).
    context_window_cell: Arc<Mutex<u64>>,
    /// The live thinking level (R1).
    thinking_cell: Arc<Mutex<Option<String>>>,
    /// The live theme setting (E2): the committed `/theme` pick, so
    /// `/settings` agrees with it the way it agrees on `thinking`.
    theme_cell: Arc<Mutex<String>>,
    /// What `/export html` must carry from the interface (gh #404 slice 1): the
    /// tool cards the reader had open and the live theme's colours. The
    /// interface fills it when the command is dispatched; this side only reads
    /// it, because the transcript and the palette are the interface's.
    export_view: Arc<Mutex<lca_ui::state::ExportView>>,
    /// The compaction provider backend, behind the one owner every consumer
    /// reads (gh #637). `/reload` installs the fresh value here; nothing keeps
    /// a second `Arc` to move.
    backend: lca_core::ext_provider::BackendSlot,

    /// Images staged for the next turn (`/attach`).
    /// Whether the interface is going away (gh #635): the same flag the
    /// interface's teardown cancels, so this host's blocking seams (the turn's
    /// prompt, a host dialog) answer `Denied` instead of waiting forever on a
    /// loop that has stopped.
    shutdown: lca_tools::CancelFlag,
    /// Images staged for the next turn, **keyed by session id** (gh #635): an
    /// attachment belongs to the conversation it was staged in, so a turn in
    /// another tab cannot collect it. A flat `Vec` here delivered Tab 0's image
    /// hash into Tab 1's turn.
    pending_attachments:
        Arc<Mutex<std::collections::HashMap<String, Vec<lca_core::StagedAttachment>>>>,
    /// Held for a volatile run: dropping it removes the temp store.
    _volatile: Option<crate::invoke::VolatileStore>,
    /// The `/login` flow state.
    flow: Arc<Mutex<crate::login::LoginFlow>>,
    /// The last `/login` answer, so the endpoint grant's approval can re-run
    /// model discovery now that the host is reachable (#4).
    login_answer: Arc<Mutex<Option<LoginAnswer>>>,
    /// The provider override presets (`provider-presets.toml`).
    preset_overrides: String,
    /// The tool executor (shared with the runner).
    tools: Arc<Mutex<ToolExecutor>>,
    /// The session's file-freshness table (gh #628, gh #664): kept beside the
    /// executor so a live registry rebuild on any thread shares the same table
    /// without locking the turn-held executor.
    freshness: Arc<lca_tools::FileFreshnessTracker>,
    /// The shell the executor resolved at startup, mirrored so `/settings`
    /// never locks `tools` (the runner holds that lock for a whole turn -
    /// #20 / V1).
    resolved_shell: Option<lca_tools::Shell>,
    /// The shell resolution error, when the backend is broken (mirrored
    /// with the shell for the same reason).
    resolved_shell_error: Option<String>,
    /// The project's proposed permission patterns, when trusted.
    proposals: Option<Proposals>,
    /// The swappable prompt slot capability engines share.
    shared_prompt: SharedPrompt,
    /// The dialog router extensions ask through (gh #124), kept so
    /// `/reload` reuses it instead of orphaning the slot.
    shared_dialogs: lca_permissions::SharedDialogs,
    /// The ambient-ui callbacks the extension host asks through (gh #407
    /// §4.4). Created once per session and shared with every load, so
    /// `request-redraw` reaches the one live loop across `/reload`.
    shared_ui: lca_protocol::ui::SharedUiHost,
    /// Plan mode's one cell (gh #409 §4.1): created here, shared with the
    /// interface's badge/toggle and read by each turn at start.
    plan_mode: Arc<lca_protocol::plan::PlanMode>,
    /// The CLI `--yolo` flag, re-applied when settings reload.
    yolo: bool,
    /// `--allow-host` patterns for this run only (gh #663), carried into every
    /// delegated worker's child command.
    allow_host: Vec<String>,
    /// The interface's session-lifetime prompt sender: published into
    /// `UiOptions` for `run` to fill, read by [`SessionPrompt`] so the
    /// host's own consent can ask outside a turn (gh #31 review).
    prompt_slot: Arc<Mutex<Option<std::sync::mpsc::SyncSender<lca_ui::PromptRequest>>>>,
    /// The session-lifetime dialog sender (gh #124): published into
    /// `UiOptions` for `run` to fill, read by [`SessionDialogs`].
    dialog_slot: Arc<Mutex<Option<std::sync::mpsc::SyncSender<lca_ui::DialogExchange>>>>,
    /// Rows discovered after the endpoint consent landed, for the picker
    /// to open with (`None`: nothing pending).
    pending_models: Arc<Mutex<Option<Vec<lca_ui::ModelRow>>>>,
    /// The last model enumeration, for the pick path (gh #240): a
    /// picker Enter carries only the row id, and re-enumerating every
    /// provider (WASM calls, credential probes, live `GET /models`)
    /// on selection froze the interface for seconds. The memo serves
    /// exact-id hits with zero enumeration; anything else falls back
    /// to the fresh listing. Invalidation is structural, never timed:
    /// the registry Arc changes on `/reload`, and membership flips
    /// (login/logout/toggle) clear eagerly at the command site —
    /// both directions are safe (a stale miss just re-enumerates).
    offered_cache: Mutex<OfferedCache>,
    /// Whether the picker's endpoint consent is already asking, so a
    /// second `/model` while it waits does not ask again.
    consent_in_flight: Arc<std::sync::atomic::AtomicBool>,
    /// Extension render regions (FR-UI-1).
    render_regions: Option<RegionRenderer>,
    /// Extension tool-card overrides (gh #407 §4.4).
    tool_cards: Option<ToolCardRenderer>,
    /// Extension composer-row overrides (gh #407 §4.4).
    editor_component: Option<EditorComponentRenderer>,
    /// The live delegate fleet state (gh #409 §4.2), shared with the tool
    /// executor that writes it.
    fleet: lca_protocol::SharedFleet,
    /// Extension ui events (FR-UI-6).
    ui_events: Option<RegionInteractor>,
    /// The initial transcript: warnings that frame it (head), the session's
    /// records for the rich replay (FR-UI-7), and trailing notices.
    initial_head: Vec<String>,
    /// The startup header's two prepared states (gh #400 gaps 2 and 3): the compact
    /// line and the expanded table, kept apart from `initial_head` because the
    /// header is a live entry (it toggles, and it outlives `/new`) rather than a
    /// baked string.
    initial_header: (Vec<String>, Vec<String>),
    initial_records: Vec<lca_protocol::Record>,
    initial_tail: Vec<String>,
    /// Positional CLI messages (#109), submitted on open in order.
    initial_messages: Vec<String>,
    /// The background update check's finding (FR-CFG-6).
    update_notice: Arc<std::sync::OnceLock<String>>,
    /// R4: a background login/identity step's result, taken by the
    /// interface's `poll_login` hook.
    login_pending: Arc<Mutex<Option<lca_ui::LoginNext>>>,
    /// #102: the generation counter behind `login_pending`. Each new
    /// step issues one; a delivery or cancel from another generation is
    /// stale and dropped, so a slow discovery can never pop a picker
    /// its Escape already dismissed.
    login_generation: Arc<std::sync::atomic::AtomicU64>,
    /// The background `/compact`'s state, read by the interface's
    /// `poll_compact` hook so a summarization call never blocks it.
    compact_state: Arc<Mutex<lca_ui::CompactState>>,
    /// The `/resume` stream's receiver (gh #395 slice 3): the producer thread
    /// sends snapshots here, the loop drains them through the poll hook. A new
    /// picker replaces the receiver, which ends the old thread on its next send.
    session_stream: Arc<Mutex<Option<std::sync::mpsc::Receiver<lca_ui::resume::SessionBatch>>>>,
    /// The background `/tree` branch summary's state (gh #601): the same shape
    /// one verb over, because that call is a model round-trip too.
    branch_summary_state: Arc<Mutex<lca_ui::BranchSummaryState>>,
    /// The background `/bug` summary alternative's state (gh #411), polled by
    /// the interface so the wait screen stays responsive.
    bug_summary_state: Arc<Mutex<lca_ui::BugSummaryState>>,
    /// Generation counter for `/bug` summary cancellation (Escape/teardown):
    /// a worker whose ticket moved drops its result and staged plan.
    bug_summary_generation: Arc<std::sync::atomic::AtomicU64>,
    /// #227: a finished background install's notice, taken once by
    /// the interface's `poll_install` hook.
    hub_install: Arc<Mutex<hub::InstallSlot>>,
    /// R4: the provider handle a background step is running against, for
    /// manual-callback delivery and cancellation.
    login_handle: Arc<Mutex<Option<lca_ext_native::NativeHandle>>>,
    /// R4: whether the manual "paste the callback URL" field was offered
    /// for the current wait.
    login_manual_offered: Arc<Mutex<bool>>,
    /// R4: the auth URL already folded into the waiting label.
    login_url_shown: Arc<Mutex<Option<String>>>,
    /// R4: when the current wait began (the manual offer follows a quiet
    /// period).
    login_wait_since: Arc<Mutex<Option<std::time::Instant>>>,
    /// The MCP session manager (gh #53): files, bridge, and actions.
    /// The cell swaps on `/reload`; the bridge rebuilds in place.
    mcp: Arc<Mutex<Arc<lca_mcp::manager::McpManager>>>,
    /// The MCP load warnings, kept for the `/mcp` modal (gh #418 Phase G): a
    /// config error explains a server that is missing from the list, and the
    /// modal shows them above the rows. The startup head showed them once; a
    /// user opening `/mcp` later still needs them.
    mcp_warnings: Arc<Vec<String>>,
}

/// Enter the interactive interface for `cwd`, optionally resuming `resume`.
#[allow(clippy::too_many_arguments)] // thin entry seam: every arg is used once, at one call site.
pub fn run(
    cwd: &Path,
    resume: Option<&str>,
    resume_picker: bool,
    yolo: bool,
    model: Option<&str>,
    initial: &[String],
    initial_attachments: &[std::path::PathBuf],
    fork: Option<&str>,
    session_id: Option<&str>,
    allow_host: &[String],
    flags: &crate::CliFlags,
) -> anyhow::Result<i32> {
    // #96: installed here too, so the TUI entry restores the terminal
    // even when reached without `main` (embedding, tests). Idempotent.
    lca_tui::install_panic_hook();
    // Gh #403 gap 4: `SIGHUP` becomes an orderly exit, not a signal death.
    startup::install_hangup_handler();
    // The interface needs a terminal for raw mode and key events; without
    // one the input read fails with an opaque error. Say what to do instead
    // (the headless path is the scripted one).
    use std::io::IsTerminal as _;
    if !std::io::stdin().is_terminal() {
        eprintln!(
            "the interactive interface needs a terminal; use `lca -p \"...\"` for headless mode"
        );
        return Ok(crate::exit::USAGE);
    }
    // Gh #400: claim the terminal **before** the load below, so the keyboard is
    // read from the first frame, and start the tmux probe there too - the load
    // hides its cost. See `startup::claim_terminal`.
    let (early_input, tmux_doctor) = startup::claim_terminal();
    let ui = Arc::new(Ui::new(
        cwd,
        resume,
        resume_picker,
        yolo,
        model,
        initial,
        initial_attachments,
        fork,
        session_id,
        allow_host,
        flags,
        (early_input, tmux_doctor),
    )?);
    // Gh #400: the checkpoint. A `Ctrl+C` typed during the load above asked to
    // leave; honour it now rather than entering a loop the user already
    // abandoned. The terminal is restored by the drop below, exactly as a
    // normal exit restores it.
    if ui.quit_requested_during_startup() {
        ui.close();
        return Ok(crate::exit::OK);
    }
    let options = ui.options();
    let runner = ui.turn_runner();
    // Gh #575: `lca_ui::run` is infallible, so there is no error arm to write
    // here. This seam still returns `Result` because the setup above can fail
    // (a session that will not open, a temp dir that will not be made), and the
    // binary is where `anyhow` is allowed.
    let code = lca_ui::run(options, runner);
    ui.close();
    Ok(code)
}

/// A stashed `/login` answer: the provider, the chosen option id, and the
/// typed field values, replayed to re-run discovery after the grant (#4).
type LoginAnswer = (String, String, std::collections::BTreeMap<String, String>);

/// One provider generation a session runs on (gh #177).
struct LiveTarget {
    /// The active provider extension name.
    name: String,
    /// The resolved provider.
    provider: Arc<dyn Provider>,
    /// The agent config reused per turn, built for this generation.
    agent_config: AgentConfig,
}

impl Ui {
    /// The parent's effective run-scoped policy for delegated workers (gh #663).
    pub(super) fn delegate_policy(&self, config: &Config) -> lca_tools::DelegatePolicy {
        crate::run_policy::delegate_policy(&self.flags, self.yolo, config, &self.allow_host)
    }

    /// The active provider extension name.
    fn live_name(&self) -> String {
        crate::lock(&self.live).name.clone()
    }

    /// The current extension registry (gh #130).
    fn registry(&self) -> Arc<ExtensionRegistry> {
        crate::lock(&self.registry).clone()
    }

    /// The session's one pending login/identity step (gh #637).
    ///
    /// **Every** writer issues a ticket and delivers through this - `/login`'s
    /// discovery, a `Step::Submit`'s blocking half, a provider's identity
    /// `login`, `/usage`/`/logout`, and `/model`'s endpoint consent. A writer
    /// that assigns `login_pending` directly has no generation, so its late
    /// answer lands on whatever the user opened since; this is the only seam
    /// that prevents it.
    fn login_step(&self) -> PendingStep {
        PendingStep::wrap(self.login_pending.clone(), self.login_generation.clone())
    }

    /// Whether the user asked to quit while startup was still loading
    /// (gh #400). Drains the buffer, so a keystroke typed during the load is
    /// not lost to this check.
    fn quit_requested_during_startup(&self) -> bool {
        crate::lock(&self.early_input)
            .as_mut()
            .is_some_and(lca_ui::run_early_input::EarlyInput::quit_requested)
    }

    /// The MCP session manager (gh #418 Phase E: the turn waits on its
    /// startup connections, bounded, before the first request).
    fn mcp_manager(&self) -> Arc<lca_mcp::manager::McpManager> {
        crate::lock(&self.mcp).clone()
    }

    /// The resolved provider this generation runs on.
    fn live_provider(&self) -> Arc<dyn Provider> {
        crate::lock(&self.live).provider.clone()
    }

    /// Build the wiring state (S1): resolve the session, provider, and
    /// tools, then assemble the extension registry and the live cells.
    #[allow(clippy::too_many_arguments)] // one call site; a params struct for nine scalars is theater.
    fn new(
        cwd: &Path,
        resume: Option<&str>,
        resume_picker: bool,
        yolo: bool,
        model_override: Option<&str>,
        initial: &[String],
        initial_attachments: &[std::path::PathBuf],
        fork: Option<&str>,
        session_id: Option<&str>,
        allow_host: &[String],
        flags: &crate::CliFlags,
        (early_input, tmux_doctor): (lca_ui::run_early_input::EarlyInput, tmux_doctor::Cell),
    ) -> anyhow::Result<Ui> {
        let open::Opened {
            _volatile: volatile,
            data,
            store,
            config,
            grants,
            trusted,
            current_session,
            session_id,
            mut initial_head,
            initial_records,
            mut initial_tail,
            update_notice,
        } = open::open(cwd, resume, fork, session_id, yolo, allow_host, flags)?;
        // gh #69: the session temp follows the store root (volatile runs
        // keep everything under their temp dir).
        let session_data_root = volatile
            .as_ref()
            .map(|volatile| volatile.root().to_path_buf())
            .unwrap_or_else(|| data.clone());

        // ADR-0041: the interpreter is resolved once, here, so the tool
        // description, `/settings`, and every call agree - and a configured
        // interpreter that is missing is loud at startup, never a silent
        // switch to another shell.
        let ops = crate::native_ops(&config);
        if let Some(error) = ops.error() {
            tracing::warn!(%error, "shell resolution failed");
            initial_head.push(format!("warning: {error}"));
        }
        // Interactive runs carry no default timeout (gh #40, pi's
        // default): the user cancels, and that is the mechanism. An
        // explicit `tool.timeout_seconds` still applies.
        let tools = Arc::new(Mutex::new(ToolExecutor::new(
            Arc::new(ops),
            cwd.to_path_buf(),
            cwd.to_path_buf(),
            config.tool_result_limit_bytes() as usize,
            crate::configured_tool_timeout(&config),
        )));
        let fleet = {
            let guard = tools.lock().unwrap_or_else(|p| p.into_inner());
            guard.fleet()
        };
        // V1 (#20): the resolved shell, mirrored out of the executor once,
        // because `/settings` renders on the input thread while the turn
        // worker holds `tools` for the whole turn - locking it there froze
        // the interface and queued Ctrl+C behind a running turn.
        // Gh #628: the session's freshness record, handed to the extension host
        // below so an extension's `fs_read`/`fs_write` and the built-in
        // `edit`/`write` consult one table.
        let tools_freshness = {
            let guard = tools.lock().unwrap_or_else(|p| p.into_inner());
            guard.freshness()
        };
        let (resolved_shell, resolved_shell_error) = {
            let guard = tools.lock().unwrap_or_else(|p| p.into_inner());
            (
                guard.resolved_shell().cloned(),
                guard.resolved_shell_error().map(str::to_string),
            )
        };
        let proposals: Option<Proposals> = trusted.then(|| config.permissions_proposals().clone());
        // The one swappable prompt slot every capability engine shares; the
        // turn runner installs the interface's modal into it, so an
        // extension's own process/pty command asks the user exactly like a
        // model command does.
        let shared_prompt = SharedPrompt::default();
        // The host's own consent (the picker's endpoint consent, gh #31
        // review) asks through the same seam a turn's prompt uses, and it
        // must work before any turn has run - so a session-lifetime prompt
        // goes in here; `turn_worker` replaces it with the turn's own,
        // which now rides the same session channel anyway.
        let prompt_slot: Arc<Mutex<Option<std::sync::mpsc::SyncSender<lca_ui::PromptRequest>>>> =
            Arc::new(Mutex::new(None));
        shared_prompt.set(Arc::new(Mutex::new(SessionPrompt {
            slot: prompt_slot.clone(),
        })));
        // The dialog seam (gh #124): same session-lifetime shape as the
        // prompt above, installed once - dialogs can arrive outside
        // turns too (a command asking), so this is not per-turn.
        let dialog_slot: Arc<Mutex<Option<std::sync::mpsc::SyncSender<lca_ui::DialogExchange>>>> =
            Arc::new(Mutex::new(None));
        // Gh #635: the teardown flag. The interface cancels it before it joins
        // the turn worker; every blocking seam this host installs polls it, so
        // "nobody is going to answer" is observable instead of a hang.
        let shutdown_flag = lca_tools::CancelFlag::new();
        let shared_dialogs = lca_permissions::SharedDialogs::default();
        shared_dialogs.set(Arc::new(Mutex::new(SessionDialogs {
            slot: dialog_slot.clone(),
            shutdown: shutdown_flag.clone(),
        })));
        // Gh #407 §4.4: the ambient half. Empty until `run` installs the
        // loop's callbacks, which is why the load below can precede the first
        // frame without an ordering rule.
        let shared_ui = lca_protocol::ui::SharedUiHost::default();
        // Gh #409 §4.1: the mode is app-wide, not per tab - an interface-wide
        // "on" blocks every tab's writes, the safe direction - and the turn
        // runner snapshots it into that turn's config.
        let plan_mode = Arc::new(lca_protocol::plan::PlanMode::default());
        // Gh #135: the session-control mailbox every loaded handle shares with
        // the interface loop; the loop publishes the live snapshot and drains
        // queued actions each iteration.
        let session_control = Arc::new(session_control::SessionControlBridge::default());
        // Gh #168: the screen/keys mailbox every loaded handle shares with
        // the interface loop (the loop publishes frames and drains keys).
        let screen = Arc::new(screen::ScreenBridge::default());

        // Gh #160: this session's temp dir resolves here, from this
        // session - creation failures fail startup, never silently.
        // Gh #626: the owner, not a one-shot guard, owns the directory. A
        // session switch swaps it; the last one is removed when `Ui` drops.
        let temp = crate::SessionTemp::new(&session_data_root, &session_id)?;
        let temp_dir = temp.path();
        let (mut registry, mcp_manager, mcp_warnings) = startup::load_registry(
            cwd,
            &config,
            shared_prompt.clone(),
            shared_dialogs.clone(),
            shared_ui.clone(),
            &grants,
            &store,
            &current_session,
            &temp_dir,
            flags,
            Some(tools_freshness.clone()),
        );
        // gh #53: MCP load warnings ride the startup head with the
        // rest (invalid entries never block the valid ones).
        for warning in &mcp_warnings {
            initial_head.push(warning.clone());
        }
        // gh #67: the run's tool selection, warned into the startup head.
        for warning in crate::invoke::apply_tool_selection(&registry, flags) {
            initial_head.push(warning);
        }

        // FR-PROV-6: the configured provider resolves to an enabled handle,
        // or the session opens in the zero-provider state (FR-PROV-9). The
        // interactive surface must never be lockable from the inside, so a
        // user who disables the only provider still has a `/login` to bring
        // one back with. (The registry stays mutable until the two
        // completion-dependent handles are in.)
        // The adapter's settings cell is how the host-persisted settings
        // reach `list-models` (ADR-0035). The login flow writes what it
        // persists into this same cell, so `list-models` sees the discovered
        // model list from the one place `complete` already reads it.
        let settings_cell: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let (provider_name, provider, provider_found) =
            cells::resolve_provider(&registry, config.provider(), &settings_cell);
        let missing_provider = !provider_found;
        if missing_provider {
            // The first frame says what is wrong and how to leave this state;
            // the report is the same one the headless path prints. It trails
            // the transcript, after the records replay.
            initial_tail.push(String::new());
            initial_tail.push(crate::no_model_message(provider.name()));
            initial_tail.push("Use /login to sign in to a provider.".to_string());
        }

        let provider_is_ready = crate::provider_ready(&provider_name, &data);
        // The configured endpoint can be outside the provider's manifest
        // hosts (gh #29, gh #157): computed here, where the registry
        // exists to read the manifest off, not in `initial_view`, which
        // runs before it. Say so up front and name what actually happens
        // next: the first request raises the consent prompt naming that
        // host, and a scripted run has `--allow-host`. This is the
        // env-var path, which never runs `/login` on its own.
        let needs = crate::provider_needs::provider_needs(&registry, &data, &provider_name);
        if provider_is_ready
            && let Some(host) = crate::ungranted_host_in(
                &grants,
                cwd,
                crate::provider_needs::provider_ad_hoc_host(&data, &provider_name, needs.as_ref()),
                needs.as_ref().map_or(&[][..], |n| n.local.as_slice()),
            )
        {
            initial_head.push(format!(
                "note: the endpoint {host} is not granted for this project - the first \
                 request will ask you to approve it; a script passes --allow-host {host}"
            ));
        }
        // Gh #112: malformed screen-mode persistence falls back and says so on
        // the transcript head (never a silent substring).
        if let (_, Some(warning)) = hooks::initial_screen_mode(&data, config.ui_fullscreen()) {
            initial_head.push(warning);
        }
        // Gh #131/#400: the header names the loaded resources - one compact line
        // with the table behind `ctrl+o` since gaps 2/3, plus the registry's
        // collision notices and the tmux doctor's finding (gap 4).
        let initial_header =
            startup::launch_header(&data, cwd, trusted, flags, &registry, &config, &tmux_doctor);
        // `--model <pattern>[:thinking]` resolves against the provider's
        // list the way pi's resolver does (EFG-041), inside `--provider`'s
        // scope when a profile is named; the `:thinking` suffix becomes
        // this session's level. A pattern nothing matches is the id
        // itself - the endpoint may know a model the list does not.
        let mut override_thinking: Option<String> = None;
        let model_id = match model_override {
            Some(pattern) => {
                let mut candidates = provider.list_models();
                if let Some(profile) = flags.provider.as_deref() {
                    candidates
                        .retain(|model| crate::models::in_provider(model, profile, &provider_name));
                    if candidates.is_empty() {
                        anyhow::bail!(
                            "unknown provider \"{profile}\". Use --list-models to see available models."
                        );
                    }
                }
                match crate::models::resolve_pattern(pattern, &candidates) {
                    Ok(resolved) => {
                        override_thinking = resolved.thinking;
                        resolved.id
                    }
                    Err(err) => anyhow::bail!(err),
                }
            }
            None => resolve_model_id(&config, provider_is_ready, provider.as_ref()),
        };
        // Gh #637: the session's **one** compaction backend owner. The
        // registration below installs into it; every later consumer
        // (`/model`, a login's model refresh, `/reload`'s budget) reads the
        // value through the same slot, so a reload replaces it rather than
        // leaving a dead copy to move.
        let backend = lca_core::ext_provider::BackendSlot::new();
        let session_overrides = {
            let session = current_session
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            store.extension_overrides(&session)
        };
        crate::registry::register_compaction(
            &mut registry,
            &backend,
            &provider,
            &model_id,
            &session_id,
            cwd,
            shared_prompt.clone(),
            &grants,
            &temp_dir,
            &session_overrides,
        );
        // The turn's nested-completion backend (#49) is the same owner: a tool
        // guest asking for a completion follows the live model too, so `/model`
        // after `/reload` moves both readers with one `set_model`.
        let completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>> = backend
            .current()
            .map(|_| Arc::new(backend.clone()) as Arc<dyn lca_tools::CompletionBackend>);
        crate::apply_enablement(&mut registry, |name| {
            !crate::ext::effective_enabled(&session_overrides, &lock(&grants), cwd, name)
        });
        startup::install_handle_sources(
            &registry,
            &store,
            cwd,
            &current_session,
            &session_control,
            &screen,
        );
        let registry = Arc::new(registry);
        // Gh #626: the listener's mount source holds **this** cell, and `LiveMounts`
        // reads it per request - so a `/reload` swap, an `/ext` disable and a
        // session switch are all visible on the next request, and the listener
        // never mounts a registry state that `apply_enablement` above has just
        // superseded.
        let registry_cell: Arc<Mutex<Arc<ExtensionRegistry>>> =
            Arc::new(Mutex::new(registry.clone()));
        // Gh #665: the open-tab session set the listener mounts. Chat syncs the
        // same cell from its tab list; the launch session seeds it first.
        let open_sessions = Arc::new(Mutex::new(std::collections::BTreeSet::from([crate::lock(
            &current_session,
        )
        .id()
        .to_string()])));

        // Gh #363 / ADR-0049: start the inbound HTTP listener. It mounts only
        // the handles that declared `serve-http`, so an ungranted extension has
        // no route rather than a route that refuses; and a listener that cannot
        // start degrades to a notice instead of costing the user their agent.
        let session_http = crate::session_http::start_for_session(
            Arc::clone(&registry_cell),
            Arc::clone(&open_sessions),
        );
        // The notice names the URL and the port actually bound, never the
        // default: a user told 8080 while the listener is on 8083 has been told
        // something false. It is also the only place the token is rendered.
        if let Some(notice) = session_http.notice() {
            initial_head.push(notice);
        }
        if let Some(line) = crate::setting_without_effect(&config) {
            initial_head.push(line.to_string());
        }

        let context_window = model_context_window(provider.as_ref(), &model_id);
        let max_output = model_max_output(provider.as_ref(), &model_id);
        // Gh #594: the interactive backend carries the budget its model window
        // earns, not the 4096-token stopgap the headless path already avoided.
        if let Some(backend) = backend.current() {
            apply_summarization_budget(&backend, &config, context_window, max_output);
        }
        // #39: the resolved model's image behavior reaches the tools.
        let image_policy = crate::models::image_policy_for(&provider.list_models(), &model_id);
        let trusted = crate::lock(&grants).is_trusted_here(cwd);
        let delegate_policy = crate::run_policy::delegate_policy(flags, yolo, &config, allow_host);
        let agent_config = agent_config_for(
            &config,
            &provider_name,
            &model_id,
            context_window,
            image_policy,
            &registry,
            completion_backend,
            cwd,
            flags,
            trusted,
            delegate_policy,
        )
        .map_err(|err| anyhow::anyhow!("{err}"))?;

        // The ui view over the registry: only handles that declared
        // regions register here (FR-UI-1's pull table; deny-by-default
        // comes from ui_regions returning empty).
        let render_regions = region_renderer(registry_cell.clone());
        let tool_cards = tool_card_renderer(registry_cell.clone());
        let editor_component = editor_component_renderer(registry_cell.clone());
        let ui_events = region_interactor(registry_cell.clone());

        // E5: name the login preset when one was stored, else the extension.
        let identity = crate::stored_provider_preset(&data, &provider_name)
            .unwrap_or_else(|| provider_name.clone());
        // gh #8 phase 4: the session's level follows the model it starts
        // on. `--model sonnet:high` is explicit (clamped into what the
        // model accepts, never persisted); otherwise the model's own
        // configured default wins over the configured `thinking` - pi's
        // per-model precedence - which is clamped into the model's set.
        let thinking = match override_thinking {
            Some(level) => config.clamp_thinking(Some(&level), &model_id),
            None => {
                config.switch_thinking(config.thinking().map(str::to_string).as_deref(), &model_id)
            }
        };
        let cells = live_cells(&identity, &model_id, context_window, thinking);

        // Every picker choice: each enabled provider extension's own options,
        // plus the user's named custom endpoints (D1's override layer). The
        // host's universal "Custom endpoint..." entry is appended by the flow.
        let preset_overrides =
            std::fs::read_to_string(crate::data_dir().join("provider-presets.toml"))
                .unwrap_or_default();
        let flow = Arc::new(Mutex::new(crate::login::LoginFlow::new()));
        let theme_setting = config.ui_theme().unwrap_or("auto").to_string();

        // gh #71: opener `@file` images stage before construction
        // (the struct moves the session, so the clone happens here).
        let staged_attachments =
            stage_initial_attachments(&store, &Arc::clone(&current_session), initial_attachments);
        let followed = Followed::from_config(&config);
        Ok(Ui {
            cwd: cwd.to_path_buf(),
            data,
            temp,
            flags: flags.clone(),
            tool_loadout: Mutex::new(None),
            store,
            config: Mutex::new(config),
            grants,
            session_control,
            screen,
            current_session: Arc::clone(&current_session),
            opened_sessions: Arc::new(Mutex::new(vec![
                current_session
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .id()
                    .to_string(),
            ])),
            open_sessions,
            resume_picker,
            live: Arc::new(Mutex::new(LiveTarget {
                name: provider_name,
                provider,
                agent_config,
            })),
            followed: Mutex::new(followed),
            rebuild: Mutex::new(()),
            live_change: Mutex::new(()),
            registry: registry_cell,
            session_http: Mutex::new(session_http),
            early_input: Mutex::new(Some(early_input)),
            settings_cell,
            model_cell: cells.model,
            label_cell: cells.label,
            identity_cell: cells.identity,
            context_window_cell: cells.context_window,
            thinking_cell: cells.thinking,
            theme_cell: Arc::new(Mutex::new(theme_setting)),
            export_view: Arc::new(Mutex::new(lca_ui::state::ExportView::default())),
            backend,
            shutdown: shutdown_flag.clone(),
            pending_attachments: Arc::new(Mutex::new(
                staged_attachments
                    .into_iter()
                    .map(|attachment| (session_id.clone(), attachment))
                    .fold(std::collections::HashMap::new(), |mut map, (id, item)| {
                        map.entry(id).or_default().push(item);
                        map
                    }),
            )),
            _volatile: volatile,
            flow,
            login_answer: Arc::new(Mutex::new(None)),
            preset_overrides,
            tools,
            freshness: tools_freshness,
            resolved_shell,
            resolved_shell_error,
            proposals,
            shared_prompt,
            shared_dialogs: shared_dialogs.clone(),
            shared_ui,
            plan_mode,
            yolo,
            allow_host: allow_host.to_vec(),
            prompt_slot,
            dialog_slot,
            pending_models: Arc::new(Mutex::new(None)),
            offered_cache: Mutex::new(OfferedCache::default()),
            consent_in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            render_regions,
            tool_cards,
            editor_component,
            fleet,
            ui_events,
            initial_head,
            initial_header,
            initial_records,
            initial_tail,
            initial_messages: initial.to_vec(),
            update_notice,
            login_pending: Arc::new(Mutex::new(None)),
            login_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            compact_state: Arc::new(Mutex::new(lca_ui::CompactState::Idle)),
            session_stream: Arc::new(Mutex::new(None)),
            branch_summary_state: Arc::new(Mutex::new(lca_ui::BranchSummaryState::Idle)),
            bug_summary_state: Arc::new(Mutex::new(lca_ui::BugSummaryState::Idle)),
            bug_summary_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            hub_install: Arc::new(Mutex::new(hub::InstallSlot::default())),
            login_handle: Arc::new(Mutex::new(None)),
            login_manual_offered: Arc::new(Mutex::new(false)),
            login_url_shown: Arc::new(Mutex::new(None)),
            login_wait_since: Arc::new(Mutex::new(None)),
            mcp: Arc::new(Mutex::new(mcp_manager)),
            mcp_warnings: Arc::new(mcp_warnings),
        })
    }
}
