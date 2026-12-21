//! Dispatch-layer types shared by both delivery modes (ADR-0019).

use std::collections::BTreeMap;

use crate::tool::{ToolCall, ToolResult};

/// A slash command an extension provides, as registered in the table the
/// input editor completes against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// The full command name: `<extension>.<command>` (ADR-0012's
    /// namespacing), or a reserved built-in slot a first-party native
    /// extension fills.
    pub name: String,
    /// Argument hint shown in the input editor.
    pub hint: String,
    /// How the editor completes this command's argument (gh #123).
    pub completion: Completion,
    /// Reserved map (ABI `extras`).
    pub extras: BTreeMap<String, String>,
}

/// The optional verb declaration a `cli` guest exports (`lca:ext/cli-spec`,
/// gh #171 slice 3): the leaf name for a `cli`-only extension, plus the hint
/// and one-line description per-verb `--help` prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliSpec {
    /// The verb leaf without `<extension>.`; the host namespaces it.
    pub name: String,
    /// Argument hint shown in usage (`lca <verb> <hint>`).
    pub hint: String,
    /// One-line description shown under the usage line, when present.
    pub description: Option<String>,
}

/// How the editor completes a command's argument (gh #123).
///
/// **A typed variant, not a string.** The string it replaced (`"none"`,
/// `"file"`, `"list"`) had two defects: a typo became silently "no completion",
/// and `list` had nowhere to keep its candidates, so they would have had to
/// ride a side channel (`extras`) - the shape this change removes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Completion {
    /// No completion.
    #[default]
    None,
    /// Complete file paths inside the workspace.
    File,
    /// Complete from these candidates, in the order given.
    List(Vec<String>),
}

/// One completion row an extension returns for an autocomplete trigger query
/// (the `autocomplete-trigger` world, gh #408).
///
/// Structured fields rather than a formatted string: the editor's popup maps
/// `value`/`label`/`description` into its own item type and supplies the origin
/// tag from the extension's identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutocompleteRow {
    /// The literal text inserted on accept.
    pub value: String,
    /// The display label.
    pub label: String,
    /// An optional one-line description.
    pub description: Option<String>,
}

/// What a command asks the input editor to do (the `command` world's
/// `effect` variant).
///
/// A command returns a **list** (gh #123): the useful ones do more than one
/// thing, and the executor runs them in order, stopping at the first that
/// cannot proceed.
#[derive(Debug, Clone, PartialEq)]
pub enum CommandEffect {
    /// Insert text into the input editor.
    InsertText(String),
    /// Submit a prompt to the agent, replacing whatever the editor holds.
    SubmitPrompt(String),
    /// Deliver a prompt without touching the editor's contents.
    ///
    /// The difference from [`CommandEffect::SubmitPrompt`] is the editor, not
    /// the delivered text: a prompt submitted this way leaves a draft the user
    /// was typing exactly where it was.
    SendMessage(String),
    /// Open another session by id, through the switch the interface already
    /// has (`SwitchSession`, the seam `/resume` and `/tabs` use).
    SwitchSession(String),
    /// Select a model by id, through the command that already does it
    /// (`/model`).
    SetModel(String),
    /// Ask the user yes/no; on yes the executor continues with the effects
    /// **after** this one, and on no it stops there.
    ///
    /// A gate in the plan rather than a nested list (gh #123): WIT has no
    /// recursive types, and the flattened form is the clearer one - the list is
    /// the plan and a declined confirm is simply the point it stopped at.
    Confirm(String),
    /// Show text in the notice area (the `show-widget` case, rendered by
    /// the host until the `ui` world lands in Phase 6).
    ShowWidget(String),
    /// Show an image in the transcript as a placeholder and set a notice
    /// (FR-UI-13). Used by `/attach` so the staged image is visible at once.
    AttachImage {
        /// The media type.
        media_type: String,
        /// The image bytes (for dimensions and size).
        bytes: Vec<u8>,
        /// The file it came from, when it came from one (gh #324 gap 5).
        ///
        /// The host knows it and the transcript does not, and the *fallback* needs it to
        /// offer a `file://` link - which is the path most terminals (tmux among them)
        /// actually get. `None` for an image with no file.
        path: Option<std::path::PathBuf>,
        /// The notice to show alongside it.
        note: String,
    },
    /// Do nothing.
    None,
}

/// The pre-tool hook's verdict (the `hooks` world's `action` variant).
#[derive(Debug, Clone, PartialEq)]
pub enum HookAction {
    /// Continue to the permission layer.
    Allow,
    /// End the call with a reason the model sees, without prompting
    /// (FR-CORE-10).
    Deny(String),
    /// Replace the call; the replacement passes through the permission
    /// layer like any other call and is not re-hooked (SRDD hooks).
    ///
    /// What may change is [`ToolReplacement`]'s two fields and nothing else:
    /// the call id is the model's and the host's (gh #622).
    Replace(ToolReplacement),
}

/// What a `pre-tool-use` hook may replace in a call (gh #622).
///
/// **No call id, and no parent, on purpose.** A call id is the *provider's* name
/// for a call it emitted: the persisted `Record::ToolCall`, the
/// `ToolStarted`/`ToolFinished` pair and every `Record::ToolResult` key on it, so
/// a replacement that could carry its own would orphan the call it replaced —
/// the next turn's read would synthesise a crash result for the old id and leave
/// a result with no matching `tool_calls` entry, which providers answer with a
/// permanent `400` (gh #622's trace).
///
/// The host stamps the original id (and its parent) onto whatever runs, and the
/// WIT record carries no id either (`wit/world-hooks.wit`), so a guest that tries
/// to rename a call does not compile rather than being refused at run time. A
/// replacement *may* name a different tool: that is host-side policy, and the
/// host gates the replacement's name through the same callability predicate the
/// model's call went through.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolReplacement {
    /// The tool that will run.
    pub name: String,
    /// Its argument string (JSON object text).
    pub arguments: String,
}

/// A hook that observes a completed tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct PostToolObservation {
    /// The call as it ran (post-replacement).
    pub call: ToolCall,
    /// Its result.
    pub result: ToolResult,
}

/// One `hooks-tool-call` handler's patch (gh #45, pi's `tool_call`):
/// `arguments` replaces the argument string (later handlers see the
/// replacement); `block` vetoes the call with the reason the model
/// sees. Both `None` is an observation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolCallPatch {
    /// Replacement argument string.
    pub arguments: Option<String>,
    /// Veto reason.
    pub block: Option<String>,
}

/// One `hooks-tool-result` handler's patch (gh #45, pi's
/// `tool_result`): omitted fields stay as they are.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolResultPatch {
    /// Replacement result text.
    pub content: Option<String>,
    /// Flipped outcome.
    pub is_error: Option<bool>,
}

/// A settle handler's answer (gh #45, pi's `turn_end` /
/// `agent_before_settle`): append entries and continue one more
/// request, or settle. Both absent settles.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SettleDecision {
    /// Text injected as a context message the next request sees.
    pub append: Option<String>,
    /// Run exactly one more provider request before settling.
    pub continue_once: bool,
}

/// One live stream guard's matched rule (`hooks-stream-guard` world, gh #194).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamGuardTrip {
    /// The rule id the notice names.
    pub rule_id: String,
    /// The corrective reminder queued for the next turn.
    pub reminder: String,
}

/// A live stream guard's verdict on the current text tail (gh #194).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamGuardVerdict {
    /// Keep the stream running.
    Continue,
    /// Stop the stream and queue the reminder.
    Trip(StreamGuardTrip),
}

/// A `session_before_compact` handler's veto (gh #45): allow compacts
/// as planned, deny cancels this compaction with the reason.
#[derive(Debug, Clone, PartialEq)]
pub enum CompactVerdict {
    /// Compact as planned.
    Allow,
    /// Cancel this compaction.
    Deny(String),
}

/// A `project_trust` handler's vote (gh #45, pi's `project_trust`):
/// the first yes/no decides, undecided falls through to the next
/// handler and finally to the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustVote {
    /// Trust the project.
    Yes,
    /// Do not trust the project.
    No,
    /// No opinion; ask the next handler or the operator.
    Undecided,
}

impl TrustVote {
    /// Parse the wire string case-insensitively; anything else reads
    /// as `undecided` (a typo must not veto a trust flow).
    pub fn parse(value: &str) -> TrustVote {
        match value.to_ascii_lowercase().as_str() {
            "yes" => TrustVote::Yes,
            "no" => TrustVote::No,
            _ => TrustVote::Undecided,
        }
    }
}

/// A dispatch-level failure: which answers the caller, which disables.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DispatchError {
    /// The extension is disabled for the session (FR-EXT-3/5).
    #[error("extension is disabled for this session")]
    Disabled,
    /// The extension does not implement the world this call needs.
    #[error("extension `{extension}` does not implement the {world} world")]
    MissingWorld {
        /// The extension's name.
        extension: String,
        /// The world asked for.
        world: &'static str,
    },
    /// The call failed; the host decides whether that disables.
    #[error("extension call failed: {0}")]
    Failed(String),
    /// A provider stream failed with the class and retryability its wire kit
    /// already determined (gh #356).
    ///
    /// Without this, a bridge could only say `Failed(String)`, and the turn
    /// loop had to re-derive `(class, retryable)` by looking for
    /// `"provider returned HTTP NNN"` in the text. A vendor error phrased any
    /// other way - an `invalid_api_key` body, an expired session, a 400 the
    /// provider worded itself - fell through to `("transport", true)` and was
    /// retried three times before failing on the wrong code.
    #[error("extension call failed: {extension}: {message}")]
    ProviderFailed {
        /// The provider extension's name.
        extension: String,
        /// The provider's own error message.
        message: String,
        /// Error class the wire kit assigned (`"auth"`, `"invalid"`,
        /// `"transport"`, or a kit-specific label).
        class: &'static str,
        /// Whether the core turn loop should retry this failure.
        retryable: bool,
    },
}

impl DispatchError {
    /// A provider stream failure which already knows its class and
    /// retryability (gh #356).
    #[must_use]
    pub fn provider_failed(
        extension: impl Into<String>,
        message: impl Into<String>,
        class: &'static str,
        retryable: bool,
    ) -> DispatchError {
        DispatchError::ProviderFailed {
            extension: extension.into(),
            message: message.into(),
            class,
            retryable,
        }
    }
}
