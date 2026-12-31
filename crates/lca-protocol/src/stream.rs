//! Typed provider stream events.
//!
//! One case per WIT variant case of the `provider` world's stream
//! (ADR-0004, `wit/world-provider.wit` is normative for the wire shape).
//! `VendorEvent` is the reserved case that keeps new vendor concepts from
//! forcing an ABI break.
//!
//! Two cases are **native-only**, reachable from a guest through that reserved
//! hatch rather than as `stream-event` cases: a rewritten tool-call payload (gh
//! #624, [`TOOL_CALL_ARGS_REPLACE_KIND`]) and - for one minor line after the
//! typed case landed - the truncation fact ([`TRUNCATED_KIND`]). Both are produced
//! by native kits today; a guest that needs one sends the kind.

use serde::{Deserialize, Serialize};

use crate::usage::Usage;

/// A thinking signature preserved for multi-turn continuity (gh #41):
/// the Anthropic kit emits it as a [`StreamEvent::VendorEvent`] when a
/// thinking block closes, and the host resends it on replay — vendors
/// that require signatures reject transcripts that drop them. The kind
/// lives here (not in the kit) so the host matches it without
/// depending on any wire crate.
///
/// Gh #641: the payload carries the vendor's block `index` beside the
/// `signature`, and it is always emitted at a block's close, so a response with
/// several thinking blocks pairs each signature with its own text.
pub const THINKING_SIGNATURE_KIND: &str = "thinking-signature";

/// A thinking block's **start** (gh #641): payload `{"index": n}`, emitted by a
/// kit that tracks vendor block indices before that block's reasoning deltas.
///
/// The signature event alone was enough for one block and silently mis-paired a
/// second: reasoning deltas arrive as one run of text, so without a boundary the
/// first signature could only be attached to whatever text had arrived so far.
/// The index identifies the block (order alone cannot, because a block may carry
/// no signature at all); the host opens a run here and closes it by index.
/// A provider that never sends the kind keeps the old single-run behavior.
pub const THINKING_START_KIND: &str = "thinking-start";

/// The vendor-event kind a provider kit uses when the vendor reported that
/// earlier thinking blocks were withheld from the request (gh #402): payload
/// `{"count": n}`. The host paints one line and suppresses repeats until the
/// count grows.
pub const REASONING_DROPPED_KIND: &str = "reasoning-dropped";

/// The vendor-event kind a guest uses to replace a tool call's arguments (gh
/// #624) with `{"call_id": ..., "arguments": ...}`.
///
/// A **reserved hatch**, not a `stream-event` case: adding a case to that variant
/// changes the component's type, so every committed guest built against the old
/// variant stops loading (measured on this change: 21 of 23 host rows failed).
/// The hatch is what the enum documents it is for. The host reads the kind into
/// [`StreamEvent::ToolCallArgsReplace`], the same way it reads
/// [`TRUNCATED_KIND`] into [`StreamEvent::Truncated`].
pub const TOOL_CALL_ARGS_REPLACE_KIND: &str = "tool-call-args-replace";

/// The vendor-event kind that carried an output-token truncation across the WASM
/// boundary before 0.7 gave it a typed case (gh #390 gap 1, retired by gh #581).
///
/// No in-tree guest emits it any more: [`StreamEvent::Truncated`] is a case on
/// `stream-event` in the 0.7 line, so a guest forwards it directly. The constant and
/// the host's read of it stay **for one minor version**, because a guest built against
/// `@0.7.0` before the case landed - or a third-party one copying the old shape - still
/// sends this. Dropping the read would turn that guest's truncated answer back into a
/// complete one, silently. The typed case wins when both arrive (they are the same
/// fact, and the turn's flag cannot double the banner).
pub const TRUNCATED_KIND: &str = "truncated";

/// One event from a streaming completion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum StreamEvent {
    /// A chunk of response text.
    TextDelta {
        /// The chunk.
        delta: String,
    },
    /// A chunk of reasoning text.
    ReasoningDelta {
        /// The chunk.
        delta: String,
    },
    /// Opens a tool call. Must precede every argument delta for that id
    /// (FR-PROV-7).
    ToolCallStart {
        /// Provider-side call identifier.
        call_id: String,
        /// Tool name.
        name: String,
    },
    /// A fragment of the call's argument string.
    ToolCallArgDelta {
        /// Call this fragment belongs to.
        call_id: String,
        /// The fragment.
        delta: String,
    },
    /// Replaces a call's arguments with the provider's terminal payload (gh
    /// #624).
    ///
    /// Some wires send argument fragments and then a *whole* argument object in
    /// the terminal event (`response.function_call_arguments.done`). When the
    /// two disagree, the terminal event is the provider's last word: the host
    /// replaces rather than appends, so the call that runs carries what the
    /// provider says it produced instead of a stale fragment prefix.
    ToolCallArgsReplace {
        /// Call this replaces arguments for.
        call_id: String,
        /// The complete argument string.
        arguments: String,
    },
    /// Closes a call; the accumulated argument string is complete.
    ToolCallEnd {
        /// The call identifier.
        call_id: String,
    },
    /// Token usage and cost for the call.
    Usage {
        /// The usage record.
        usage: Usage,
    },
    /// Ends the stream with an error.
    Error {
        /// Human-readable message.
        message: String,
        /// Whether the host should retry (FR-CORE-6).
        retryable: bool,
    },
    /// The provider stopped because the response hit its output-token limit
    /// (gh #390 gap 1): the wire's `finish_reason: "length"` /
    /// `stop_reason: "max_tokens"`.
    ///
    /// Deliberately **not** an `Error`: a truncation is not a failure, so a
    /// retry would produce the same cut and an error envelope would make a
    /// script treat a usable partial answer as a crashed turn. It is a fact
    /// about *why* the stream ended, and the turn reports it as
    /// `StopReason::Length`.
    ///
    /// This is why the signal needed a variant at all: before it, a `length`
    /// finish left no trace the host could see for an ordinary chat turn, so a
    /// response cut mid-tool-call looked like a normal end and the half-streamed
    /// call was re-attempted in a loop.
    Truncated,
    /// Reserved vendor-specific event: kind string plus JSON payload.
    VendorEvent {
        /// Vendor-defined kind.
        kind: String,
        /// Vendor-defined JSON payload.
        payload: serde_json::Value,
    },
}

impl StreamEvent {
    /// The **family** tag for this event: one word per kind of content, not the
    /// per-variant serde tag.
    ///
    /// Gh #339 finding 4: `ReasoningDelta` used to answer `"text"`, the same as
    /// `TextDelta`. That conflation is the one an LLM-stream consumer cannot
    /// tolerate - answer text and reasoning text are exactly what
    /// `docs/headless.md` keeps in separate envelopes (`text-delta` versus
    /// `thinking-delta`), because a reader that adds thinking to the answer shows a
    /// conversation the model never had. Reasoning now answers `"reasoning"`, which is
    /// the variant's own name and a prefix of its wire tag `reasoning-delta`.
    ///
    /// The three tool-call variants really are one family (`"tool-call"`), which is why
    /// this is a family tag and not a rename of the serde tags: `type_tag`-style
    /// one-to-one is what `Record::type_tag` does, and this is deliberately coarser.
    ///
    /// Measured before changing it (the brief asked for the caller survey, not a
    /// guess): **zero** call sites in the workspace, and the headless envelopes are
    /// not produced here at all - `lca-cli`'s `HeadlessSink` emits them from
    /// `TurnEvent` (`docs/headless.md`'s `text-delta` / `thinking-delta` /
    /// `tool-call`). So the old mapping broke no caller, and the row
    /// `stream_event_family_tags_keep_reasoning_apart` keeps a future one from
    /// inheriting it.
    pub fn event_type(&self) -> &'static str {
        match self {
            StreamEvent::TextDelta { .. } => "text",
            StreamEvent::ReasoningDelta { .. } => "reasoning",
            StreamEvent::ToolCallStart { .. }
            | StreamEvent::ToolCallArgDelta { .. }
            | StreamEvent::ToolCallArgsReplace { .. } => "tool-call",
            StreamEvent::ToolCallEnd { .. } => "tool-call",
            StreamEvent::Usage { .. } => "usage",
            StreamEvent::Error { .. } => "error",
            // The headless envelope's own kind (gh #390 gap 1). A script that
            // only knows the pre-existing kinds can ignore it; one that wants to
            // detect a cut answer now can.
            StreamEvent::Truncated => "truncated",
            StreamEvent::VendorEvent { .. } => "vendor-event",
        }
    }

    /// Vendor events with an unrecognized kind are recorded and ignored
    /// (`docs/flows.md`, streaming pipeline).
    pub fn is_vendor(&self) -> bool {
        matches!(self, StreamEvent::VendorEvent { .. })
    }
}
