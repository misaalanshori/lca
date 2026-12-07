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

use lca_protocol::{AttemptFailure, ProviderCap, ResponseGuard, StreamEvent, StreamFailure};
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
    ///
    /// The failure is an [`AttemptFailure`], not a bare [`StreamFailure`]: it
    /// carries the status line, which is the only thing
    /// [`crate::with_401_retry`] can decide "refresh and retry" from (gh #633
    /// §2). A caller with no refreshable bearer converts with
    /// `.map_err(|attempt| attempt.failure)` - deliberately spelled out, so a
    /// provider cannot take the lossy shape and later add the rule on top of a
    /// status it threw away.
    pub fn open(
        cap: &'a dyn ProviderCap,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<ChatDriver<'a>, AttemptFailure> {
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
            return Err(AttemptFailure::answered(
                status,
                StreamFailure {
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
                },
            ));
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

/// Open one **Responses**-API stream (gh #633 slice 3): the body the older
/// `subscription_wasm_dispatcher!` macro used to carry, now one function.
///
/// It is here rather than in a provider because `codex` and `grok` were already
/// sharing that macro - so this is the same "one copy" rule, one level down: the
/// guest shell is [`crate::wasm_provider_guest`], and the wire shape they share is
/// this.
///
/// The 401 rule is applied **here** (the guest hands back a resource, so the retry
/// has to land before it is constructed), which is why the caller gets a plain
/// [`StreamFailure`]: the status this started from is spent.
/// What a Responses provider **declares**: its spec, its path, its account-error
/// copy, and the helpers its flow needs. One value rather than seven arguments, and
/// it is the same set `codex`/`grok` name in their `open_stream`.
pub struct ResponsesParams<'a> {
    /// The OAuth/credential spec (endpoint defaults, header names).
    pub spec: &'a crate::OAuthSpec,
    /// The inference path (`/responses`).
    pub responses_path: &'a str,
    /// What a missing account says (it names the provider and the fix).
    pub account_error: &'a str,
    /// Builds the request headers from `(account_id, model, token)`.
    pub headers: fn(&str, &str, &str) -> Vec<(String, String)>,
    /// The credential-namespace read.
    pub stored: fn(&dyn ProviderCap, &str) -> String,
    /// The endpoint override read.
    pub endpoint: fn(&dyn ProviderCap, &str, &str) -> String,
}

/// Open one Responses stream: the shared body, the account header, and the one 401
/// rule, for the two providers that speak it (`codex`, `grok`).
///
/// It lives here rather than in either provider because they were already sharing a
/// macro for exactly this body - the part that differed was the header builder and
/// the endpoint defaults, which is what [`ResponsesParams`] carries.
pub fn responses_open<'a>(
    cap: &'a dyn ProviderCap,
    request: &lca_protocol::CompletionRequest,
    params: &ResponsesParams<'_>,
) -> Result<lca_wire_openai::ResponseStreamDriver<'a>, StreamFailure> {
    let token = crate::access_token(cap, params.spec).map_err(StreamFailure::from)?;
    let account_id = (params.stored)(cap, "account_id");
    if account_id.is_empty() {
        return Err(StreamFailure {
            message: params.account_error.to_string(),
            class: "invalid",
            retryable: false,
        });
    }
    let system: String = request
        .messages
        .iter()
        .filter(|message| message.role == lca_protocol::MessageRole::System)
        .flat_map(|message| {
            message.content.iter().filter_map(|block| match block {
                lca_protocol::ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
        })
        .collect::<Vec<_>>()
        .join("\n");
    let effort = request.extras.get("reasoning-effort").map(String::as_str);
    let body = lca_wire_openai::build_responses_body(request, &system, &request.model, effort);
    let body_bytes = serde_json::to_vec(&body).map_err(|err| StreamFailure {
        message: format!("cannot build request: {err}"),
        class: "invalid",
        retryable: false,
    })?;
    let url = format!(
        "{}{}",
        (params.endpoint)(cap, "api_base", params.spec.api_base).trim_end_matches('/'),
        params.responses_path
    );
    // Gh #633 §2: the one 401 rule, applied at open time (the guest hands back a
    // stream resource, so the retry has to land before it is constructed).
    crate::with_401_retry(
        params.spec.name,
        Some(&token),
        |bearer| {
            let headers = (params.headers)(&account_id, &request.model, bearer.unwrap_or(&token));
            let refs: Vec<(&str, &str)> = headers
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            lca_wire_openai::ResponseStreamDriver::open(cap, &url, &refs, &body_bytes)
        },
        || crate::force_refresh(cap, params.spec),
    )
}
