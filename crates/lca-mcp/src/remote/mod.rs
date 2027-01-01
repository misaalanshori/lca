//! Remote servers: the streamable-HTTP transport over `net` plus
//! the OAuth loop (dynamic registration, token store, step-up
//! scopes).
//!
//! This is the **bridge's** client, for a server the user configures in
//! `mcp.json`. The extension-host guest has its own transport
//! (`extensions/mcp-server/src/http.rs`, gh #645 phase 2) for a server an
//! extension ships; the two share the wire kit (`lca_protocol::mcp`) and the
//! session rules but not the OAuth flow, which stays here (ADR-0058's addendum
//! says why). The 2026-07-28 era (gh #767) is the bridge's only: the guest
//! keeps the `initialize` handshake.
//!
//! Every function takes the engine behind `Arc`: exchanges run on
//! timeout threads, which need `'static`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crate::era::{self, Era, MODERN_VERSION, ParamHeader};
use crate::{
    HttpServerConfig, StoredToken, is_transient_status, merge_scopes, outcome_from_result,
    parse_www_authenticate, tools_from_list,
};

mod http_session;

/// The needs-sign-in marker: every sign-in report contains it, and
/// the managed connect matches on it to sort a 401 into state
/// instead of failure (one builder, one matcher, one test pinning
/// the words).
pub(crate) const NEEDS_AUTH_MARKER: &str = "requires sign-in";

/// One PKCE pair (RFC 7636): a random verifier and its S256
/// challenge. Local (not the subscription kit's): the bridge must
/// not drag the provider-login kit into the binary for two pure
/// functions (NFR-1's budget).
pub fn pkce_pair() -> Result<(String, String), String> {
    let mut verifier_bytes = [0u8; 32];
    getrandom::fill(&mut verifier_bytes)
        .map_err(|err| format!("the platform CSPRNG failed: {err}"))?;
    let verifier = base64url(&verifier_bytes);
    let challenge = {
        use sha2::Digest as _;
        base64url(&sha2::Sha256::digest(verifier.as_bytes()))
    };
    Ok((verifier, challenge))
}

/// Independent random state for an OAuth flow (gh #761): 32 bytes from the
/// platform CSPRNG, unpadded base64url.
pub(crate) fn random_state() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| format!("the platform CSPRNG failed: {err}"))?;
    Ok(base64url(&bytes))
}

/// Unpadded base64url.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(n & 63) as usize] as char);
        }
    }
    out
}

/// Percent-encode one URL or form field (uppercase hex).
pub fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// pi's connect delays, reused between request attempts.
const RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(250), Duration::from_millis(1000)];
/// Sleep for `delay` unless the capability engine is cancelled first (gh #554).
///
/// The retry policy is unchanged - same count, same delays - what changes is
/// **when a cancel is noticed**. The precedent is `lca-tools`' OAuth wait
/// (`net.rs`), which slices its receive the same way: a host wait must observe
/// the cancellation flag within NFR-29's window, and one long sleep cannot.
/// The slice is 25 ms so the observation lands far inside the 1 s second
/// backoff and well inside NFR-29's 50 ms budget.
pub(crate) fn sleep_unless_cancelled(
    caps: &Arc<lca_tools::Capabilities>,
    cancel: Option<&lca_tools::CancelFlag>,
    delay: Duration,
) -> Result<(), String> {
    const SLICE: Duration = Duration::from_millis(25);
    let deadline = std::time::Instant::now() + delay;
    loop {
        if cancel.is_some_and(lca_tools::CancelFlag::is_cancelled) {
            return Err(crate::cancel::CANCELLED.to_string());
        }
        if caps.is_cancelled() {
            return Err(crate::cancel::CANCELLED.to_string());
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        std::thread::sleep(remaining.min(SLICE));
    }
}

/// Attempts for one idempotent read (the first try plus pi's two retries).
const READ_ATTEMPTS: usize = 3;
/// An access token this close to expiry refreshes before it is sent
/// (pi's refresh skew).
const REFRESH_SKEW_MS: u64 = 30_000;
/// Fallback lifetime when the server sends no `expires_in`.
pub(crate) const DEFAULT_TOKEN_LIFETIME_SECS: u64 = 3600;

/// Whether a bounded wait finished, or a call cancelled it (gh #730).
pub(crate) enum Waited<T> {
    /// The work answered (or failed on its own).
    Done(Result<T, String>),
    /// The per-call cancel flag fired while waiting.
    Cancelled,
}

/// Run `work` on a thread and wait at most `timeout`: the `net`
/// engine bounds body reads but not the head wait, so the bridge
/// bounds the whole exchange itself. An expiry abandons the exchange
/// (the engine owns the in-flight handle); the error names the wait.
/// With a per-call flag the wait checks it every `CANCEL_POLL` so a cancel
/// releases the session lock without waiting out the timeout (gh #730).
pub(crate) fn wait_for<T: Send + 'static>(
    timeout: Duration,
    what: &str,
    cancel: Option<&lca_tools::CancelFlag>,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Waited<T> {
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(work());
    });
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if cancel.is_some_and(lca_tools::CancelFlag::is_cancelled) {
            return Waited::Cancelled;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let slice = match cancel {
            Some(_) => remaining.min(crate::cancel::CANCEL_POLL),
            None => remaining,
        };
        match done_rx.recv_timeout(slice) {
            Ok(outcome) => return Waited::Done(outcome),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if std::time::Instant::now() >= deadline {
                    return Waited::Done(Err(format!(
                        "{what} timed out after {}s",
                        timeout.as_secs()
                    )));
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Waited::Done(Err(format!("{what} went away before answering")));
            }
        }
    }
}

/// [`wait_for`] without a cancel flag, for the OAuth and notice calls that
/// always finish on their own window.
pub(crate) fn with_timeout<T: Send + 'static>(
    timeout: Duration,
    what: &str,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    match wait_for(timeout, what, None, work) {
        Waited::Done(outcome) => outcome,
        Waited::Cancelled => Err(crate::cancel::CANCELLED.to_string()),
    }
}

/// The token store: one credentials key per server (pi's
/// `mcp-auth.json` shape, keyed by name and URL behind the host's
/// secret storage instead of a plaintext file).
#[derive(Clone)]
pub struct TokenStore {
    caps: Arc<lca_tools::Capabilities>,
    key: String,
}

impl TokenStore {
    /// Open the store for one server.
    pub fn new(caps: Arc<lca_tools::Capabilities>, server: &HttpServerConfig) -> TokenStore {
        TokenStore {
            caps,
            key: crate::token_key(&server.name, &server.url),
        }
    }

    /// Store a configured OAuth client secret apart from the config file.
    ///
    /// gh #418 Phase F: `lca mcp add --oauth-client-secret` must not leave the
    /// secret in `mcp.json` (which is world-readable by default and shared by
    /// copy-paste), so it goes to the extension's credential namespace under a
    /// key derived from the same `token_key` the tokens use. A sign-in reads it
    /// when the config carries none.
    pub fn set_client_secret(&self, secret: &str) -> Result<(), String> {
        self.caps
            .credentials_set(&self.secret_key(), secret)
            .map_err(|err| format!("cannot store the OAuth client secret: {err}"))
    }

    /// The configured client secret, when `add` stored one.
    pub fn client_secret(&self) -> Result<Option<String>, String> {
        self.caps
            .credentials_get(&self.secret_key())
            .map_err(|err| format!("cannot read the OAuth client secret: {err}"))
    }

    fn secret_key(&self) -> String {
        self.key.replacen("mcp-oauth:", "mcp-oauth-secret:", 1)
    }

    /// The stored tokens, if the server signed in before.
    pub fn load(&self) -> Result<Option<StoredToken>, String> {
        let raw = self
            .caps
            .credentials_get(&self.key)
            .map_err(|err| format!("cannot read the token store: {err}"))?;
        raw.map(|json| {
            serde_json::from_str(&json).map_err(|err| format!("the stored token is corrupt: {err}"))
        })
        .transpose()
    }

    /// Persist freshly issued tokens.
    pub fn save(&self, token: &StoredToken) -> Result<(), String> {
        let json = serde_json::to_string(token)
            .map_err(|err| format!("cannot encode the token: {err}"))?;
        self.caps
            .credentials_set(&self.key, &json)
            .map_err(|err| format!("cannot store the token: {err}"))
    }

    /// Forget the server (a rejected refresh or an explicit sign-out):
    /// the next call reports that sign-in is needed.
    pub fn clear(&self) -> Result<(), String> {
        self.caps
            .credentials_delete(&self.key)
            .map_err(|err| format!("cannot clear the token store: {err}"))?;
        // Pending scopes and the refresh claim die with the grant; a
        // best-effort delete (absence is the common case).
        let _ = self.caps.credentials_delete(&self.pending_key());
        let _ = self.caps.credentials_delete(&self.claim_key());
        Ok(())
    }

    /// Forget the remembered challenge (a best-effort delete; a finished
    /// sign-in's step-up scopes are now in the grant itself).
    pub fn clear_pending(&self) -> Result<(), String> {
        self.caps
            .credentials_delete(&self.pending_key())
            .map_err(|err| format!("cannot clear the pending challenge: {err}"))
    }

    fn pending_key(&self) -> String {
        // Rebuilt from the token key so the two can never drift apart.
        self.key.replacen("mcp-oauth:", "mcp-oauth-pending:", 1)
    }

    /// The cross-process refresh claim key for this server (gh #722).
    pub(crate) fn claim_key(&self) -> String {
        self.key.replacen("mcp-oauth:", "mcp-oauth-claim:", 1)
    }

    /// The `WWW-Authenticate` challenge a 401 advertised, waiting for the
    /// next sign-in.
    ///
    /// gh #418 Phase D: the whole challenge is kept, not just `scope`. The
    /// `resource_metadata` member is the RFC 9728 pointer to the server's
    /// protected-resource metadata - the only way to find an authorization
    /// server that lives on a different host. Discarding it made that
    /// discovery branch dead, which is half of gh #290.
    pub fn pending_challenge(&self) -> Result<Option<BTreeMap<String, String>>, String> {
        let Some(stored) = self
            .caps
            .credentials_get(&self.pending_key())
            .map_err(|err| format!("cannot read the pending challenge: {err}"))?
        else {
            return Ok(None);
        };
        // Stored as JSON; a value from an older build was a bare scope list,
        // so a parse failure is reported as its scope rather than dropped.
        match serde_json::from_str::<serde_json::Value>(&stored) {
            Ok(serde_json::Value::Object(object)) => Ok(Some(
                object
                    .into_iter()
                    .filter_map(|(key, value)| value.as_str().map(|text| (key, text.to_string())))
                    .collect(),
            )),
            _ => Ok(merge_scopes(&[Some(stored.as_str())]).map(|scope| {
                let mut challenge = BTreeMap::new();
                challenge.insert("scope".to_string(), scope);
                challenge
            })),
        }
    }

    /// Remember where the sign-in's authorization server lives, for the
    /// sign-in screen's copy (gh #418 Phase D's consent property: a
    /// discovered host is named before the credential goes there). Empty
    /// clears it.
    pub fn set_discovery_note(&self, note: &str) -> Result<(), String> {
        if note.is_empty() {
            let _ = self.caps.credentials_delete(&self.note_key());
            return Ok(());
        }
        self.caps
            .credentials_set(&self.note_key(), note)
            .map_err(|err| format!("cannot store the discovery note: {err}"))
    }

    /// The stored discovery note, when a sign-in discovered an outside host.
    pub fn discovery_note(&self) -> Result<Option<String>, String> {
        self.caps
            .credentials_get(&self.note_key())
            .map_err(|err| format!("cannot read the discovery note: {err}"))
    }

    fn note_key(&self) -> String {
        self.key.replacen("mcp-oauth:", "mcp-oauth-note:", 1)
    }

    /// Remember an advertised challenge for the next sign-in: the new values
    /// win, `scope` merges (step-up adds scopes, never drops them).
    pub fn set_pending_challenge(
        &self,
        challenge: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        let mut remembered = self.pending_challenge()?.unwrap_or_default();
        for (key, value) in challenge {
            if key == "scope" {
                if let Some(merged) = merge_scopes(&[
                    remembered.get(key).map(String::as_str),
                    Some(value.as_str()),
                ]) {
                    remembered.insert(key.clone(), merged);
                }
            } else {
                remembered.insert(key.clone(), value.clone());
            }
        }
        let encoded = serde_json::to_string(&remembered)
            .map_err(|err| format!("cannot encode the pending challenge: {err}"))?;
        self.caps
            .credentials_set(&self.pending_key(), &encoded)
            .map_err(|err| format!("cannot store the pending challenge: {err}"))
    }
}

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0)
}

/// One buffered HTTP exchange.
pub(crate) struct Attempt {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

/// What one attempt can report, split so denials never retry.
pub(crate) enum AttemptOutcome {
    Exchanged(Attempt),
    /// A transport failure worth another attempt.
    Retryable(String),
    /// A permission refusal: surface at once.
    Denied(String),
}

/// How much of an event stream is read while waiting for one answer. A server
/// that streams progress notifications forever without answering is a bug on
/// its side; the bound is generous enough for any real answer and small enough
/// that the failure is named instead of being a timeout.
const MAX_EVENT_STREAM_BYTES: usize = 4 * 1024 * 1024;

/// The response this exchange is waiting for (gh #767): its id, and whether a
/// server request arriving on the same stream may be answered (legacy only;
/// modern forbids client replies).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Expected {
    pub(crate) id: u64,
    pub(crate) answer_requests: bool,
}

/// POST one envelope and read the answer (gh #632).
///
/// `expected` is the id of the request in `body` when the caller is going to
/// select a reply from the envelope. With it, an SSE answer is decoded
/// **incrementally** and reading stops as soon as this id's frame arrives - a
/// compliant streamable-HTTP server may hold `text/event-stream` open after
/// answering, and the old read-to-EOF waited out the whole request timeout and
/// then failed a perfectly good call.
/// `flow` is the OAuth flow (or scoped operation) whose discovered hosts are
/// admitted for this request; `None` is ordinary traffic, which sees the static
/// grants alone. Before gh #632 every call went through the flow variant, so one
/// sign-in's discovered hosts were reachable from another server's ordinary
/// traffic - and one operation's cleanup cleared another's.
pub(crate) fn post_attempt(
    caps: &Arc<lca_tools::Capabilities>,
    flow: Option<lca_tools::FlowId>,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    expected: Option<Expected>,
    cancel: Option<lca_tools::CancelFlag>,
) -> AttemptOutcome {
    if cancel
        .as_ref()
        .is_some_and(lca_tools::CancelFlag::is_cancelled)
    {
        return AttemptOutcome::Retryable(crate::cancel::CANCELLED.to_string());
    }
    let refs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let attempted = match flow {
        Some(flow) => caps.oauth_flow_net_request(flow, "POST", url, &refs, Some(body)),
        None => match cancel.as_ref() {
            Some(stop) => caps.net_request_until("POST", url, &refs, Some(body), stop),
            None => caps.net_request("POST", url, &refs, Some(body)),
        },
    };
    let handle = match attempted {
        Ok(handle) => handle,
        Err(err) => {
            let detail = err.to_string();
            return match err {
                lca_protocol::CapabilityError::Permission(_)
                | lca_protocol::CapabilityError::NotGranted(_) => AttemptOutcome::Denied(detail),
                _ => AttemptOutcome::Retryable(format!("request failed: {detail}")),
            };
        }
    };
    let status = match caps.net_response_status(handle) {
        Ok(status) => status,
        Err(err) => {
            let _ = caps.net_close_response(handle);
            return AttemptOutcome::Retryable(format!("no status: {err}"));
        }
    };
    let response_headers = caps.net_response_headers(handle).unwrap_or_default();
    let streamed = response_headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("content-type") && value.contains("text/event-stream")
    });
    let mut body = Vec::new();
    // One parser across reads, so a frame split by the transport is reassembled
    // (the shared SSE kit owns the framing; this only decides when to stop).
    let mut parser = lca_protocol::sse::SseParser::new();
    let mut answered = false;
    let mut over_budget = false;
    let mut replies_sent = 0usize;
    loop {
        if cancel
            .as_ref()
            .is_some_and(lca_tools::CancelFlag::is_cancelled)
        {
            let _ = caps.net_close_response(handle);
            return AttemptOutcome::Retryable(crate::cancel::CANCELLED.to_string());
        }
        let read = match cancel.as_ref() {
            Some(stop) => caps.net_read_body_until(handle, 64 * 1024, stop),
            None => caps.net_read_body(handle, 64 * 1024),
        };
        match read {
            Ok(Some(chunk)) => {
                body.extend_from_slice(&chunk);
                if streamed {
                    let mut requests: Vec<(serde_json::Value, String)> = Vec::new();
                    parser.feed(&chunk, &mut |frame| {
                        let Ok(message) = serde_json::from_str::<serde_json::Value>(&frame.data)
                        else {
                            return;
                        };
                        match crate::wire::dispatch(&message) {
                            crate::wire::Dispatch::Request { id, method } => {
                                requests.push((id, method));
                            }
                            // Our id's reply is the only thing worth stopping for:
                            // a null-id error is a *fallback* answer, and a result
                            // in the same envelope still outranks it (gh #336).
                            crate::wire::Dispatch::Answer(got, _)
                                if expected.is_some_and(|expected| expected.id == got) =>
                            {
                                answered = true;
                            }
                            _ => {}
                        }
                    });
                    // Answer server requests off the reader: each reply is a
                    // detached fire-and-forget POST with its own 5 s limit, at
                    // most 64 per exchange (gh #734).
                    let answer_requests = expected.is_some_and(|expected| expected.answer_requests);
                    for (id, method) in requests {
                        if !answer_requests || replies_sent >= 64 {
                            break;
                        }
                        let Ok(reply_body) =
                            serde_json::to_vec(&crate::wire::server_reply(&id, &method))
                        else {
                            continue;
                        };
                        replies_sent += 1;
                        let reply_caps = Arc::clone(caps);
                        let reply_url = url.to_string();
                        let reply_headers = headers.to_vec();
                        let _ = std::thread::Builder::new()
                            .name("mcp-reply".to_string())
                            .spawn(move || {
                                let _ = with_timeout(
                                    Duration::from_secs(5),
                                    "the MCP server request reply",
                                    move || match post_attempt(
                                        &reply_caps,
                                        None,
                                        &reply_url,
                                        &reply_headers,
                                        &reply_body,
                                        None,
                                        None,
                                    ) {
                                        AttemptOutcome::Exchanged(_) => Ok(()),
                                        AttemptOutcome::Retryable(detail)
                                        | AttemptOutcome::Denied(detail) => Err(detail),
                                    },
                                );
                            });
                    }
                    if answered {
                        break;
                    }
                    if body.len() > MAX_EVENT_STREAM_BYTES {
                        over_budget = true;
                        break;
                    }
                }
            }
            Ok(None) => break,
            Err(err) => {
                let _ = caps.net_close_response(handle);
                return AttemptOutcome::Retryable(format!("body read failed: {err}"));
            }
        }
    }
    let _ = caps.net_close_response(handle);
    if over_budget {
        return AttemptOutcome::Retryable(format!(
            "MCP server streamed over {MAX_EVENT_STREAM_BYTES} bytes without answering id {}",
            expected.map(|expected| expected.id).unwrap_or_default()
        ));
    }
    AttemptOutcome::Exchanged(Attempt {
        status,
        headers: response_headers,
        body,
    })
}

/// GET one document (discovery and metadata live here).
pub(crate) fn get_document(
    caps: Arc<lca_tools::Capabilities>,
    flow: lca_tools::FlowId,
    timeout: Duration,
    url: &str,
) -> Result<serde_json::Value, String> {
    // Validated before any request: a metadata URL on a public `http://` host
    // would otherwise leak the request (and, on the token side, the grant).
    crate::oauth::checked_endpoint(url, "a metadata URL")?;
    let url = url.to_string();
    with_timeout(timeout, "the metadata fetch", move || {
        let refs: Vec<(&str, &str)> = Vec::new();
        let handle = caps
            .oauth_flow_net_request(flow, "GET", &url, &refs, None)
            .map_err(|err| format!("fetch failed: {err}"))?;
        let status = caps.net_response_status(handle).unwrap_or(0);
        let mut body = Vec::new();
        loop {
            match caps.net_read_body(handle, 64 * 1024) {
                Ok(Some(chunk)) => body.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(err) => {
                    let _ = caps.net_close_response(handle);
                    return Err(format!("fetch body failed: {err}"));
                }
            }
        }
        let _ = caps.net_close_response(handle);
        if status != 200 {
            return Err(format!("metadata fetch answered {status}"));
        }
        serde_json::from_slice(&body).map_err(|err| format!("bad metadata JSON: {err}"))
    })
}

/// Find one header regardless of case.
fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// Probe one MCP endpoint and remember the challenge a 401 carries.
///
/// The capture half of gh #418 Phase D, split out so a caller (the manager's
/// sign-in entry point, or a test) can do exactly what a failed call does:
/// one unauthenticated request, and on a 401 the `WWW-Authenticate` members
/// are stored for the next sign-in. A 200 means nothing to capture.
pub fn remember_unauthorized(
    caps: &Arc<lca_tools::Capabilities>,
    server: &HttpServerConfig,
    url: &str,
) -> Result<Option<BTreeMap<String, String>>, String> {
    let refs: Vec<(&str, &str)> = Vec::new();
    let handle = caps
        .net_request("POST", url, &refs, Some(b"{}"))
        .map_err(|err| format!("the probe request failed: {err}"))?;
    let status = caps
        .net_response_status(handle)
        .map_err(|err| format!("no status: {err}"))?;
    let headers = caps
        .net_response_headers(handle)
        .map_err(|err| format!("cannot read the response headers: {err}"))?;
    let _ = caps.net_close_response(handle);
    if status != 401 {
        return Ok(None);
    }
    let challenge = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("www-authenticate"))
        .map(|(_, value)| parse_www_authenticate(value))
        .unwrap_or_default();
    if challenge.is_empty() {
        return Ok(None);
    }
    let store = TokenStore::new(caps.clone(), server);
    store.set_pending_challenge(&challenge)?;
    Ok(Some(challenge))
}

/// One live remote server behind the bridge.
pub struct HttpSession {
    caps: Arc<lca_tools::Capabilities>,
    server: HttpServerConfig,
    session_id: Option<String>,
    /// The protocol version negotiated by `initialize` (gh #734) or named by
    /// `server/discover` (gh #767).
    protocol: Option<String>,
    /// The protocol era this connection speaks (gh #767).
    era: Era,
    /// Modern `x-mcp-header` rules per server tool name (gh #767).
    param_headers: BTreeMap<String, Vec<ParamHeader>>,
    next_id: u64,
    /// The per-call cancel flag the current exchange observes (gh #730).
    pub(crate) cancel: Option<lca_tools::CancelFlag>,
    /// The `expires_at_ms` of the token whose early renewal failed (gh #723),
    /// so one attempt per token is enough.
    renewal_failed_for: Option<u64>,
}

impl HttpSession {
    /// Wrap one configured server (no I/O yet; [`HttpSession::initialize`]
    /// handshakes).
    pub fn new(caps: Arc<lca_tools::Capabilities>, server: HttpServerConfig) -> HttpSession {
        HttpSession {
            caps,
            server,
            session_id: None,
            protocol: None,
            era: Era::Legacy,
            param_headers: BTreeMap::new(),
            next_id: 1,
            cancel: None,
            renewal_failed_for: None,
        }
    }

    /// The bearer token to send, refreshing a near-expiry grant first.
    /// `None` means anonymous (or static headers, which skip OAuth
    /// entirely, exactly like pi).
    ///
    /// A token more than the skew from expiry is sent as-is. A token without
    /// an expiry counts as valid with thirty seconds left. A token server that
    /// cannot be reached keeps the current token while it is still valid, and
    /// only one early renewal is tried per token (gh #723). A token that has
    /// expired and cannot be renewed fails with what to do.
    fn token(&mut self) -> Result<Option<String>, String> {
        if self.server.has_static_auth() {
            return Ok(None);
        }
        let store = TokenStore::new(self.caps.clone(), &self.server);
        let Some(stored) = store.load()? else {
            return Ok(None);
        };
        let now = now_ms();
        let left_ms = stored
            .expires_at_ms
            .map(|at| at.saturating_sub(now))
            .unwrap_or(REFRESH_SKEW_MS);
        if stored.expires_at_ms.is_some() && left_ms > REFRESH_SKEW_MS {
            return Ok(Some(stored.access_token));
        }
        if stored.refresh_token.is_none() {
            return Ok(Some(stored.access_token));
        }
        let expiry_key = stored.expires_at_ms.unwrap_or(0);
        if left_ms > 0 && self.renewal_failed_for == Some(expiry_key) {
            return Ok(Some(stored.access_token));
        }
        let wait = if left_ms > 0 {
            self.server
                .timeout()
                .min(Duration::from_secs(10))
                .min(Duration::from_millis(left_ms / 2))
                .max(Duration::from_secs(1))
        } else {
            self.server.timeout()
        };
        match crate::oauth::refresh_within(self.caps.clone(), &self.server, wait) {
            Ok(true) => {
                self.renewal_failed_for = None;
                Ok(store.load()?.map(|fresh| fresh.access_token))
            }
            Ok(false) => Ok(None),
            Err(_detail) if left_ms > 0 => {
                self.renewal_failed_for = Some(expiry_key);
                Ok(Some(stored.access_token))
            }
            Err(detail) => Err(format!(
                "MCP server {:?}: the sign-in has expired and could not be renewed: {detail}. Try again, or run /mcp login {}.",
                self.server.name, self.server.name
            )),
        }
    }

    /// The sign-in report: what to do (plus the missing scopes, when
    /// the server named them). A named scope is remembered in the
    /// store, so the next sign-in asks for the union (step-up). The
    /// stored access token is already gone by now (purged on the
    /// failed refresh, or never stored).
    fn remember_step_up(&self, headers: &[(String, String)]) -> String {
        // gh #418 Phase D: keep the *whole* challenge. `resource_metadata` is
        // the RFC 9728 pointer to the protected-resource metadata, and it is
        // the only way to find an authorization server on another host; the
        // old code kept `scope` alone and threw that away.
        let challenge = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("www-authenticate"))
            .map(|(_, value)| parse_www_authenticate(value))
            .unwrap_or_default();
        let scope = challenge.get("scope").cloned();
        if !challenge.is_empty() {
            let store = TokenStore::new(self.caps.clone(), &self.server);
            // A best-effort memory: the report must survive even when
            // the store write cannot.
            let _ = store.set_pending_challenge(&challenge);
        }
        match scope {
            Some(scope) => format!(
                "MCP server {:?} requires sign-in (missing scopes: {scope})",
                self.server.name
            ),
            None => format!(
                "MCP server {:?} requires sign-in; sign in and retry the call",
                self.server.name
            ),
        }
    }

    /// Tell the server one request is no longer wanted (gh #730). The notice
    /// reuses the cancelled request's headers (session id, token) and has its
    /// own 2 s window; its result is ignored, and `initialize` is never
    /// cancelled by a notice.
    fn announce_cancel(&self, method: &str, id: u64, headers: &[(String, String)]) {
        if method == "initialize" || self.era == Era::Modern {
            return;
        }
        let Ok(body) = serde_json::to_vec(&crate::cancel::cancel_notice(id)) else {
            return;
        };
        let caps = self.caps.clone();
        let url = self.server.url.clone();
        let headers = headers.to_vec();
        let _ = with_timeout(
            crate::cancel::CANCEL_NOTICE_TIMEOUT,
            "the MCP cancel notice",
            move || {
                let _ = post_attempt(&caps, None, &url, &headers, &body, None, None);
                Ok(())
            },
        );
    }

    /// POST one envelope: auth, the 401 refresh-and-retry, transient
    /// retries for idempotent reads, the per-request timeout, and the
    /// JSON-or-SSE decode.
    fn post(
        &mut self,
        method: &str,
        params: serde_json::Value,
        idempotent: bool,
    ) -> Result<serde_json::Value, String> {
        match self.post_reply(method, params, idempotent)? {
            crate::wire::Reply::Result(value) => Ok(value),
            crate::wire::Reply::Error(text) => Err(text),
        }
    }

    fn post_reply(
        &mut self,
        method: &str,
        params: serde_json::Value,
        idempotent: bool,
    ) -> Result<crate::wire::Reply, String> {
        let attempts = if idempotent { READ_ATTEMPTS } else { 1 };
        let mut refreshed = false;
        // One re-initialization per call, never a loop (MCP streamable HTTP): a
        // server that answers 404 to a request carrying a session id has
        // forgotten that session (`initialize` mints a new one), and the
        // request is replayed against it exactly once.
        let mut reinitialized = false;
        let mut attempt = 0;
        loop {
            // A call that waited behind another one and is cancelled before its
            // turn to write must not send anything (gh #730).
            if self
                .cancel
                .as_ref()
                .is_some_and(lca_tools::CancelFlag::is_cancelled)
            {
                return Err(crate::cancel::CANCELLED.to_string());
            }
            let id = self.next_id;
            self.next_id += 1;
            let body_params = match self.era {
                Era::Modern => era::with_meta(params.clone()),
                Era::Legacy => params.clone(),
            };
            let body = serde_json::to_vec(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": body_params,
            }))
            .map_err(|err| format!("cannot encode the MCP request: {err}"))?;
            // The headers read the store fresh every attempt, so a
            // refreshed grant rides the retry at once.
            let headers = self.headers(method, &params)?;
            let url = self.server.url.clone();
            let mut timeout = self.server.timeout();
            if self.era == Era::Modern && method == "server/discover" {
                timeout = timeout.min(era::DISCOVER_TIMEOUT);
            }
            let caps = self.caps.clone();
            let attempt_headers = headers.clone();
            // Each attempt owns a stop flag that closes its connection when
            // this call gives up or times out (gh #767).
            let stop = lca_tools::CancelFlag::new();
            let stop_for_attempt = stop.clone();
            let answer_requests = self.era == Era::Legacy;
            let waited = wait_for(
                timeout,
                &format!("MCP {method}"),
                self.cancel.as_ref(),
                move || {
                    Ok(post_attempt(
                        &caps,
                        None,
                        &url,
                        &attempt_headers,
                        &body,
                        Some(Expected {
                            id,
                            answer_requests,
                        }),
                        Some(stop_for_attempt),
                    ))
                },
            );
            if matches!(waited, Waited::Cancelled)
                || self
                    .cancel
                    .as_ref()
                    .is_some_and(lca_tools::CancelFlag::is_cancelled)
            {
                stop.cancel();
                self.announce_cancel(method, id, &headers);
                return Err(crate::cancel::CANCELLED.to_string());
            }
            let outcome = match waited {
                Waited::Done(Err(err)) => {
                    stop.cancel();
                    return Err(err);
                }
                Waited::Done(outcome) => outcome,
                Waited::Cancelled => {
                    stop.cancel();
                    return Err(crate::cancel::CANCELLED.to_string());
                }
            };
            match outcome {
                Ok(AttemptOutcome::Denied(detail)) => return Err(detail),
                Err(_) if idempotent && attempt + 1 < attempts => {
                    // Gh #554: the backoff is a cancellable slice, not one
                    // uninterruptible sleep. `Ctrl+C` used to wait out the whole
                    // delay before the turn could stop.
                    sleep_unless_cancelled(
                        &self.caps,
                        self.cancel.as_ref(),
                        RETRY_DELAYS[attempt],
                    )?;
                    attempt += 1;
                    continue;
                }
                Err(transport) => return Err(transport),
                Ok(AttemptOutcome::Retryable(_)) if idempotent && attempt + 1 < attempts => {
                    sleep_unless_cancelled(
                        &self.caps,
                        self.cancel.as_ref(),
                        RETRY_DELAYS[attempt],
                    )?;
                    attempt += 1;
                    continue;
                }
                Ok(AttemptOutcome::Retryable(detail)) => return Err(detail),
                Ok(AttemptOutcome::Exchanged(exchange)) => {
                    if exchange.status == 401 && !refreshed {
                        match crate::oauth::refresh(self.caps.clone(), &self.server) {
                            Ok(true) => {
                                refreshed = true;
                                continue;
                            }
                            Ok(false) => return Err(self.remember_step_up(&exchange.headers)),
                            Err(detail) => {
                                return Err(format!(
                                    "MCP server {:?} refused the token, and it could not be renewed: {detail}. Try again, or run /mcp login {}.",
                                    self.server.name, self.server.name
                                ));
                            }
                        }
                    }
                    if exchange.status == 401 {
                        return Err(self.remember_step_up(&exchange.headers));
                    }
                    if is_transient_status(exchange.status) {
                        if idempotent && attempt + 1 < attempts {
                            sleep_unless_cancelled(
                                &self.caps,
                                self.cancel.as_ref(),
                                RETRY_DELAYS[attempt],
                            )?;
                            attempt += 1;
                            continue;
                        }
                        return Err(format!(
                            "MCP server answered {}: {}",
                            exchange.status,
                            String::from_utf8_lossy(&exchange.body)
                        ));
                    }
                    if exchange.status == 202 {
                        return Err("MCP server accepted without answering".to_string());
                    }
                    if exchange.status == 404
                        && self.session_id.is_some()
                        && !reinitialized
                        && method != "initialize"
                    {
                        // The session is gone (the server forgot it, or it
                        // expired). Drop the dead id before anything else, open
                        // again, and replay this request once.
                        reinitialized = true;
                        self.session_id = None;
                        self.open()?;
                        continue;
                    }
                    if !reinitialized
                        && !matches!(method, "initialize" | "server/discover")
                        && era::era_lost(self.era, exchange.status, &exchange.body)
                    {
                        reinitialized = true;
                        let before = self.era;
                        self.open()?;
                        if self.era != before {
                            continue; // the other era refused this request, so it never ran
                        }
                    }
                    if exchange.status == 404
                        && self.era == Era::Modern
                        && serde_json::from_slice::<serde_json::Value>(&exchange.body)
                            .ok()
                            .and_then(|body| {
                                body.pointer("/error/code")
                                    .and_then(serde_json::Value::as_i64)
                            })
                            == Some(-32601)
                    {
                        return Ok(crate::wire::Reply::Error(format!(
                            "MCP server errored: {}",
                            String::from_utf8_lossy(&exchange.body).trim()
                        )));
                    }
                    if exchange.status != 200 {
                        return Err(format!(
                            "MCP server answered {}: {}",
                            exchange.status,
                            String::from_utf8_lossy(&exchange.body)
                        ));
                    }
                    if self.era == Era::Legacy
                        && let Some(session) = header(&exchange.headers, "mcp-session-id")
                    {
                        self.session_id = Some(session.to_string());
                    }
                    return self.decode_reply(&exchange, id);
                }
            }
        }
    }

    /// Decode one answered envelope by its content type.
    fn decode_reply(&self, exchange: &Attempt, id: u64) -> Result<crate::wire::Reply, String> {
        let text = std::str::from_utf8(&exchange.body)
            .map_err(|_| "MCP server answered non-UTF-8".to_string())?;
        let streamed = exchange
            .headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("content-type"))
            .any(|(_, value)| value.contains("text/event-stream"));
        if streamed {
            return crate::wire::select_reply(&crate::wire::parse_sse_messages(text), id);
        }
        let message: serde_json::Value = serde_json::from_str(text)
            .map_err(|err| format!("MCP server answered bad JSON: {err}"))?;
        crate::wire::select_reply(std::slice::from_ref(&message), id)
    }

    /// The request headers: declared headers, the bearer token when
    /// one is in play (notifications authenticate exactly like
    /// requests), and the session id once minted.
    /// POST a notification (no id): 202 is the answer.
    ///
    /// Two rules the request path already has and this path was missing
    /// (gh #632): a `401` refreshes the grant **once** and replays (the refresh
    /// keeps a login that another process renewed; #722 makes concurrent
    /// refreshes one exchange), and a `404` on a request that carried a
    /// session id means the server has forgotten the session - the id is
    /// dropped so nothing is ever stamped with it again, and the failure is
    /// named.
    fn notify(&mut self, method: &str) -> Result<(), String> {
        let body = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
        }))
        .map_err(|err| format!("cannot encode the MCP request: {err}"))?;
        let mut refreshed = false;
        loop {
            let headers = self.headers(method, &serde_json::json!({}))?;
            let url = self.server.url.clone();
            let timeout = self.server.timeout();
            let caps = self.caps.clone();
            let body = body.clone();
            let outcome = with_timeout(timeout, &format!("MCP {method}"), move || {
                Ok(
                    match post_attempt(&caps, None, &url, &headers, &body, None, None) {
                        AttemptOutcome::Exchanged(exchange) => exchange,
                        AttemptOutcome::Retryable(detail) | AttemptOutcome::Denied(detail) => {
                            return Err(detail);
                        }
                    },
                )
            });
            match outcome {
                Ok(exchange) if exchange.status == 202 || exchange.status == 200 => return Ok(()),
                Ok(exchange) if exchange.status == 401 && !refreshed => {
                    refreshed = true;
                    match crate::oauth::refresh(self.caps.clone(), &self.server) {
                        Ok(true) => continue,
                        Ok(false) => return Err(self.remember_step_up(&exchange.headers)),
                        Err(detail) => {
                            return Err(format!(
                                "MCP server {:?} refused the token, and it could not be renewed: {detail}. Try again, or run /mcp login {}.",
                                self.server.name, self.server.name
                            ));
                        }
                    }
                }
                Ok(exchange) if exchange.status == 401 => {
                    return Err(self.remember_step_up(&exchange.headers));
                }
                Ok(exchange) if exchange.status == 404 && self.session_id.is_some() => {
                    self.session_id = None;
                    return Err(
                        "MCP server no longer recognizes the session (notification not delivered)"
                            .to_string(),
                    );
                }
                Ok(exchange) => {
                    return Err(format!(
                        "MCP server answered the notification with {}",
                        exchange.status
                    ));
                }
                Err(transport) => return Err(transport),
            }
        }
    }

    /// The MCP opening handshake over POST.
    pub fn initialize(&mut self) -> Result<era::Opened, String> {
        self.protocol = None;
        let result = self.post("initialize", crate::wire::initialize_params(), true)?;
        let version = crate::wire::negotiated_version(&result)
            .ok_or_else(|| "MCP server omitted its protocol version".to_string())?;
        self.era = Era::Legacy;
        self.protocol = Some(version.clone());
        let resources = result
            .get("capabilities")
            .and_then(|capabilities| capabilities.get("resources"))
            .is_some();
        self.notify("notifications/initialized")?;
        Ok(era::Opened { version, resources })
    }

    /// List the URI templates (method-not-found reads as no
    /// templates, pi's `withoutTemplates`; anything else errors).
    pub fn resource_templates(
        &mut self,
    ) -> Result<(Vec<crate::McpResourceTemplate>, Option<String>), String> {
        let mut first = true;
        let pages = crate::wire::read_pages(self.era == Era::Legacy, |cursor| {
            let mut params = serde_json::json!({});
            if let Some(cursor) = cursor {
                params["cursor"] = cursor.into();
            }
            if first {
                first = false;
                return match self.post_reply("resources/templates/list", params, true) {
                    Ok(crate::wire::Reply::Result(result)) => Ok(result),
                    Ok(crate::wire::Reply::Error(_)) => {
                        Ok(serde_json::json!({"resourceTemplates": []}))
                    }
                    Err(err) => Err(err),
                };
            }
            self.ask("resources/templates/list", params, true)
        })?;
        let mut templates = Vec::new();
        for page in &pages.pages {
            templates.extend(crate::templates_from_list(page));
        }
        Ok((templates, pages.cut))
    }
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
