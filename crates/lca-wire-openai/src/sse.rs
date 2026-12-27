//! The OpenAI kit's SSE surface: the one shared parser (gh #624 §2), plus the
//! two `StreamEvent`s this kit builds from a bad body.
//!
//! The parser itself lives in `lca_protocol::sse` because three kits used to
//! carry their own copy - and each was right about a different thing: one split
//! on `b"\n\n"` only (a CRLF stream buffered to EOF), one parsed a `data:` line
//! at a time (a multi-line payload failed its JSON parse and vanished), one
//! worked only on complete bodies. One parser, re-exported below, is what keeps
//! that from happening again (#633 lists the same class).

use lca_protocol::StreamEvent;

pub use lca_protocol::sse::{Frame, SseParser, Tail};

/// The transport failure for a body that carried no SSE frame at all.
///
/// A 200 with a body that never spoke SSE is not "the model said nothing" -
/// it is a body that was not a stream (an HTML error page behind a 200, a
/// proxy page, an empty body). Reporting it as an empty answer is
/// indistinguishable from a silent model, so it is reported as what it is.
pub fn no_frames_failure(detail: &str) -> crate::error::StreamFailure {
    crate::error::StreamFailure {
        message: format!("the provider's response carried no server-sent event frames{detail}"),
        class: "transport",
        retryable: false,
    }
}

/// The transport event for a trailing buffer that could not be parsed at
/// end of stream (gh #359): received bytes are never silently discarded.
pub fn truncated_tail_event(tail: &str) -> StreamEvent {
    let preview: String = tail.chars().take(120).collect();
    StreamEvent::Error {
        message: format!(
            "the provider's stream ended mid-frame; the trailing {len} bytes are incomplete \
             and were not parsed: {preview:?}",
            len = tail.len()
        ),
        retryable: false,
    }
}

/// The event for a `data:` payload that is not JSON: received bytes are never dropped silently.
pub fn unreadable_frame_event(payload: &str, err: &serde_json::Error) -> StreamEvent {
    let preview: String = payload.chars().take(120).collect();
    StreamEvent::Error {
        message: format!(
            "the provider's stream carried a frame that is not JSON ({err}); \
             it was not parsed: {preview:?}"
        ),
        retryable: false,
    }
}
