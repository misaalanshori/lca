//! The ui-world adapter: the inputs the CLI hands the interface, the
//! modal state (permission, the `/login` picker/secret/grant, an extension
//! modal, the side panel), and the effect vocabulary the `ui` world speaks.
//!
//! Editing, the transcript, and key routing live in [`crate::chat`] on the
//! engine's widgets (ADR-0037: one editor, one key vocabulary). This module
//! is single-purpose: it holds no buffer and no rendering.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use crate::state_persona::{PersonaApply, PersonaCheck, PersonaList};
use std::sync::mpsc::SyncSender;

use lca_protocol::{TurnEvent, TurnOutcome};

// The host-hook aliases live in `state_hooks.rs` (gh #574); every public path
// below still resolves through this re-export, exactly as `setting_row.rs`'"'"'s
// types do (gh #30).
pub use crate::state_modals::{
    BranchChoice, BugDescription, BugInspection, BugReview, BugStep, CommandConfirm,
    DialogExchange, DialogModal, GrantPrompt, LoginHistoryEntry, PermissionModal, PickerPrompt,
    SecretPrompt, SwitchPrompt,
};

pub use crate::state_hooks::{
    BindSession, BranchHere, BranchSummaryPoll, BranchSummaryStart, BugResolve, CacheMissNotice,
    CancelBugSummary, ClipboardFilesReader, ClipboardReader, ClipboardWriter, CloneSession,
    CommandInvoker, CompactPoll, CurrentSessionId, DeleteSession, DisplayTuningHook,
    DoubleEscapeAction, EditorComponentRenderer, ExternalEditor, ForkAt, ForkAtRecord, GrantList,
    GrantRevoke, InteractiveShell, KeyInjector, ListLabels, LoadAttachment, LoginCancel,
    LoginComplete, LoginConfirm, LoginPick, LoginPoll, LoginRequest, McpAction, McpPoll,
    ModelCycle, ModelDetail, ModelFacts, ModelList, ModelRefresh, ModelSave, NewSession, OpenUrl,
    PlanModePersist, PollBugSummaryState, ProjectSettingPersist, PromptTemplates, RecordTurn,
    RegionInteractor, RegionRenderer, Reload, RenameSession, ResumeElsewhere, ResumePlanMode,
    SaveScopedModels, ScopedModels, ScreenFrame, ScreenModePersist, ScreenPublisher,
    SessionControlAction, SessionControlPoll, SessionControlView, SessionIndexStart, SessionList,
    SessionStreamPoll, SessionStreamStart, SetLabel, SettingPersist, ShellHandle, ShellRunner,
    StageBug, StartBugSummary, SwitchConfirm, SwitchSession, ThinkingOffered, ThinkingSave,
    ThinkingSetter, ToolCardRenderer, TrustApply, TrustNeeded,
};

/// A one-line description of the running turn (NFR-28: state also has a
/// text cue, never color alone).
#[derive(Debug, Clone)]
pub struct TurnStatusLine {
    /// The text shown on the status line.
    pub text: String,
}

/// One row's credential provenance in the `/login` picker (gh #398 gap 4).
///
/// Structured rather than pre-painted so the picker decides the theme role at
/// paint time (a `✓` success, a cross-type warning, an unresolved error) and a
/// theme switch re-colours the row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CredentialStatus {
    /// Nothing is configured for this row.
    #[default]
    NotConfigured,
    /// A stored credential is configured for this row's kind.
    Configured,
    /// The credential resolves from this environment variable.
    Env(String),
    /// A stored credential record exists but cannot be used.
    Unresolved,
    /// A different credential kind already covers this provider; the string is
    /// that kind's display label (e.g. "API key").
    CoveredBy(String),
    /// This choice needs no credential (`auth = "none"`, a local endpoint).
    NotRequired,
}

/// One entry in the `/login` list picker. Display-ready: the host renders
/// it and never learns what the id means (ADR-0033 - provider-shaped data
/// stays in the extension).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerOption {
    /// The provider this choice belongs to; the picker mixes several.
    pub provider: String,
    /// The id handed back to `login-submit`: the extension's own
    /// preset id, whatever it declares (gh #188).
    pub id: String,
    /// Display line, e.g. "OpenRouter".
    pub label: String,
    /// Right-hand hint, e.g. "openrouter.ai".
    pub hint: String,
    /// The credential type this row asks for (display label, e.g. "API key",
    /// "subscription"); shown as a badge only when the picker mixes types.
    pub auth_type: String,
    /// Where this row's credential comes from, if anywhere (gh #398 gap 4).
    pub credential: CredentialStatus,
}

/// What `/login <provider>` should do next, decided by the CLI.
#[derive(Debug)]
pub enum LoginNext {
    /// The CLI already handled it (OAuth, already signed in, refusal); show
    /// this text.
    Message(String),
    /// Ask the user for one line through a modal; the answer goes to the
    /// [`LoginComplete`] seam. Masked for a secret, plain for a base URL or
    /// a model id.
    Secret {
        /// The provider the value belongs to.
        provider: String,
        /// The prompt to show, e.g. "API key for openai-compatible".
        label: String,
        /// Render as asterisks (a secret) or as typed (a URL, a model id).
        masked: bool,
    },
    /// Offer the list picker (ADR-0033); the choice goes to the
    /// [`LoginPick`] seam.
    Picker {
        /// The choices to show, in order.
        options: Vec<PickerOption>,
    },
    /// Offer to switch this session to the provider just signed in to
    /// (gh #177); the answer goes to the [`SwitchConfirm`] seam. The
    /// surviving half of the old stranded message: instead of reporting
    /// that the session still uses the old provider, the flow asks.
    ConfirmSwitch {
        /// The provider just signed in to.
        provider: String,
        /// The question to show, e.g. "switch this session to `codex`?".
        prompt: String,
    },
    /// Offer an ad hoc `net` grant for the endpoint host the login flow
    /// just named (FR-PERM-16); the answer goes to the [`LoginConfirm`]
    /// seam.
    Grant {
        /// The provider whose endpoint this is.
        provider: String,
        /// The exact host being added.
        host: String,
        /// The consent text naming the host.
        prompt: String,
    },
    /// The provider refused the sign-in: show why, and ask for the secret again.
    AskAgain {
        /// The reason shown above the field (and added to the trail).
        why: String,
        /// The provider the value belongs to.
        provider: String,
        /// The prompt to show, e.g. "API key (input hidden)".
        label: String,
        /// Render as asterisks (a secret) or as typed (a URL, a model id).
        masked: bool,
    },
    /// A background step is running (R4): the interface shows a
    /// cancellable waiting state and polls [`LoginPoll`] each frame, so a
    /// slow OAuth callback can never freeze the app. `label` names the
    /// step and, once known, carries the auth URL.
    Waiting {
        /// The line the waiting modal shows.
        label: String,
    },
}

pub use crate::mcp_types::{
    McpBeginSignIn, McpCancelSignIn, McpDetail, McpList, McpServerDetail, McpServerRow,
    McpSnapshot, McpSubmitRedirect, McpToolRow,
};

/// What a background branch summary is doing (gh #601).
///
/// The `/tree` navigator triggers a summary on the interface thread and the
/// call itself runs on a host thread, so the interface paints a running state
/// *before* the answer exists. This is [`CompactState`]'s shape one verb over:
/// `Running` raises the separator, `Done` posts the notice (or the provider
/// error, which is never swallowed) and rests it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum BranchSummaryState {
    /// Nothing in flight.
    #[default]
    Idle,
    /// A provider call for the abandoned path is running now.
    Running,
    /// Finished - or failed; the string is the notice to show either way.
    ///
    /// A `String`, unlike [`CompactState::Done`]: this notice is a **short** line
    /// (`summarized branch at … · N chars`) and the summary itself reaches the
    /// transcript through the record's replay as a branch card (gh #393), so there is
    /// no prose here to fold.
    Done(String),
}

/// What a background `/bug` summary is doing (gh #411).
///
/// The `BranchSummaryState` shape one verb over: the model call runs on a host
/// thread, the interface paints the wait, and the finished inspection (or named
/// refusal) is handed over once by the poll.
#[derive(Clone)]
pub enum BugSummaryState {
    /// Nothing in flight.
    Idle,
    /// A summary model call is running; the `/bug` flow stays on its wait screen.
    Running,
    /// Finished - or failed. `Ok` is the staged summary bundle's inspection.
    Done(Result<BugInspection, String>),
}

/// How a compaction ended, in the shape the interface paints (gh #393).
///
/// The split exists because the two ends are different *kinds* of message. A summary
/// is a meta event - the wall gh #393 was filed about - and belongs in the transcript
/// folded, exactly as a turn-driven compaction's marker does. A failure is a refusal
/// to act, which the dock states once and the transcript does not keep.
#[derive(Debug, Clone, PartialEq)]
pub enum CompactOutcome {
    /// The summary the run wrote: a card, with the prose behind the fold, plus
    /// the summarization call's own usage for the cost line (gh #402).
    Summary(String, Option<lca_protocol::Usage>),
    /// Why nothing was written; the dock line, because it asks the reader to act.
    Failed(String),
}

/// The background compaction's state.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum CompactState {
    /// Nothing in flight.
    #[default]
    Idle,
    /// Summarizing now, for the reason the separator names (gh #388 gap 2).
    Running(crate::CompactionReason),
    /// Finished - or failed. The outcome says which, because a summary is painted
    /// as a folded card and a failure is a dock line (gh #393).
    Done(CompactOutcome),
}

/// Escape sequences and other control characters become visible text
/// before anything is drawn: spans carry data, never control codes
/// (FR-UI-2, ADR-0003). Tabs and newlines collapse to spaces because
/// the host owns layout.
pub fn sanitize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\n' | '\t' | '\r' => out.push(' '),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Like [`sanitize_text`], but keeps newlines: for block output whose
/// layout the host decided (a command's multi-line result, a notice). Tabs
/// and carriage returns become spaces; other control characters become
/// visible text, so an escape sequence still cannot reach the terminal.
pub fn sanitize_block(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\n' => out.push('\n'),
            '\t' | '\r' => out.push(' '),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Strip Windows' verbatim (`\\?\`) path prefix for **display only**.
/// The canonical form is load-bearing: the `fs` scope-escape check and
/// process spawn both compare against it, so this must never be used
/// there. `\\?\UNC\server\share` keeps its meaning as `\\server\share`.
/// Off Windows (or for an already-plain path) the string is unchanged.
pub fn display_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    path.to_string()
}

// The login-step application (and the sign-in-URL capture that goes with it)
// lives in `login_step.rs` after the ceiling split; the public path is unchanged.
pub use crate::login_step::{apply_login_next, end_login, record_login_answer, take_login_trail};

/// A streamed `!`/`!!` shell event (R4).
#[derive(Debug, Clone)]
pub enum ShellEvent {
    /// A chunk of combined output.
    Chunk(String),
    /// The command finished; the shell-convention exit code (`None` when
    /// signalled).
    Done(Option<i32>),
}

/// One row in the grants view (S8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantEntry {
    /// `true` for the install-consent group (extension enablement and the
    /// project's approved proposal set), `false` for the ad hoc group.
    pub install_consent: bool,
    /// The extension or subject the grant belongs to.
    pub subject: String,
    /// The granted pattern, or the enablement state.
    pub detail: String,
    /// Whether the grants view can revoke it in place (the store's own write
    /// path); the install-consent group names its manual path instead.
    pub revocable: bool,
    /// The allow/deny rule this row stands for, so that removing it does not
    /// depend on the text shown.
    pub rule: Option<lca_permissions::RuleView>,
}

/// One `/model` picker row: `(raw id, display label)`.
///
/// The label may carry pi's `model (provider)` decoration (issue #3); the
/// id is what resolution, session metadata, and provider calls use and is
/// never decorated (G2: labels decorate display only, both directions
/// tested).
pub type ModelRow = crate::chat_model_search::ModelEntry;

/// One row of the `/scoped-models` checklist (gh #204): the model id,
/// its display label, its context window (0 when the provider says
/// nothing), and whether it is in the quick-cycle rotation now.
#[derive(Debug, Clone)]
pub struct ScopedModelRow {
    /// The raw model id (what the scope saves).
    pub id: String,
    /// The display label (provider badge included).
    pub label: String,
    /// The context window in tokens (0 = unknown).
    pub context: u32,
    /// In the rotation now.
    pub enabled: bool,
}

/// The live display tunables (gh #82, pi's "Terminal and display"
/// inventory): plain values a hook refreshes from the config cell, so
/// a `/settings` cycle applies without a restart. Absent means the
/// product defaults (each mirroring its `lca-config` default).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayTuning {
    /// Autocomplete popup rows, 3-20.
    pub autocomplete_max_visible: u8,
    /// Editor horizontal padding cells, 0-3.
    pub editor_padding_x: u8,
    /// Spinner frames (`ui.spinner_frames`, gh #388): comma-separated glyphs;
    /// empty hides the spinner and mounts no animation timer.
    pub spinner_frames: String,
    /// Transcript left margin, 0|1.
    pub output_pad: u8,
    /// Fullscreen scrollbar: `auto`, `always`, or `hidden`.
    pub fullscreen_scrollbar: String,
    /// Copy on text selection in fullscreen.
    pub fullscreen_copy_on_select: bool,
    /// Fullscreen wheel lines: `auto` (three) or 1-100.
    pub fullscreen_wheel_lines: String,
    /// Fullscreen exit output: `transcript` or `resume-hint`.
    pub fullscreen_exit_output: String,
    /// Display inline images.
    pub show_images: bool,
    /// Inline image width cap in cells.
    pub image_width_cells: u16,
    /// OSC 9;4 taskbar progress around turns.
    pub show_progress: bool,
    /// Gh #369: animate a braille spinner in the terminal title while the
    /// unified working condition holds. Default off (ambient motion is opt-in).
    pub title_spinner: bool,
    /// Gh #369: emit a desktop notification when a turn finishes. Default off.
    pub notify_on_complete: bool,
    /// Clear the rows content left behind when it shrinks (gh #538, pi's
    /// `terminal.clearOnShrink`). Scrollback mode only: the alt screen repaints
    /// its whole viewport anyway.
    pub clear_on_shrink: bool,
    /// Ask the terminal to show its own cursor at the caret as well as the
    /// painted one (gh #371 bug 4, pi's `ui.showHardwareCursor`). An
    /// **accessibility opt-in**, default `false`: a screen reader, a magnifier or
    /// a blinking-cursor user needs a real cursor, and a reverse-video cell
    /// painted into a row is none of those things. It changes the `?25h`/`?25l`
    /// policy at the marker and nothing else - the marker's position, and so
    /// `hardware_cursor_row`, are identical either way.
    pub show_hardware_cursor: bool,
    /// Downscale images before sending.
    pub auto_resize_images: bool,
    /// Code block content indent.
    pub code_block_indent: String,
    /// Mermaid rendering: `off`, `final`, or `streaming`.
    pub mermaid: String,
    /// How fenced code blocks are framed (`markdown.codeblock_border`).
    pub codeblock_border: lca_tui::widgets::markdown::CodeBlockBorder,
    /// How much of the startup header draws (gh #399).
    ///
    /// The three rungs `ui.quiet_startup` already documents, named for what they
    /// draw rather than for the setting's spellings - `lca-ui` maps the setting, it
    /// does not learn it.
    pub startup_header: StartupHeaderRung,
    /// The product version and ABI the header prints - `lca --version`'s own two
    /// values, so the header and `--version` cannot disagree.
    pub startup_version: (String, String),
}

impl Default for DisplayTuning {
    /// Pi-matching defaults (each mirrors its config default).
    fn default() -> Self {
        DisplayTuning {
            autocomplete_max_visible: 5,
            editor_padding_x: 0,
            spinner_frames: crate::separator::DEFAULT_SPINNER_FRAMES.to_string(),
            output_pad: 1,
            fullscreen_scrollbar: "auto".to_string(),
            fullscreen_copy_on_select: true,
            fullscreen_wheel_lines: "auto".to_string(),
            fullscreen_exit_output: "transcript".to_string(),
            show_images: true,
            image_width_cells: 60,
            show_progress: true,
            title_spinner: false,
            notify_on_complete: false,
            clear_on_shrink: false,
            show_hardware_cursor: false,
            auto_resize_images: true,
            code_block_indent: "  ".to_string(),
            mermaid: "streaming".to_string(),
            codeblock_border: lca_tui::widgets::markdown::CodeBlockBorder::default(),
            startup_header: StartupHeaderRung::default(),
            startup_version: (String::new(), String::new()),
        }
    }
}

/// How much of the startup header draws (gh #399).
///
/// The three rungs are `ui.quiet_startup`'s own, named for what they print. A
/// quiet startup is the setting's whole point, so the host maps the setting onto
/// this and the renderer only has to know three cases.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum StartupHeaderRung {
    /// Nothing at all (`true`).
    Hidden,
    /// The version row only, as before #399 (`"header"`).
    VersionOnly,
    /// The logo block: mark, version, live hints, nudge (`false`; the default).
    #[default]
    Full,
}

/// The user's trust choice from `/trust` or the startup prompt (ADR-0039).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustChoice {
    /// Remember this decision for the project.
    Persist(bool),
    /// Apply it only for this session.
    Session(bool),
}

#[path = "setting_row.rs"]
mod setting_row;
pub use setting_row::{SettingRow, SettingsRows};

/// Gh #397: the tri-state a project override actually has.
///
/// The cycle is `Inherit → On → Off → Inherit`, and **only `On`/`Off` write
/// a key**: `Inherit` is the key's absence, never `= false`. Off is a real
/// override (it beats a user-level `true`); inherit is the absence of an
/// opinion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProjectOverride {
    /// The project file does not mention the key: inherit the user file or
    /// the default.
    #[default]
    Inherit,
    /// The project file sets the key to the row's "on" value.
    On,
    /// The project file sets the key to the row's "off" value.
    Off,
}

impl ProjectOverride {
    /// The next state in the cycle, forward or back.
    #[must_use]
    pub fn step(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::Inherit, true) | (Self::Off, false) => Self::On,
            (Self::On, true) | (Self::Inherit, false) => Self::Off,
            (Self::Off, true) | (Self::On, false) => Self::Inherit,
        }
    }

    /// The word the row shows (NFR-28: a word, never colour alone).
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::On => "on",
            Self::Off => "off",
        }
    }

    /// The state a project file's value for `on`/`off` means. A value that is
    /// neither (a free-text or enum key) cannot be expressed as on/off, so it
    /// reads as `Inherit` and the row stays a normal cycle.
    #[must_use]
    pub fn from_value(value: Option<&str>, on: &str, off: &str) -> Self {
        match value {
            Some(value) if value == on => Self::On,
            Some(value) if value == off => Self::Off,
            _ => Self::Inherit,
        }
    }
}

pub use crate::chat_models::{LabelRecord, SessionTree, TreeFilterMode, TreeRow, TreeRowKind};
pub use crate::chat_pickers::TreeFilter;
pub use crate::chat_tree::TreePicker;

/// Open a `/tree` navigator over rows under a filter's config spelling
/// (gh #394): the seam the regression suite opens the navigator through,
/// so a shipped-defect guard can assert the painted frame without a host.
pub fn tree_picker(rows: Vec<TreeRow>, filter: &str) -> TreePicker {
    TreePicker::from_filter_name(rows, filter)
}
pub use crate::ui_state::UiState;

/// Forks at the nth user message, returning the new branch's id.
/// What a fork call reports (gh #203): the new session id when the
/// fork landed (so the interface can switch in-process), plus the
/// notice text either way.
#[derive(Debug, Clone)]
pub struct ForkReport {
    /// The forked session's id; `None` when the fork failed.
    pub id: Option<String>,
    /// The notice to show (success names the fork, failure the cause).
    pub notice: String,
}

/// What a `/reload` refreshed (gh #130): the notice names it, the
/// themes and keybindings apply interface-side (the host owns the
/// files, the interface owns its state).
#[derive(Debug, Clone, Default)]
pub struct ReloadReport {
    /// One line for the transcript notice.
    pub notice: String,
    /// Fresh theme names for the `/theme` picker.
    pub themes: Vec<String>,
    /// Fresh key bindings for the key manager.
    pub key_bindings: std::collections::BTreeMap<String, Vec<String>>,
    /// A key file problem, when the file failed (defaults hold).
    pub keybinding_error: Option<String>,
}
/// The live slash-command table after a registry change (gh #664): names the
/// router accepts and their typed argument completions.
#[derive(Debug, Clone, Default)]
pub struct CommandTable {
    /// Slash commands offered by completion/dispatch.
    pub slash_commands: Vec<String>,
    /// Commands the host invokes off the interface thread (gh #224).
    pub dialog_commands: Vec<String>,
    /// Each extension command's typed argument completion, by full name.
    pub command_completions: std::collections::BTreeMap<String, lca_protocol::Completion>,
}

/// Re-read the live slash-command table after a registry change (gh #664).
pub type LiveCommands = Arc<dyn Fn() -> CommandTable + Send + Sync>;

/// Optional host hooks the interface calls (P6): an external editor, the
/// `!`/`!!` shell path, and screen-mode persistence. Default: all absent,
/// so a host that wires none still gets the in-app behavior.
#[derive(Default)]
pub struct UiHooks {
    /// The extension side panel's visibility predicate (gh #373 gap 6): `(cols, rows)`
    /// to whether the panel should show at that size.
    ///
    /// Asked on every frame, which is the point - a host that wants a responsive HUD
    /// ("hide the panel below 90 columns") sets one closure instead of rebuilding the
    /// panel's options on every resize. Absent means always show it while open, so
    /// every host that does not set it keeps the behaviour it had.
    pub panel_visible: Option<Arc<dyn Fn(u16, u16) -> bool + Send + Sync>>,
    /// `/bug`: stage a scrubbed transcript bundle from the reporter's answers
    /// and hand back the inspection screen plus the confirm/cancel decision (gh
    /// #411). Absent keeps the one-shot bundle `lca bug` uses, with no gate.
    pub stage_bug: Option<StageBug>,
    /// `/bug` → `summarize instead`: start the model summary on a worker (gh
    /// #411). Absent means the choice is refused on the mode screen.
    pub start_bug_summary: Option<StartBugSummary>,
    /// Poll the background `/bug` summary once per loop tick; `Done` is handed
    /// over once (the `CompactPoll` rule).
    pub poll_bug_summary: Option<PollBugSummaryState>,
    /// Cancel a background `/bug` summary on Escape or teardown (gh #411).
    pub cancel_bug_summary: Option<CancelBugSummary>,
    /// Run a shell command for `!`/`!!` mode; the `bool` is `true` for
    /// `!!` (excluded from the model's context). Returns the combined
    /// output to show in the transcript.
    pub run_shell: Option<ShellRunner>,
    /// Open `$EDITOR`/`$VISUAL` on the prompt text; `None` aborts. The
    /// terminal is restored around the call.
    pub external_editor: Option<ExternalEditor>,
    /// Run an interactive `!` command with the terminal handed to it (gh #407).
    pub run_interactive: Option<InteractiveShell>,
    /// Persist a runtime screen-mode change (fullscreen = `true`).
    pub persist_screen_mode: Option<ScreenModePersist>,
    /// Persist a runtime setting choice to the config file (E2):
    /// `/theme` writes `ui.theme`, `/thinking` writes `thinking`.
    pub persist_setting: Option<SettingPersist>,
    /// Persist a setting to the **project** file (gh #397), where `None`
    /// removes the key. Absent means the host cannot write a project layer,
    /// and the picker then shows the tri-state read-only rather than
    /// pretending an edit landed.
    pub persist_project_setting: Option<ProjectSettingPersist>,
    /// Whether the project layer is live in this session (FR-PERM-9): a
    /// project file is ignored until the project is trusted. The picker uses
    /// this to tell the user that a write landed in the file but will not take
    /// effect yet, rather than pretending it applied (gh #397).
    pub project_layer_trusted: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// The live model list for `/model` (falls back to the startup
    /// `UiOptions::models` when absent).
    pub models: Option<ModelList>,
    /// The background refresh for `/model` (gh #396): `Ok(rows)` updates the
    /// cached list, `Err(provider)` names the provider that failed.
    pub model_refresh: Option<ModelRefresh>,
    /// Detail-line facts for the highlighted `/model` row (gh #396).
    pub model_detail: Option<ModelDetail>,
    /// The prompt templates for `/name` commands (gh #58): collected
    /// live, so a new file works without a restart. Absent keeps the
    /// unknown-command refusal.
    pub prompt_templates: Option<PromptTemplates>,
    /// What Esc Esc does with an empty editor (gh #132).
    pub double_escape_action: Option<DoubleEscapeAction>,
    /// The live display tunables (gh #82).
    pub display_tuning: Option<DisplayTuningHook>,
    /// The current session's id (gh #82's resume hint).
    pub current_session_id: Option<CurrentSessionId>,
    /// Plan mode's live state (gh #409 §4.1): the one cell the badge, the
    /// command/key, and the turn runner read. Global to the interface until a
    /// turn carries its own mode; the guard's safe direction is that an
    /// interface-wide "on" blocks every tab's writes.
    pub plan_mode: Arc<lca_protocol::plan::PlanMode>,
    /// Append a `plan-mode` record for the active session. Absent in a host
    /// with no store (a fixture): the toggle still works for this run, and the
    /// mode is documented as session-only.
    pub persist_plan_mode: Option<PlanModePersist>,
    /// Read a resumed session's mode from its log. Absent means the records
    /// the switch already replayed are the only source.
    pub resume_plan_mode: Option<ResumePlanMode>,
    /// This run's session store is volatile (`--no-session`, gh #675): the
    /// interface must not print a resume hint, because the store root is
    /// deleted when the run exits.
    pub volatile: bool,
    /// Start a streaming `/resume` listing (gh #395 slice 3). Absent means the
    /// host can only answer `session_list` synchronously, and the picker opens
    /// with the whole list.
    pub start_session_stream: Option<SessionStreamStart>,
    /// Drain the `/resume` stream's arrived batches (gh #395 slice 3).
    pub poll_session_stream: Option<SessionStreamPoll>,
    /// Read the conversation of these sessions for `/resume`'s search index
    /// (gh #395 slice 5). Absent means search covers a row's metadata only, and the
    /// picker never shows an `Indexing` line.
    pub session_index: Option<SessionIndexStart>,
    /// One step of the model cycle for the cycle keys (`true` = forward).
    pub cycle_model: Option<ModelCycle>,
    /// `Ctrl+S` in the model picker: persist the highlighted model as the
    /// default (`model` in the user config), returning the notice.
    pub save_default_model: Option<ModelSave>,
    /// `/thinking`'s Enter: clamp the chosen level to the current model's
    /// set, store it, and return the notice.
    pub set_thinking: Option<ThinkingSetter>,
    /// `Ctrl+S` in the thinking picker: persist the highlighted level as the
    /// default for new sessions (gh #396). Mirrors `save_default_model`.
    pub save_default_thinking: Option<ThinkingSave>,
    /// `/persona`: validate a bundle against this session before applying any of it
    /// (gh #412). Absent means the host cannot reach the model set or the tool
    /// registry, so `/persona` refuses rather than applying blind.
    pub persona_check: Option<PersonaCheck>,
    /// `/persona`: apply an already-validated bundle.
    pub persona_apply: Option<PersonaApply>,
    /// `/persona`: every persona that applies in this session, in name order. An
    /// untrusted project's personas are **absent** here rather than listed as
    /// unusable - the loader does not parse an untrusted file, so there is nothing
    /// to list (FR-PERM-9).
    pub persona_list: Option<PersonaList>,
    /// The levels the `/thinking` picker offers (gh #41): the current
    /// model's allowed set in canonical order. Absent means every
    /// level (a host without per-model sets); unsupported levels are
    /// hidden, never merely clamped after the fact.
    pub thinking_offered: Option<ThinkingOffered>,
    /// The counted-miss notice supplier (gh #42); `None` stays silent.
    pub cache_miss_notice: Option<CacheMissNotice>,
    /// The `/scoped-models` checklist rows with scope flags (gh #204).
    pub scoped_models: Option<ScopedModels>,
    /// The checklist's Enter: persist the checked ids and update the
    /// live rotation, returning the notice.
    pub save_scoped_models: Option<SaveScopedModels>,
    /// The `/settings` selector's rows (gh #30); absent keeps the
    /// read-only `settings` command dump.
    pub settings_rows: Option<SettingsRows>,
    /// Applies a `/trust` choice.
    pub trust_apply: Option<TrustApply>,
    /// Whether the project needs a trust decision at startup.
    pub trust_needed: Option<TrustNeeded>,
    /// The live session's entry tree as structured rows (FR-UI-16,
    /// gh #37, gh #231).
    pub session_tree: Option<SessionTree>,
    /// Creates a fresh session for a new tab (gh #209).
    pub new_session: Option<NewSession>,
    /// The configured tree filter mode for `/tree` (gh #231).
    pub tree_filter_mode: Option<TreeFilterMode>,
    /// Bookmark a tree row by record id for `/tree` label editing
    /// (gh #231).
    pub label_record: Option<LabelRecord>,
    /// Branch at a tree row in place (gh #37, FR-UI-16).
    pub branch_here: Option<BranchHere>,
    /// The 1-based turn number a record belongs to (gh #394 AC4): `/tree`
    /// needs it to ask `revert.revert to-turn N` before branching back. Absent
    /// falls back to the tree's own user-row path count.
    pub record_turn: Option<RecordTurn>,
    /// Rename a session by id (gh #37, gh #395 slice 4): `/rename` passes the
    /// live tab's id, `/resume`'s `Ctrl+R` passes the highlighted row's.
    pub rename_session: Option<RenameSession>,
    /// Fork at the nth user message (0-based), reporting the new branch
    /// (FR-UI-16, gh #203).
    pub fork_at: Option<ForkAt>,
    /// Clone the live session at its tip under an optional name (gh #205).
    pub clone_session: Option<CloneSession>,
    /// Fork at a bookmark's record for `/jump` (gh #37).
    pub fork_record: Option<ForkAtRecord>,
    /// Bookmark a message for `/label` (gh #37).
    pub set_label: Option<SetLabel>,
    /// Trash a session from `/resume` (gh #75).
    pub delete_session: Option<DeleteSession>,
    /// List bookmarks for `/labels` (gh #37).
    pub list_labels: Option<ListLabels>,
    /// Re-run discovery without restarting (gh #130).
    pub reload: Option<Reload>,
    /// List a scope's sessions for `/resume` (R2, gh #395 slice 4).
    pub session_list: Option<SessionList>,
    /// The command that opens a session the interface cannot switch to in
    /// place, for a row from another project (gh #395 slice 4). Absent keeps
    /// the plain "cannot open" notice.
    pub resume_elsewhere: Option<ResumeElsewhere>,
    /// Switch the live session in place, returning its records (R3).
    pub switch_session: Option<SwitchSession>,
    /// Point the host's current-session cell at a tab's session without
    /// replaying (gh #635): the **write target** a turn is bound to when it
    /// starts, so a turn always writes to the tab that owns it.
    pub bind_session: Option<BindSession>,
    /// Whether the interface is going away (gh #635): cancelled by
    /// `TurnState::shutdown` before it joins the turn worker, so a blocking
    /// modal wait (`UiPrompt::ask`, `SessionDialogs::ask`) can answer `Denied`
    /// and let the join finish instead of wedging the process.
    ///
    /// A `CancelFlag` rather than a bool because the seams already poll one, and
    /// because "cancelled" is exactly the fact they need: nobody will answer.
    pub shutdown: lca_tools::CancelFlag,

    /// Drain queued session-control actions and publish the live session facts
    /// (gh #135). The host's source queues actions and reads the snapshot; the
    /// loop calls this once per iteration and applies what comes back.
    pub session_control: Option<SessionControlPoll>,
    /// Publish each painted frame to the host's screen bridge (gh #168).
    pub screen_publisher: Option<ScreenPublisher>,
    /// Drain raw keys queued for the interface input path (gh #168).
    pub key_injector: Option<KeyInjector>,

    /// Resolve an attachment hash to media type and bytes, so a replayed
    /// message shows its image (FR-UI-13).
    pub load_attachment: Option<LoadAttachment>,
    /// Write a selection to the system clipboard, verified (R6).
    pub copy_to_clipboard: Option<ClipboardWriter>,
    /// Read the clipboard's text for a right-button paste (gh #374 gap 4).
    pub read_clipboard: Option<ClipboardReader>,
    /// Read the clipboard's **copied file paths** (gh #403 gap 3): the first
    /// tier of the paste ladder, ahead of the image and text reads.
    pub read_clipboard_files: Option<ClipboardFilesReader>,
    /// Open a URL a click landed on (R6).
    pub open_url: Option<OpenUrl>,
    /// List the project's grants (S8).
    pub grants: Option<GrantList>,
    /// Revoke one grant (S8).
    pub revoke_grant: Option<GrantRevoke>,
    /// Poll a background login/identity step (R4); `Some` applies the next
    /// step, `None` keeps waiting. The loop calls it every tick.
    pub poll_login: Option<LoginPoll>,
    /// Poll a background `/compact`: `Running` raises the working state,
    /// `Done` posts the summary (or the refusal) as a notice and rests it.
    pub poll_compact: Option<CompactPoll>,
    /// Start a branch summary for the abandoned tip (gh #601): spawns and
    /// returns immediately, `Some` carrying a reason it could not start.
    pub start_branch_summary: Option<BranchSummaryStart>,
    /// Poll the branch summary: `Running` raises the separator's own state,
    /// `Done` posts the notice (or the named provider error) and rests it.
    pub poll_branch_summary: Option<BranchSummaryPoll>,
    /// Cancel the background login/identity step (R4), called on Escape
    /// while the waiting modal is open.
    pub cancel_login: Option<LoginCancel>,
    /// One `/mcp` verb (gh #53); absent with the status.
    pub mcp_action: Option<McpAction>,
    /// Poll a background `/mcp login` (gh #53); absent with the rest.
    pub poll_mcp: Option<McpPoll>,
    /// The MCP server table's version (gh #632 §1): a landing, a failure, or a
    /// re-plan moves it.
    ///
    /// The `/mcp` modal paints from a snapshot taken when it opened, and a
    /// finished worker lands on whichever thread happens to look next (a paint,
    /// the login poll). A version is the one signal that survives all of those:
    /// `Chat::tick` compares it, re-reads the snapshot when it moved, and asks
    /// for the frame that paints it.
    pub mcp_version: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    /// The `/mcp` modal's server list (gh #418 Phase G). Absent where the modal
    /// cannot exist (headless), which is what keeps the verb form working there.
    pub mcp_list: Option<McpList>,
    /// The modal's per-server detail fetch (gh #418 Phase G).
    pub mcp_detail: Option<McpDetail>,
    /// Start an interactive sign-in and answer its URL (gh #418 §3.4 item 3).
    pub mcp_begin_sign_in: Option<McpBeginSignIn>,
    /// Deliver a pasted redirect URL to a waiting flow (the SSH case).
    pub mcp_submit_redirect: Option<McpSubmitRedirect>,
    /// Abandon a waiting sign-in flow on `Esc`.
    pub mcp_cancel_sign_in: Option<McpCancelSignIn>,
    /// Fetch hub rows: installed plus catalogs, merged (#227). The
    /// chat runs it on a worker, never the interface thread.
    pub fetch_extensions: Option<crate::chat_hub::FetchExtensions>,
    /// Confirm an install the consent modal approved (#227): fire the
    /// worker now, report through `poll_install`.
    pub confirm_install: Option<crate::chat_hub::ConfirmInstall>,
    /// Poll a background install: `Some` posts its notice once (#227).
    pub poll_install: Option<crate::chat_hub::InstallPoll>,
    /// List managed extensions plus the strategy (gh #3): the
    /// manager reads local state, so the fetch is synchronous.
    pub list_managed: Option<crate::chat_extman::ListManaged>,
    /// Toggle one managed extension, persist + apply (gh #3).
    pub toggle_managed: Option<crate::chat_extman::ToggleManaged>,
    /// Cycle one extension's per-session override (gh #3): this session on,
    /// this session off, as in the project.
    pub cycle_managed: Option<crate::chat_extman::CycleManaged>,
    /// Pick the compaction strategy (gh #3).
    pub set_managed_strategy: Option<crate::chat_extman::SetManagedStrategy>,
    /// `/config`: resources grouped by owner and scope (gh #397 slice 3).
    pub list_config: Option<crate::chat_config::ListConfig>,
    /// `/config`: persist one synthesized resource rule in a scope's config
    /// file (gh #397 slice 3). Absent means the manager refuses toggles rather
    /// than pretending one landed.
    pub persist_resource_rule: Option<crate::chat_config::PersistResourceRule>,
    /// Session ids open in tabs right now (gh #665): the host's inbound HTTP
    /// mount table reads this set, and Chat keeps it in step with the tab list
    /// so every open tab's namespace stays routable across switches.
    pub open_sessions: Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
    /// The live slash-command table after a registry change (gh #664):
    /// `/reload`, `/ext` toggles and hub installs call this so a new command
    /// dispatches and completes without a restart. Absent keeps the startup
    /// options table unchanged.
    pub live_commands: Option<LiveCommands>,
    /// Pre-parse markdown transforms in registration order (gh #12),
    /// collected by the host from native extensions. Empty by default -
    /// no consumer, no rewriting.
    pub markdown_transformers: Vec<lca_tui::widgets::markdown::MarkdownTransformer>,
    /// Extension-owned autocomplete trigger prefixes (gh #408). The host builds
    /// this from the live extension registry when it assembles [`UiOptions`];
    /// each entry wraps an async query over the registry cell, so `/reload`
    /// swaps the handle behind the same prefix. Empty by default (the built-in
    /// providers own the editor's completion chain alone).
    pub autocomplete_triggers: Vec<lca_tui::widgets::autocomplete::trigger::RegisteredTrigger>,
}

/// What the interface alone knows about the transcript at export time (gh #404
/// slice 1): which tool cards the reader had open, and the live theme's colour
/// variables.
///
/// A cell, for the same reason `model_label` and `thinking` are cells: the two
/// owners are different. The interface sees the state; the host writes the
/// file. The interface fills it when `/export` is dispatched, so it is exact at
/// the moment it matters and costs nothing on the frames in between.
#[derive(Debug, Clone, Default)]
pub struct ExportView {
    /// Call ids whose tool card was open when the export was asked for.
    pub expanded: Vec<String>,
    /// The page's CSS custom properties, as `(name, #rrggbb)` from the live
    /// theme (`lca_ui::theme::css_vars`).
    pub theme_vars: Vec<(String, String)>,
    /// Overridden card rows keyed by call id (gh #407 §4.4), both states, so
    /// the exported page carries what the reader saw rather than only the
    /// generic cards.
    pub cards: std::collections::BTreeMap<String, lca_protocol::ToolCardViews>,
}

/// Static inputs for the interface.
pub struct UiOptions {
    /// `provider/model` for the status line - a cell, because the
    /// status line shows the session's model and `/model` rewrites it.
    pub model_label: std::sync::Arc<std::sync::Mutex<String>>,
    /// The active model's context window in tokens (0 = unknown), a cell so
    /// `/model` updates it and the footer refreshes every frame (FR-UI-20).
    pub context_window: std::sync::Arc<std::sync::Mutex<u64>>,
    /// The session's thinking level (`thinking`, R1): `None` is the
    /// provider's own default. A cell, because `/thinking` rewrites it and
    /// the footer shows it every frame.
    pub thinking: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    /// The configured theme setting (`ui.theme`, S5): a built-in name, a
    /// custom theme's name, or `auto` for the detected terminal scheme.
    pub theme: String,
    /// What `/export`'s HTML page must carry from this interface: the open tool
    /// cards and the live theme's colours (gh #404 slice 1). The host reads it
    /// when it writes the page; a host that never exports ignores it.
    pub export_view: std::sync::Arc<std::sync::Mutex<ExportView>>,
    /// Where custom theme files resolve, in order (gh #70):
    /// explicit `--theme` dirs first, then `<config>/themes` unless
    /// `--no-themes` skipped it.
    pub theme_extra_dirs: Vec<PathBuf>,
    /// The `/theme` picker's names (built-ins plus custom files).
    pub themes: Vec<String>,
    /// Conversation lines already resolved for display: warnings and
    /// status notices that surround the transcript (resume).
    pub initial_lines: Vec<String>,
    /// The startup header (gh #400 gaps 2 and 3): the compact line(s) and the
    /// expanded table, kept separately from `initial_lines` because the header is
    /// an *entry* with state rather than a baked string - it toggles, and it must
    /// outlive `/new`.
    pub initial_header: (Vec<String>, Vec<String>),
    /// The resumed session's records, replayed with the live rendering
    /// (FR-UI-7) - user band, markdown, tool cards, image labels.
    pub initial_records: Vec<lca_protocol::Record>,
    /// Lines drawn after the transcript (the missing-provider report).
    pub initial_tail_lines: Vec<String>,
    /// Positional CLI messages (#109): the first is submitted when the
    /// interface opens, the rest queue as follow-ups in order.
    pub initial_messages: Vec<String>,
    /// Open the session picker when the interface opens (gh #110:
    /// bare `-r`), instead of starting on a fresh session.
    pub open_resume_picker: bool,
    /// Plain-text rendering (FR-UI-5). `ui.color = never`, which the colour ladder
    /// puts **above every other rung** (gh #600).
    pub plain: bool,
    /// The terminal colour rung the theme is built at (gh #600).
    ///
    /// Resolved once by the host from
    /// [`lca_tui::engine::colors::current_color_depth`] - a `&mut`-free field rather
    /// than a live read, because it is a property of the session's terminal and a
    /// theme rebuild must not see a different answer mid-session. `plain` still wins:
    /// the ladder itself maps `never` to `None`.
    pub color_depth: lca_tui::engine::colors::ColorDepth,
    /// Permission prompts are auto-approved this session (ADR-0042); the
    /// footer says so every frame.
    pub yolo: bool,
    /// Input captured before this loop existed (gh #400, type-while-loading).
    ///
    /// The host starts raw mode and its reader *before* the expensive startup
    /// load, so a keystroke typed in the first few hundred milliseconds is
    /// captured rather than interpreted by the shell's line discipline. The
    /// loop adopts the terminal this owns (no second reader, no handover) and
    /// replays the buffer in arrival order through its own handler. `None`
    /// keeps the old behaviour: the loop makes its own terminal.
    pub early_input: Option<crate::run_early_input::EarlyInput>,
    /// How much of a thinking run the transcript shows by default (R6).
    pub thinking_visibility: crate::transcript::ThinkingVisibility,
    /// How fenced code blocks are framed (gh #32): `full` keeps the
    /// shipped frame, `horizontal` drops the side pipes so a terminal
    /// copy is clean, `none` draws nothing.
    pub codeblock_border: lca_tui::widgets::markdown::CodeBlockBorder,
    /// Invoke a registered slash command (the registry supplies the
    /// table; `/stats` fills its built-in slot through an extension,
    /// ADR-0019). Arguments are the bare typed name and its argument
    /// text.
    pub invoke_command: CommandInvoker,
    /// Slash commands offered by completion.
    pub slash_commands: Vec<String>,
    /// Commands the host must invoke **off the interface thread** because
    /// they may call `lca:host/ui-dialogs` (gh #224): the router names, without
    /// the leading slash. The loop keeps running while one is in flight so the
    /// dialog it asks can be answered, then applies the returned plan.
    pub dialog_commands: Vec<String>,
    /// Each extension command's **typed argument completion** (gh #123), by full
    /// name without the slash. Absent means the command declared none.
    pub command_completions: std::collections::BTreeMap<String, lca_protocol::Completion>,
    /// Model rows (`(id, label)`) offered by `/model <Tab>` argument
    /// completion: the menu shows the label, the insert is the id.
    pub models: Vec<crate::state::ModelRow>,
    /// The session's permission-prompt sender, published by `run` so the
    /// host's own consent can ask *outside* a turn too (gh #31 review: the
    /// picker's endpoint consent). The interface owns the channel for the
    /// whole session; `None` before `run` starts.
    pub prompt_slot:
        std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::SyncSender<PromptRequest>>>>,
    /// The session's dialog sender (gh #124): a worker asking a
    /// host-rendered question. Published by `run` like `prompt_slot`;
    /// `None` before `run` starts.
    pub dialog_slot:
        std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::SyncSender<DialogExchange>>>>,
    /// Rows the host has ready for the `/model` picker after its consent
    /// finished (that flow's second step): a non-empty list opens the
    /// picker once; the host clears its cell as it hands them over.
    pub pending_models: Option<ModelList>,
    /// Workspace root for path completion.
    pub workspace: PathBuf,
    /// User key overrides from `keybindings.toml` (gh #66): action →
    /// keys, loaded by the host before `run`. Empty means defaults.
    pub keybinding_overrides: std::collections::BTreeMap<String, Vec<String>>,
    /// A `keybindings.toml` load failure, if any (gh #66): `run` shows
    /// it loud and keeps defaults. `None` means the file parsed (or is
    /// absent).
    pub keybinding_error: Option<String>,
    /// Extension trees per region (`None`: no ui-capable extension is
    /// registered, which is the default).
    pub render_regions: Option<RegionRenderer>,
    /// The tool-card override view (`None`: no extension grants the
    /// capability, so every card takes the generic path).
    pub tool_cards: Option<ToolCardRenderer>,
    /// The composer-row override view (`None`: no extension declares the
    /// `editor-component` capability, so the app editor draws the composer).
    /// The host keeps every key and the caret; the guest only paints rows.
    pub editor_component: Option<EditorComponentRenderer>,
    /// The live delegate fleet state (`None`: no fleet surface wired, so the
    /// footer shows no fleet rows).
    pub fleet: Option<lca_protocol::SharedFleet>,
    /// User interactions routed to extensions (FR-UI-6's only source).
    pub ui_events: Option<RegionInteractor>,
    /// The interface's ambient-ui callbacks (gh #407 §4.4): the slot the
    /// extension host calls `request-redraw` and `close-modal` through. The
    /// loop installs into it when it starts; empty is the no-op a headless
    /// run wants.
    pub ui_host: lca_protocol::ui::SharedUiHost,
    /// The background update check's finding, set once a check finds a
    /// newer release (FR-CFG-6; the status line reads it every frame).
    pub update_notice: Option<std::sync::Arc<std::sync::OnceLock<String>>>,
    /// The host's `/login` seam; `None` falls back to the registry's own
    /// identity command.
    pub login: Option<LoginRequest>,
    /// Stores a secret the user typed for `/login`.
    pub complete_login: Option<LoginComplete>,
    /// The user chose a `/login` picker entry.
    pub pick_login: Option<LoginPick>,
    /// Persists an ad hoc `net` grant the user approved at login.
    pub confirm_login_grant: Option<LoginConfirm>,
    /// Switches the session to a freshly signed-in provider.
    pub confirm_switch: Option<SwitchConfirm>,
    /// Host hooks (P6).
    pub hooks: UiHooks,
    /// Whether the session starts in the fullscreen (alt-screen) renderer.
    pub fullscreen: bool,
    /// How queued follow-ups flush at turn end (gh #76,
    /// `queue.follow_up_mode`): the host sets it from configuration.
    pub follow_up_mode: lca_protocol::QueueMode,
}

/// What a key press asks the loop to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Nothing external; keep editing.
    Continue,
    /// Submit the buffer as a user turn.
    Submit,
    /// Cancel the running turn (FR-CORE-5).
    CancelTurn,
    /// Open the external editor on the prompt text (FR-UI-15).
    ExternalEditor,
    /// Hand the terminal to an interactive `!` command (gh #407): the loop
    /// stops the interface, runs it with inherited stdio, and restarts - the
    /// same shape as [`Action::ExternalEditor`], because a fullscreen program on
    /// a pipe either refuses or blocks waiting for keys.
    InteractiveShell(String),
    /// Suspend to the background (gh #403 gap 4): `Ctrl+Z` where job control
    /// exists, and an honest notice where it does not.
    ///
    /// An [`Action`] rather than a message because the *loop* owns the terminal:
    /// handing the tty back is `leave` + `stop`, and naming that here keeps the
    /// interface from reaching for a screen it does not hold.
    Suspend,
    /// Copy `text` through both clipboard paths at once (gh #374 `/copy [N]`):
    /// the loop owns the terminal for OSC 52 and the host hook for native.
    CopyText(String),
    /// Exit the interface.
    Exit,
}

/// Map a key identifier (`engine::keys::parse_key`'s vocabulary) to the
/// `ui` world's interaction input.
pub fn key_input(key: &str) -> lca_protocol::UiInput {
    match key {
        "enter" => lca_protocol::UiInput::Submit {
            text: String::new(),
        },
        "escape" => lca_protocol::UiInput::Cancel,
        other => lca_protocol::UiInput::Key {
            key: other.to_string(),
        },
    }
}

/// Channels between the UI loop and the worker thread running a turn.
pub struct TurnChannels {
    /// Turn events flow to the UI.
    pub events: SyncSender<TurnEvent>,
    /// Permission requests flow to the UI.
    pub prompt: SyncSender<PromptRequest>,
    /// Messages the interface queues while the turn runs; the worker
    /// drains it at each model-call boundary (ADR-0038).
    pub steer: lca_protocol::SteerQueue,
    /// How the submitted prompt was queued (`None` for an ordinary
    /// submit): the ADR-0038 marker the turn's user record carries.
    pub queue: Option<lca_protocol::SubmitMode>,
    /// The session that owns this turn (gh #661): explicit identity carried
    /// to the worker so a visible-tab command cannot redirect its hooks,
    /// checkpoints or UI-state writes.
    pub session_id: String,
    /// The owning tab's delegate fleet cell (gh #674).
    pub fleet: lca_protocol::fleet::SharedFleet,
}

/// A worker asking for permission (FR-UI-4: `action` is the exact command
/// or path).
pub struct PromptRequest {
    /// The exact action display.
    pub action: String,
    /// Where the decision goes.
    pub respond: SyncSender<lca_permissions::Decision>,
    /// Whether the question is about an extension's request to a public
    /// website (gh #777): only those offer "allow all public sites".
    pub public_site: bool,
    /// When the **asker** stops waiting (gh #634). Past it the worker has
    /// already refused and dismissed the question, so the modal is withdrawn
    /// unanswered: a call that gave up must not leave a prompt on screen.
    pub ask_deadline: Option<std::time::Instant>,
}

/// Starts one turn on a worker thread and hands back its join handle; the
/// binary supplies this so the crate stays free of provider wiring. The
/// runner is callable once per submission.
pub type TurnRunner = Box<
    dyn Fn(String, TurnChannels, lca_tools::CancelFlag) -> std::thread::JoinHandle<TurnOutcome>
        + Send
        + Sync,
>;
