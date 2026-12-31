//! Shared data types for LCA: messages, tool calls, tool results, stream
//! events, and session-log records.
//!
//! Every other workspace crate speaks these types. This crate performs no
//! input or output (ADR-0002).

#![forbid(unsafe_code)]

pub mod autocomplete;
pub mod capability;
pub mod dispatch;
/// The `--mode json` event envelope shared by `--mode json`, RPC and web (gh #689).
pub mod envelope;
pub mod fleet;
pub mod format;
/// The inbound HTTP capability's contract (gh #363, ADR-0049).
pub mod http;
/// Per-instance numbers and scratch roots that do not trap on wasm (gh #685).
pub mod instance;
pub mod login;
/// The MCP wire kit (gh #645 phase 2): envelope, selector, framing.
pub mod mcp;
pub mod message;
/// Context-overflow error recognition shared by compaction and notification
/// remediation (gh #36, gh #369).
pub mod oauth;
pub mod overflow;
pub mod plan;
pub mod provider;
pub mod record;
/// The one owner of a host response handle (gh #577).
pub mod response_guard;
/// The delay a throttled provider asks for, inside its failure message (gh #750).
pub mod retry_after;
pub mod skills;
/// One SSE frame parser, shared by every wire consumer (gh #624 §2).
pub mod sse;
pub mod stream;
pub mod stream_failure;
/// The one poison-tolerant lock helper (gh #755).
pub mod sync;
pub mod tool;
pub mod turn;
pub mod ui;
pub mod ui_state;
pub mod usage;
/// Streaming UTF-8 decoding (gh #405 gap 4): hold a split codepoint, keep text valid.
pub mod utf8;

pub use autocomplete::{MAX_TRIGGER_ROWS, TriggerRefusal, validate_trigger};
pub use capability::CapabilityError;
pub use dispatch::{
    AutocompleteRow, CliSpec, CommandEffect, CommandSpec, CompactVerdict, Completion,
    DispatchError, HookAction, PostToolObservation, SettleDecision, StreamGuardTrip,
    StreamGuardVerdict, ToolCallPatch, ToolReplacement, ToolResultPatch, TrustVote,
};
pub use fleet::{Fleet, FleetStatus, FleetToolCall, FleetTotals, FleetWorker, SharedFleet};
pub use format::format_cost;
pub use instance::{instance_id, temp_root};
pub use login::{
    CREDENTIAL_CONFIGURED, CREDENTIAL_ENV, CREDENTIAL_NOT_CONFIGURED, CREDENTIAL_NOT_REQUIRED,
    CREDENTIAL_UNRESOLVED, EXTRA_CREDENTIAL_ENV, EXTRA_CREDENTIAL_STATE, LoginAnswer, LoginOption,
};
pub use message::{ChatMessage, ContentBlock, MessageRole, base64_encode, sniff_image_media_type};
pub use oauth::{TokenFailure, refresh_grant_is_dead, refresh_rejection_ends_the_login};
pub use overflow::is_overflow_error;
pub use provider::{
    CompletionRequest, EventSink, GENERATION_US_EXTRA, IMAGE_RESIZE_EXTRA, IMAGE_VISION_EXTRA,
    IdentityOutcome, ImageResize, ModelInfo, OauthCap, PROMPT_CACHE_EXTRA, ProviderCap,
    QUOTA_ERROR_EXTRA, QUOTA_GROUPS_EXTRA, QUOTA_PLAN_EXTRA, THINKING_LEVELS_EXTRA,
    THINKING_SIGNATURE_EXTRA, is_capacity_error,
};
pub use record::{
    COMPACT_INSTRUCTIONS_TYPE, FORMAT_VERSION, NestedCallRecord, PREVIOUS_SUMMARY_TYPE,
    PermissionDecision, Record, RecordKind, ToolSource, branch_point_record, branch_summary_record,
    branch_summary_record_with_usage, is_compact_instructions, is_previous_summary,
    session_info_record,
};
pub use response_guard::ResponseGuard;
pub use retry_after::{append_retry_after, requested_delay};
pub use stream::{
    REASONING_DROPPED_KIND, StreamEvent, THINKING_SIGNATURE_KIND, THINKING_START_KIND,
    TOOL_CALL_ARGS_REPLACE_KIND, TRUNCATED_KIND,
};
pub use stream_failure::{AttemptFailure, StreamFailure};
pub use tool::{
    ImageContent, ParseToolExposureError, ToolAnnotations, ToolCall, ToolExposure, ToolNamespace,
    ToolResult, ToolResultStatus, ToolSpec,
};
pub use turn::{
    QueueMode, QueuedMessage, SteerQueue, StopReason, SubmitMode, TurnEvent, TurnOutcome,
    TurnStatus, steer_queue,
};
pub use ui::{
    Composer, DialogAnswer, TextStyle, ToolCard, ToolCardViews, UiAnswer, UiDialog, UiEffect,
    UiInput, UiPick, UiQuestion, UiRegion, Widget, WidgetTree,
};
pub use usage::Usage;
pub use utf8::{REPLACEMENT, Utf8Stream};
