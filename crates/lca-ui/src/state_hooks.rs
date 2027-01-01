//! The host-hook and callback `Arc` aliases: the vocabulary a host speaks when
//! it wires the interface to the outside world.
//!
//! Split out of `state.rs` at gate 11's 1,200-line ceiling (gh #574). These are
//! the 55 `pub type` aliases `state.rs` carried; the *structs and enums* they
//! name (`UiHooks`, `UiOptions`, the modal state, the `/settings` rows) stay
//! where they were, because those are state and these are the signatures a host
//! fills in.
//!
//! Nothing moves for a caller: `state.rs` re-exports every name, so
//! `lca_ui::state::CommandInvoker` - and every other path that resolved before -
//! resolves after. This is the same pattern `state.rs` already used for
//! `setting_row.rs` (gh #30), which is what makes the split cheap: a re-export
//! can preserve a path, so a moved alias is not a renamed one.

use std::sync::Arc;

use lca_protocol::CommandEffect;

use crate::state::{
    BranchSummaryState, BugDescription, BugInspection, BugSummaryState, CompactState,
    DisplayTuning, ForkReport, GrantEntry, LoginNext, ModelRow, ReloadReport, ScopedModelRow,
    ShellEvent, TrustChoice,
};

/// One rendered screen frame for the host's `screen` seam (gh #168): terminal
/// dimensions plus the visible rows exactly as the renderer draws them, ANSI
/// SGR kept so colour survives. Produced by the interface loop on every paint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenFrame {
    /// Terminal columns.
    pub cols: u16,
    /// Terminal rows.
    pub rows: u16,
    /// Visible rows, top to bottom.
    pub lines: Vec<String>,
}

/// Publish the rendered frame to the host's `screen` bridge (gh #168). Called
/// once per painted frame; absent means no screen consumer is installed, so
/// the loop allocates nothing.
pub type ScreenPublisher = Arc<dyn Fn(ScreenFrame) + Send + Sync>;

/// Drain raw keys the host's `screen` bridge queued for the live interface
/// (gh #168). Called once per loop iteration; returned strings enter the same
/// input path physical terminal input takes, in arrival order.
pub type KeyInjector = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// How the input editor invokes a registered slash command.
///
/// A **list** since gh #123: an extension command returns an ordered plan, and the
/// interface's executor applies it. A built-in answer (a notice, a prompt) is the
/// one-element case, so the host keeps exactly one shape for both.
pub type CommandInvoker = Arc<dyn Fn(&str, &str) -> Vec<CommandEffect> + Send + Sync>;

/// The host's login seam: `/login` calls this to choose between a message,
/// a list picker, and a masked secret prompt. The CLI owns provider
/// knowledge; the interface owns the modal (`docs/deferred_workplan.md` B2).
pub type LoginRequest = Arc<dyn Fn(&str) -> LoginNext + Send + Sync>;

/// The user picked a picker entry; returns the next step (usually the
/// first field to collect). The CLI remembers the choice for
/// [`LoginComplete`].
pub type LoginPick = Arc<dyn Fn(&str, &str) -> LoginNext + Send + Sync>;

/// Hand the CLI one typed line (a secret, a base URL, a model id) for the
/// login flow it is running; returns what to do next - including another
/// [`LoginNext::Secret`], which is how a multi-field login collects its
/// remaining fields. A secret is never echoed into scrollback or history.
pub type LoginComplete = Arc<dyn Fn(&str, &str) -> LoginNext + Send + Sync>;

/// Persist an ad hoc `net` grant the user approved at login; returns the
/// next login step (a message, or a background check after which the secret
/// may be asked for again).
pub type LoginConfirm = Arc<dyn Fn(&str, &str) -> LoginNext + Send + Sync>;

/// Switch this session to a freshly signed-in provider; returns the
/// message to show.
pub type SwitchConfirm = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Poll a background login/identity step (R4): `Some` applies the next
/// [`LoginNext`], `None` keeps the waiting state.
pub type LoginPoll = Arc<dyn Fn() -> Option<LoginNext> + Send + Sync>;

/// Cancel the background login/identity step (R4).
pub type LoginCancel = Arc<dyn Fn() + Send + Sync>;

/// One `/mcp` verb (`reconnect`, `enable`, `disable`, `exposure`,
/// `login`, `logout`): the target server plus the notice to show.
pub type McpAction = Arc<dyn Fn(&str, &str) -> String + Send + Sync>;

/// Poll a background `/mcp login`: `Some` posts the sign-in outcome
/// as a notice once, `None` keeps waiting (the login-poll shape).
pub type McpPoll = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// What a background `/compact` is doing. The command's summarization
/// call runs on its own thread (it is a model round-trip, and freezing
/// the interface for it is how pi ended up with a dedicated compaction
/// indicator), and the loop polls this every tick - the same shape as
/// [`LoginPoll`], including the handoff rule: a hook **consumes** its
/// `Done` on read (like `poll_login`'s `take()`), so a finished
/// compaction is reported once rather than on every tick.
pub type CompactPoll = Arc<dyn Fn() -> CompactState + Send + Sync>;

/// What a background branch summary is doing (gh #601): the `CompactPoll`
/// shape one verb over. The hook **consumes** its `Done` on read, so a
/// finished summary is reported once rather than on every tick.
pub type BranchSummaryPoll = Arc<dyn Fn() -> BranchSummaryState + Send + Sync>;

/// Start a branch summary for the abandoned tip `record_id` (gh #601).
///
/// The hook **spawns and returns immediately** - `Some(reason)` is an error text
/// for the case where the host cannot even start the work (no provider, no
/// compaction world), and the running state is already set by the time it
/// returns. The answer arrives through [`BranchSummaryPoll`], because the
/// interface has to paint the state *before* the model call finishes.
pub type BranchSummaryStart = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The host's answer to an inspection: `(confirmed, )` and back comes the notice
/// to show. `false` must leave nothing on disk (gh #411 design point 4).
pub type BugResolve = Arc<dyn Fn(bool) -> String + Send + Sync>;

/// `/bug`: stage a **transcript-mode** bundle from the reporter's answers and
/// return the inspection (gh #411). The host owns the staging and the zip; the
/// interface owns the questions, the choice and the key.
pub type StageBug = Arc<dyn Fn(&BugDescription) -> Result<BugInspection, String> + Send + Sync>;

/// `/bug` → `summarize instead`: start the model summary on a host worker (gh
/// #411). `Err(reason)` means it could not even start (no model/backend); the
/// interface shows the reason and remedy on the mode screen. The answer arrives
/// through [`PollBugSummaryState`].
pub type StartBugSummary = Arc<dyn Fn(&BugDescription) -> Result<(), String> + Send + Sync>;

/// Poll a background `/bug` summary. `Done` is consumed on read, the
/// `CompactPoll` handoff rule, so a finished summary is reported once.
pub type PollBugSummaryState = Arc<dyn Fn() -> BugSummaryState + Send + Sync>;

/// Cancel a background `/bug` summary (Escape during the wait, or a teardown):
/// the worker must not stage or leave a bundle behind after this (gh #411).
pub type CancelBugSummary = Arc<dyn Fn() + Send + Sync>;

/// Which extensions draw in a region: the CLI's view over the registry
/// (ADR-0003's pull model - the host asks, the extension answers).
pub type RegionRenderer =
    Arc<dyn Fn(&str) -> Vec<(String, lca_protocol::WidgetTree)> + Send + Sync>;

/// Which extensions draw a tool card (gh #407 §4.4): the CLI's view over the
/// registry. Each answer is `(extension name, rows-or-refusal)` in registry
/// order; the interface takes the first valid rows and falls back to its
/// generic card when none arrives.
pub type ToolCardRenderer = Arc<
    dyn Fn(&lca_protocol::ToolCard) -> Vec<(String, Result<lca_protocol::WidgetTree, String>)>
        + Send
        + Sync,
>;

/// Which extensions draw the composer's body rows (gh #407 §4.4): the CLI's
/// view over the registry. Each answer is `(extension name, rows-or-refusal)`
/// in registry order; the interface takes the first valid rows and falls back
/// to the app editor when none arrives. The guest never handles input: all
/// keys, autocomplete, paste tiers, focus decisions and the IME caret marker
/// stay the host's.
pub type EditorComponentRenderer = Arc<
    dyn Fn(&lca_protocol::Composer) -> Vec<(String, Result<lca_protocol::WidgetTree, String>)>
        + Send
        + Sync,
>;

/// Deliver one user interaction to the extensions registered for that
/// region; the first `Some` answers and the host applies its effect.
/// Effects only ever originate here - from real user input - which is
/// what makes FR-UI-6 ("no modal without the user") enforceable.
pub type RegionInteractor = Arc<
    dyn Fn(&str, &lca_protocol::UiInput) -> Option<(String, lca_protocol::UiEffect)> + Send + Sync,
>;

/// Cancels a running `!`/`!!` command (Escape, R4).
pub type ShellHandle = Arc<dyn Fn() + Send + Sync>;

/// Writes text to the system clipboard, returning `true` only when the
/// write was verified (R6). `None` falls back to OSC 52, which reports
/// unverified.
pub type ClipboardWriter = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Reads the clipboard's text for a right-button paste (gh #374 gap 4).
pub type ClipboardReader = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Reads the clipboard's **copied file paths**, for the paste ladder's first
/// tier (gh #403 gap 3).
///
/// A second hook on the same seam rather than a new global: the host already owns
/// one bounded clipboard reader ([`ClipboardReader`]), and the file list comes
/// from the same platform call family (`arboard`'s `file_list`, which reads
/// `NSPasteboard`'s file URLs on macOS, `CF_HDROP` on Windows, and the
/// `text/uri-list` target on X11). `Err` carries the refusal in the form the user
/// is shown - pi refuses the whole paste when a copied name holds a control
/// character, and that sentence has to name the path.
pub type ClipboardFilesReader =
    Arc<dyn Fn() -> Result<Vec<std::path::PathBuf>, String> + Send + Sync>;

/// Opens a URL from an OSC-8 link click (R6/S7). `Err` names the reason
/// (no launcher found, the launcher refused), which the notice shows.
pub type OpenUrl = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Lists the project's grants for the view (S8).
pub type GrantList = Arc<dyn Fn() -> Vec<GrantEntry> + Send + Sync>;

/// Revokes one grant, returning the notice to show (S8).
pub type GrantRevoke = Arc<dyn Fn(&GrantEntry) -> String + Send + Sync>;

/// Starts a `!`/`!!` shell command, streaming output through the sender and
/// returning a cancel handle (R4). The `bool` is `true` for `!!`.
pub type ShellRunner =
    Arc<dyn Fn(&str, bool, std::sync::mpsc::SyncSender<ShellEvent>) -> ShellHandle + Send + Sync>;

/// Opens the external editor on the prompt text.
pub type ExternalEditor = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Runs an interactive `!` command with the terminal handed over (gh #407):
/// called after the interface has stopped and before it restarts, so the child
/// inherits the real TTY. The `Option<i32>` is its exit code, `None` when it was
/// killed by a signal.
pub type InteractiveShell = Arc<dyn Fn(&str) -> Option<i32> + Send + Sync>;

/// Persists a runtime screen-mode change.
///
/// `Err` carries the reason the write did not land (gh #397 §4.3): a settings
/// screen that shows a value the file does not hold is a screen lying about its
/// own state, so the writer has to be able to say "no".
pub type ScreenModePersist = Arc<dyn Fn(bool) -> Result<(), String> + Send + Sync>;

/// Persists a runtime setting choice (`ui.theme`, `thinking`) to the config
/// file (E2); `None` removes the key, and is how `unset` is written.
///
/// Gh #397 §4.3: the `Result` is the whole point of the signature. The picker
/// shows the chosen value on the **next frame**, before this runs, so the write
/// has to be able to fail *out loud* - otherwise the optimistic value silently
/// becomes a lie and the reader learns about it in the next session. The project
/// layer's [`ProjectSettingPersist`] has carried the same contract since the
/// tri-state landed; the global layer was the one that could not answer.
pub type SettingPersist = Arc<dyn Fn(&str, Option<String>) -> Result<(), String> + Send + Sync>;

/// Persists a **project-scope** setting choice to `<cwd>/.lca/config.toml`
/// (gh #397): `None` removes the key, which is how the picker's `inherit`
/// state is written. A separate hook from [`SettingPersist`] because it is a
/// different file with different consequences - this one states something
/// about this project only, and its presence is what makes the project
/// trust-requiring.
pub type ProjectSettingPersist =
    Arc<dyn Fn(&str, Option<String>) -> Result<(), String> + Send + Sync>;

/// The full model catalog with current scope flags: the checklist
/// reads every offered model (not the filtered cycle list) so a
/// disabled model can be re-enabled. A hook rather than the startup
/// snapshot, so a login's model discovery shows up.
pub type ScopedModels = Arc<dyn Fn() -> Vec<ScopedModelRow> + Send + Sync>;

/// Apply a checklist save: persist the checked ids to `models.enabled`
/// and update the live rotation. Returns the notice to show.
pub type SaveScopedModels = Arc<dyn Fn(Vec<String>) -> String + Send + Sync>;

/// The prompt templates a `/name` command can expand (gh #58).
/// A hook rather than a snapshot, so a file added mid-session works.
pub type PromptTemplates = Arc<dyn Fn() -> Vec<lca_tools::prompts::PromptTemplate> + Send + Sync>;

/// The double-escape action (gh #132, pi's `doubleEscapeAction`): what
/// Esc Esc with an empty editor does. A hook so a `/settings` cycle
/// applies without a restart; absent means pi's default (`tree`).
pub type DoubleEscapeAction = Arc<dyn Fn() -> String + Send + Sync>;

/// The live display tunables; absent keeps the product defaults.
pub type DisplayTuningHook = Arc<dyn Fn() -> DisplayTuning + Send + Sync>;

/// The current session's id for the fullscreen resume hint (gh #82).
/// A hook so a `/tree` or `/resume` switch is honored live; absent
/// keeps the plain transcript exit.
pub type CurrentSessionId = Arc<dyn Fn() -> String + Send + Sync>;

/// The models the `/model` picker should offer *now*. A hook rather than the
/// startup snapshot, so a login's model discovery (which can only succeed
/// after the endpoint's ad-hoc grant) reaches the picker without a restart.
pub type ModelList = Arc<dyn Fn() -> Vec<ModelRow> + Send + Sync>;

/// The host's background catalog refresh (gh #396): asks the providers for
/// rows, returning an error naming the provider that could not refresh.
pub type ModelRefresh = Arc<dyn Fn() -> Result<Vec<ModelRow>, String> + Send + Sync>;

/// Facts about one model row for the `/model` detail line (gh #396).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelFacts {
    /// The provider that bills the call.
    pub provider: String,
    /// The raw model id.
    pub id: String,
    /// Context window in tokens (0 unknown).
    pub context: u32,
    /// `(input, output)` USD per million tokens, when priced.
    pub price: Option<(f64, f64)>,
}

/// Look up the detail-line facts for one highlighted model id (gh #396).
pub type ModelDetail = Arc<dyn Fn(&str) -> Option<ModelFacts> + Send + Sync>;

/// Cycles the session's model one step (`"forward"` / `"backward"`),
/// returning the notice to show (gh #8, pi's `cycleForward`/`cycleBackward`).
/// The host owns the switch, so a cycle is a `/model` switch in every
/// respect: same cells, same footer, same `model-change` record.
pub type ModelCycle = Arc<dyn Fn(bool) -> String + Send + Sync>;

/// Saves the picker's highlighted model as the default for new sessions
/// (gh #8, pi's `app.models.save`), returning the notice to show. The
/// host owns the write: the config file is its file, and only it can say
/// whether the write landed.
pub type ModelSave = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// Sets the session's thinking level (gh #8 phase 4), returning the
/// notice to show. The host owns it: only it knows the current model's
/// allowed levels, so it clamps, writes the cell, persists the effective
/// value, and says what actually landed.
pub type ThinkingSetter = Arc<dyn Fn(Option<&str>) -> String + Send + Sync>;

/// The `/thinking` picker's offered levels, resolved for the current
/// model by the host.
pub type ThinkingOffered = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// Saves the picker's highlighted thinking level as the default for new sessions
/// (gh #396, pi's `app.thinking.save`), returning the notice to show.
///
/// Mirrors [`ModelSave`] exactly: the host owns the write, because the config file
/// is its file and only it can say whether the write landed. `None` is "unset"
/// (the provider's own default), which is a value the picker can save.
pub type ThinkingSave = Arc<dyn Fn(Option<&str>) -> String + Send + Sync>;

/// A counted cache miss's notice text, if the host has news (gh #42):
/// the loop calls it when a turn ends; `Some` shows once. Absent
/// means silent (misses still aggregate under `/session`).
pub type CacheMissNotice = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Applies a trust choice, returning the notice to show.
pub type TrustApply = Arc<dyn Fn(TrustChoice) -> String + Send + Sync>;

/// Whether the project still needs a trust decision (opens the modal at
/// startup, Pi's `hasTrustRequiringProjectResources`).
pub type TrustNeeded = Arc<dyn Fn() -> bool + Send + Sync>;

/// Branches at a record id in place and returns the replayed chain
/// for the transcript (gh #37, FR-UI-16); `None` when the branch
/// cannot land.
pub type BranchHere = Arc<dyn Fn(&str) -> Option<Vec<lca_protocol::Record>> + Send + Sync>;

/// The 1-based turn number a record belongs to (gh #394 AC4): the host scans
/// its own log so branches after earlier rewinds still name the turn the
/// revert extension recorded; absent falls back to the tree's path count.
pub type RecordTurn = Arc<dyn Fn(&str) -> Option<u32> + Send + Sync>;

/// Renames a session **by id**, returning the notice (gh #37, gh #395 slice 4).
///
/// The id, not "the live session": `Ctrl+R` in `/resume` renames any row, and a
/// seam that only knew the host's current-session cell could only rename the one
/// the reader is already in. The interface passes the live tab's id for
/// `/rename`, so both verbs run through one function and cannot disagree about
/// what a rename is.
pub type RenameSession = Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>;

/// Fork the live session at the nth user message.
pub type ForkAt = Arc<dyn Fn(usize) -> ForkReport + Send + Sync>;

/// Fork the live session at a record id (gh #37): `/jump` resolves a
/// bookmark name, then branches exactly where the mark points.
pub type ForkAtRecord = Arc<dyn Fn(&str) -> ForkReport + Send + Sync>;

/// Bookmark the nth user message (0-based) under a name, returning the
/// labeled record's id (gh #37, FR-SESS-10).
pub type SetLabel = Arc<dyn Fn(usize, &str) -> Result<String, String> + Send + Sync>;

/// Trash a session by id, returning the notice to show (gh #75).
/// The store keeps the directory under trash for recovery.
pub type DeleteSession = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

/// Every live bookmark as `(name, record id)` pairs, sorted by name
/// (gh #37, FR-SESS-10).
pub type ListLabels = Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

/// Clones the live session at its tip under the optional name,
/// returning the new session's `(id, title)` (gh #205). The host
/// switches through [`SwitchSession`]; this hook only duplicates.
pub type CloneSession =
    Arc<dyn Fn(Option<String>) -> Result<(String, String), String> + Send + Sync>;

/// Re-runs discovery without restarting (gh #130).
pub type Reload = Arc<dyn Fn() -> ReloadReport + Send + Sync>;

/// Lists a scope's sessions, newest first (`/resume`, R2, gh #395 slice 4).
///
/// The scope is the whole difference between the two listings, so it is the
/// argument rather than a second hook: one listing body, one empty-session
/// filter, one order.
pub type SessionList =
    Arc<dyn Fn(crate::resume::ResumeScope) -> Vec<crate::resume::SessionEntry> + Send + Sync>;

/// The command that opens a session this interface **cannot switch to in
/// place**, ready to paste (gh #395 slice 4); `None` when the host cannot name
/// one.
///
/// A row can belong to another project - the `all` scope lists them - and LCA's
/// workspace root, trust decision, permission store and shell are resolved at
/// startup for one folder. Switching a session from another project in place
/// would point its tools at the wrong tree, so the host refuses and this hook
/// says how to open it where it lives (`lca --session <dir>`). One sentence,
/// and the reader is never left with a row that does nothing.
pub type ResumeElsewhere = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Switches the live session to `id` and returns its records (R3); `None`
/// when the session cannot be opened. Records rather than lines: the
/// transcript replays them with the live rendering (FR-UI-7), not a
/// plain-text dump.
pub type SwitchSession = Arc<dyn Fn(&str) -> Option<Vec<lca_protocol::Record>> + Send + Sync>;

/// Points the host's **current-session cell** at `id` without reading or
/// replaying anything (gh #635), reporting whether it landed.
///
/// Distinct from [`SwitchSession`], which is the *display* operation (switch,
/// replay, bind). This one is the **write target**: it exists so a turn can be
/// bound to the tab that owns it at the moment it starts, rather than to
/// whichever tab the reader happens to be looking at. A host that omits it
/// keeps the old lazy behaviour - the turn writes wherever the cell points -
/// which is why every host that supports tabs must set it.
pub type BindSession = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Creates a fresh session in the working directory and returns its
/// id (gh #209); `None` when the host cannot (a tab reports it,
/// never invents an id).
pub type NewSession = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Resolves a user attachment hash to `(media type, bytes)` for the
/// replayed transcript; `None` when the file is gone.
pub type LoadAttachment = Arc<dyn Fn(&str) -> Option<(String, Vec<u8>)> + Send + Sync>;

/// Writes plan mode's new value to the session's log (gh #409 §4.1), returning
/// why a write failed. The interface has toggled its own view already; a
/// failed write must be reverted and said out loud, because a resumed session
/// that disagrees with the badge is worse than a toggle that refused.
pub type PlanModePersist =
    Arc<dyn Fn(lca_protocol::plan::PlanModeChange) -> Result<(), String> + Send + Sync>;

/// The mode and plan a resumed session's own log says it had (gh #409
/// §4.1b): the latest `plan-mode` record and the assistant messages that
/// carry the `Plan:` block and `[DONE:n]` markers, read over the audit view so
/// a compaction cannot hide them. The default snapshot (off, no plan) when the
/// session cannot be read.
pub type ResumePlanMode = Arc<dyn Fn(&str) -> lca_protocol::plan::PlanSnapshot + Send + Sync>;

/// Start the **conversation index** pass for these session ids (gh #395 slice 5).
///
/// Lazily and on the host's own thread: reading every log to answer a keystroke
/// would undo the streaming listing, so a session's text is read when a query needs
/// it. The chunks come back through the **same** channel as the listing
/// (`SessionStreamPoll`) - one producer shape, one poll, one repaint rule - and a
/// new start replaces that channel's receiver, which is why the interface runs one
/// pass at a time.
///
/// `lca-ui::resume::SessionText` is what a chunk carries; an unreadable log is sent
/// as an empty text rather than an error, so one bad session cannot fail a query.
pub type SessionIndexStart = Arc<dyn Fn(Vec<String>) + Send + Sync>;

/// Start a **streaming** session listing for a scope (gh #395 slice 3, slice 4):
/// the host begins reading the store on its own thread and hands the picker the
/// first batch immediately. The receiver lives in the host, not the picker, so
/// the picker stays plain data and a closed picker cannot leak a thread's
/// channel. Starting again replaces the receiver, which is what a scope switch
/// and a post-rename refresh both do.
pub type SessionStreamStart = Arc<dyn Fn(crate::resume::ResumeScope) + Send + Sync>;

/// Drain the batches that have arrived since the last poll (gh #395 slice 3).
///
/// One call may return several batches - a fast producer can queue a burst
/// between frames - and the interface applies them all before painting once, so
/// a burst costs one repaint rather than one per batch. An empty vec means
/// nothing new.
pub type SessionStreamPoll = Arc<dyn Fn() -> Vec<crate::resume::SessionBatch> + Send + Sync>;

/// One queued session-control action the interface loop applies to the live
/// session (gh #135). The host's `SessionControlSource` queues these; the loop
/// drains them once per iteration through [`SessionControlPoll`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionControlAction {
    /// Queue a user prompt: a follow-up while a turn runs, a new turn when idle.
    SubmitPrompt(String),
    /// Cancel the in-flight turn.
    AbortTurn,
    /// Switch the active session to an existing id.
    SwitchSession(String),
    /// Queue a user prompt for the named session (gh #661): a hook running in
    /// a background turn submits to its own owner, never the visible tab.
    SubmitPromptFor {
        /// Target session id pinned by the calling turn or command.
        session_id: String,
        /// The prompt text.
        text: String,
    },
    /// Cancel the turn only when the named session owns it (gh #661).
    AbortTurnFor {
        /// Session id pinned by the calling turn or command.
        session_id: String,
    },
}

/// The interface-side facts the host's session-control source needs on each
/// poll (gh #135). The host pairs these with its own model/provider cells and
/// publishes the combined [`lca_tools::SessionInfo`] to the source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionControlView {
    /// The visible session id, when there is one.
    pub session_id: Option<String>,
    /// Prompt tokens used by the last model call on the live tab.
    pub context_used: u64,
    /// Whether a turn is running.
    pub turn_running: bool,
}

/// Drain queued session-control actions and publish the live session facts
/// (gh #135). Called once per loop iteration; returns the actions to apply in
/// order.
pub type SessionControlPoll =
    Arc<dyn Fn(SessionControlView) -> Vec<SessionControlAction> + Send + Sync>;
