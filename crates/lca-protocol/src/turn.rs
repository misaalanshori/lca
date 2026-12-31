//! Turn-scoped types: what a turn produced, why it stopped, and the
//! events it emits. They live at the bottom layer because both the
//! interface (`lca-tui`) and the embedding SDK render them without
//! depending on the agent loop itself (SRDD crate decomposition).

use crate::{ToolCall, ToolResult, Usage};

/// Whether a turn ended cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStatus {
    /// The turn completed.
    Ok,
    /// The turn ended with an error.
    Error,
}

impl TurnStatus {
    /// The wire spelling (`ok` / `error`), which is the headless turn-end
    /// vocabulary and the ABI's `turn-status` case names (gh #149).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
        }
    }
}

/// Why a turn stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The model stopped without requesting a tool.
    Stop,
    /// The tool-call iteration limit was hit (FR-CORE-9).
    IterationLimit,
    /// The user cancelled (FR-CORE-5).
    Cancelled,
    /// A provider error after the retry limit (FR-CORE-7) or a rejection.
    Error,
    /// The model was cut off at its output-token limit (gh #390 gap 1): pi's
    /// `length`, the wire crates' `finish_reason: "length"` /
    /// `stop_reason: "max_tokens"`.
    ///
    /// A truncation is **a fact about the turn, not about what it produced**, so
    /// it is reported whatever else happened. That is the point of giving it its
    /// own case: the earlier shape folded it into "the turn ended normally",
    /// which is indistinguishable from a complete answer - and when the cut fell
    /// mid-tool-call the half-streamed call was then re-attempted in a loop,
    /// because nothing downstream could see that the response had been cut.
    Length,
}

/// What one turn produced.
#[derive(Debug, Clone)]
pub struct TurnOutcome {
    /// Clean or error.
    pub status: TurnStatus,
    /// Why it stopped.
    pub stop_reason: StopReason,
    /// The turn's usage, summed across provider calls (FR-CORE-8).
    pub usage: Usage,
    /// The surfaced error, when the turn ended in one.
    pub error: Option<String>,
    /// The error's class, when the turn ended in one (gh #626).
    ///
    /// This lives on the turn's own outcome, not on a sink: a class describes
    /// **this** turn's failure, so a later turn can never inherit it. Headless
    /// exit-code mapping and a scripting client read it from here. `None` on a
    /// clean turn, and on an error whose producer named no class (which the
    /// exit map reads as internal).
    pub error_class: Option<String>,
}

/// How a message submitted while a turn runs behaves (ADR-0038).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitMode {
    /// Joins the turn's input at the next model-call boundary.
    Steer,
    /// Runs when the turn ends.
    FollowUp,
}

impl SubmitMode {
    /// The marker string carried on the session record and in the
    /// `message.extras` map extensions see (ADR-0038).
    pub fn marker(self) -> &'static str {
        match self {
            SubmitMode::Steer => "steer",
            SubmitMode::FollowUp => "follow-up",
        }
    }
}

/// A message queued while a turn runs (ADR-0038).
#[derive(Debug, Clone)]
pub struct QueuedMessage {
    /// The message text.
    pub text: String,
    /// How it behaves at the boundary.
    pub mode: SubmitMode,
}

/// How queued messages flush (gh #76, pi's `steeringMode` /
/// `followUpMode` vocabulary): everything waiting goes at once, or
/// one per boundary/turn, in order either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueueMode {
    /// Flush everything waiting (LCA's historical behavior for
    /// steering; pi defaults the other way).
    #[default]
    All,
    /// One per boundary (steering) or turn end (follow-ups).
    OneAtATime,
}

impl QueueMode {
    /// Parse a config value; pi's hyphenated names only.
    pub fn parse(text: &str) -> Option<QueueMode> {
        match text {
            "all" => Some(QueueMode::All),
            "one-at-a-time" => Some(QueueMode::OneAtATime),
            _ => None,
        }
    }

    /// The config-file spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            QueueMode::All => "all",
            QueueMode::OneAtATime => "one-at-a-time",
        }
    }
}

/// The shared queue the interface fills and the turn loop drains at each
/// model-call boundary (ADR-0038). `FollowUp` entries stay in the
/// interface's own list; only `Steer` entries are pushed here.
///
/// It lives in `lca-protocol`, not `lca-core`, because it is the interface
/// *between* the two: `lca-ui` may not depend on `lca-core` (ADR-0036's
/// boundary rule), and `lca-core` may not depend on `lca-ui`. The vocabulary
/// crate is the one place both can name, so the queue's type is vocabulary,
/// like `TurnEvent` and `SubmitMode` beside it.
pub type SteerQueue = std::sync::Arc<std::sync::Mutex<Vec<QueuedMessage>>>;

/// A new, empty steer queue.
pub fn steer_queue() -> SteerQueue {
    std::sync::Arc::new(std::sync::Mutex::new(Vec::new()))
}

/// Events the interface and headless mode render. Owned copies, so sinks
/// store them freely.
#[derive(Debug, Clone)]
pub enum TurnEvent {
    /// One turn started (headless `turn-start` envelope, pi parity).
    TurnStarted,
    /// A message started streaming or landed whole (headless
    /// `message-start` envelope: `role` is `user` or `assistant`).
    MessageStarted {
        /// Which side speaks.
        role: &'static str,
    },
    /// A message completed (headless `message-end` envelope).
    MessageEnded {
        /// Which side spoke.
        role: &'static str,
    },
    /// A chunk of response text (FR-CORE-4).
    TextDelta(String),
    /// A chunk of reasoning text.
    ReasoningDelta(String),
    /// A completed response's text (headless `text` envelope).
    AssistantText(String),
    /// A response's usage (headless `usage` envelope, FR-CORE-8).
    Usage(Usage),
    /// A tool call is about to run (after permission).
    ToolStarted(ToolCall),
    /// A tool call finished (headless `tool-result` envelope).
    ToolFinished(ToolResult),
    /// A chunk of live shell output while a command runs (FR-TOOL-4).
    /// Credentials are masked (gh #715).
    ToolOutputChunk {
        /// The running call.
        call_id: String,
        /// The chunk as text.
        chunk: String,
    },
    /// A pre-execution change preview for an `edit` or `write` call (gh #392):
    /// the diff the call would make, or why it cannot be made. Emitted before
    /// permission is asked so the card and the question can show it.
    ToolPreview {
        /// The call this preview belongs to.
        call_id: String,
        /// The change without writing, when the arguments complete and readable.
        diff: Option<String>,
        /// The matching or read failure that stops the call before permission.
        error: Option<String>,
    },
    /// A streamed argument fragment for a tool call (gh #392): the UI uses it
    /// to paint a running `write` card's content preview. Headless and ACP
    /// deliberately ignore this event.
    ToolArgsDelta {
        /// The call this fragment belongs to.
        call_id: String,
        /// The tool being called.
        name: String,
        /// A fragment of the call's argument JSON.
        delta: String,
    },
    /// A retry was scheduled (FR-CORE-6).
    RetryScheduled {
        ///1-based attempt number about to run.
        attempt: u32,
        /// The configured limit.
        max: u32,
        /// Delay before it runs.
        delay_ms: u64,
        /// The error that caused the retry.
        error: String,
    },
    /// A scheduled retry finished (headless `retry-end` envelope):
    /// success says whether the follow-up attempt worked.
    RetryFinished {
        /// Whether the retry recovered.
        success: bool,
    },
    /// Compaction started (headless `compaction-start` envelope):
    /// `reason` is `threshold` or `manual`.
    CompactionStarted {
        /// Why compaction began.
        reason: String,
    },
    /// Compaction ended (headless `compaction-end` envelope).
    CompactionEnded {
        /// Why it began.
        reason: String,
        /// Whether a summary record was written.
        success: bool,
        /// The summarization call's own usage, when a call was made (gh #402).
        usage: Option<Usage>,
    },
    /// An error surfaced to the interface (headless `error` envelope).
    Error {
        /// What went wrong.
        message: String,
        /// Class from `lca_provider::ProviderError` or `internal`.
        class: String,
        /// Whether a retry could have helped.
        retryable: bool,
    },
    /// An extension lifecycle event: load, disable, trap, capability
    /// denial, or cache divergence (the headless `extension-event`
    /// envelope, `docs/headless.md`).
    ExtensionEvent {
        /// The extension's identity.
        extension: String,
        /// The event kind: `disabled`, `error`, `collision`, ...
        event: String,
        /// Detail text.
        detail: String,
    },
    /// The turn ended.
    TurnEnded {
        /// Clean or error.
        status: TurnStatus,
        /// Why.
        stop_reason: StopReason,
    },
    /// A queued message was injected into the turn at a model-call
    /// boundary (ADR-0038). The interface moves it from its pending band
    /// into the transcript.
    UserInjected {
        /// The injected message text.
        text: String,
        /// The submit-mode marker (`steer` / `follow-up`).
        mode: String,
    },
}
