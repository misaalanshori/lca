//! The one Chat-Completions stream driver (gh #633 slice 3): open a request over
//! `ProviderCap`, read the body, and hand back typed events.
//!
//! **Why it is here.** Five providers (`openrouter`, `meta`, `github-copilot`,
//! `kimi-coding`, `llama`) each carried a byte-identical `ChatDriver` in their own
//! `lib.rs`, and one of them had already drifted: `meta`'s copy dropped the
//! `retry-after` the kit attaches to a throttled failure, because the fix landed in
//! the copy that had a row and not in the four that did not. One driver, one
//! `retry-after`, one `ResponseGuard` discipline.
//!
//! It is a *transport* driver: the wire decoding is
//! [`lca_wire_openai::SseDecoder`] and the framing is [`lca_protocol::sse`], so this
//! type only does what the wire kit deliberately cannot — talk to a host handle.
//! Both delivery modes use it: the native path through
//! `ExtensionDispatch::stream_completion`, the WASM guest through
//! [`crate::wasm_provider_guest`], which stores this same concrete type in its
//! `completion-stream` resource.

use lca_protocol::{ProviderCap, ResponseGuard, StreamEvent, StreamFailure};
use lca_wire_openai::SseDecoder;

/// One in-flight Chat-Completions response.
pub struct ChatDriver<'a> {
    /// The capability the handle belongs to (its `net_*` calls are the socket).
    cap: &'a dyn ProviderCap,
    /// Owns the host handle from the line after `net_request`: closed in `Drop`,
    /// or early by `close()` on the non-2xx path (gh #577).
    guard: ResponseGuard<'a>,
    /// The shared framing + decoding loop's state.
    decoder: SseDecoder,
    /// Events decoded but not yet returned.
    pending: std::collections::VecDeque<StreamEvent>,
    /// Set once the body ended (or failed): the decoder gets its final chance and
    /// then the stream is over.
    finished: bool,
}

impl<'a> ChatDriver<'a> {
    /// Send the request and check the status. A non-2xx response is read
    /// (bounded) and classified by the wire kit.
    pub fn open(
        cap: &'a dyn ProviderCap,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<ChatDriver<'a>, StreamFailure> {
        // Gh #577: **the guard goes on the line after the fallible call that
        // produced the handle.** The status read and the error-body read below can
        // both return early, and a handle outliving a failed request is a leak.
        let handle = cap.net_request("POST", url, headers, Some(body))?;
        let guard = ResponseGuard::new(cap, handle);
        let handle = guard.handle();
        let status = cap.net_response_status(handle)?;
        if !(200..300).contains(&status) {
            let mut detail = Vec::new();
            while let Some(chunk) = cap.net_read_body(handle, 64 * 1024)? {
                detail.extend_from_slice(&chunk);
                if detail.len() > 1024 * 1024 {
                    break;
                }
            }
            // Gh #278: headers before close — the host drops a response from its
            // handle table on close, so a later read is `NotFound` and the server's
            // `retry-after` is lost (this is the line `meta`'s copy was missing).
            let retry_after = retry_after_of(cap, handle);
            // The guard closes it here, before the failure is built; `close`
            // consumes the guard, so `Drop` cannot close it a second time.
            guard.close();
            let text = String::from_utf8_lossy(&detail);
            let message = format!(
                "provider returned HTTP {status}: {}",
                lca_wire_openai::json_error_message(&text)
            );
            let classified = lca_wire_openai::failure_for_status(status, &message);
            return Err(StreamFailure {
                // Only a throttle carries the token: a 401's answer is to
                // re-authenticate, not to wait (one status set for the
                // OpenAI-shaped family).
                message: if matches!(status, 429 | 500 | 502 | 503 | 529) {
                    with_retry_after(message, retry_after.as_deref())
                } else {
                    message
                },
                class: classified.class,
                retryable: classified.retryable,
            });
        }
        Ok(ChatDriver {
            cap,
            guard,
            decoder: SseDecoder::default(),
            pending: std::collections::VecDeque::new(),
            finished: false,
        })
    }

    /// The next typed event, reading more of the body when the buffer is empty;
    /// `None` at end of stream.
    pub fn next_event(&mut self) -> Option<Result<StreamEvent, StreamFailure>> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Some(Ok(event));
            }
            if self.finished {
                return None;
            }
            match self.cap.net_read_body(self.guard.handle(), 64 * 1024) {
                Ok(Some(chunk)) => {
                    let mut events = Vec::new();
                    self.decoder.feed(&chunk, &mut |event| events.push(event));
                    self.pending.extend(events);
                }
                Ok(None) => {
                    self.finished = true;
                    let mut events = Vec::new();
                    self.decoder.finish(&mut |event| events.push(event));
                    self.pending.extend(events);
                }
                Err(err) => {
                    self.finished = true;
                    return Some(Err(StreamFailure::from(err)));
                }
            }
        }
    }
}

// Gh #577: no `Drop` of its own — the guard's `Drop` closes the handle, and one
// owner is the point (a second close would be a counted double close rather than
// "closed exactly once").

/// The server's `retry-after` for the response on `handle`, verbatim.
///
/// Read **before** the close changes the handle table (gh #278), so a block that
/// reads it after closing gets `NotFound` and the server's backoff intent is lost.
/// The value is forwarded rather than reinterpreted: the host's retry parser
/// accepts seconds and an IMF-fixdate (`crates/lca-core/src/turn/stream.rs`).
#[must_use]
pub fn retry_after_of(cap: &dyn ProviderCap, handle: u32) -> Option<String> {
    cap.net_response_headers(handle)
        .ok()?
        .iter()
        .find_map(|(key, value)| {
            key.eq_ignore_ascii_case("retry-after")
                .then(|| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
}

/// Append the gh #52 token the host's retry engine reads.
///
/// Absent or empty is silence, never a zero delay: an unparseable header must fall
/// back to the exponential schedule, not to "retry immediately".
#[must_use]
pub fn with_retry_after(message: String, retry_after: Option<&str>) -> String {
    match retry_after.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => format!("{message} retry-after: {value}"),
        None => message,
    }
}
