//! The inbound HTTP listener (gh #363, ADR-0049): the host owns the socket,
//! routes by path, checks the token, then asks one extension's handler.
//!
//! Split from `capabilities/mod.rs` for the workspace file ceiling (gate 11),
//! and because this is the one part of the capability engine that accepts
//! input from outside the process. Three properties are enforced here rather
//! than anywhere else, and each has a reason worth stating:
//!
//! - **Loopback only.** The bind address is a constant. There is no
//!   parameter, because a capability that can be told to bind a routable
//!   address is a different capability with a different consent.
//! - **The token is mandatory and checked before routing.** A request
//!   without it never reaches a namespace, so an unauthenticated caller
//!   cannot even learn which extensions are mounted on the port.
//! - **The `Host` header must be the listener's own.** This is the
//!   DNS-rebinding case: an attacker-controlled name resolving to
//!   `127.0.0.1` passes a loopback-only bind and reaches this code with a
//!   foreign `Host`. Refused, and recorded *as a rebinding attempt* rather
//!   than an ordinary denial, because it means something different.
//!
//! The token is a secret. It is generated per process with the platform's
//! CSPRNG, held in this struct, compared in constant time, and never written
//! to a log, a session record, or `ext info`. `Debug` is implemented by hand
//! so an accidental `{:?}` cannot print it either.
//!
//! # The shell, and where the token travels (gh #626)
//!
//! `GET /` is the host's own page: it lists the mounted namespaces and links to
//! them. It was a `404` before, because `/` has no session and extension
//! segment, so the URL the notice prints (`browser_url()`) opened nothing.
//!
//! The token travels in a **cookie** on the resources a page loads. The
//! alternative - appending `?token=` to every sub-resource URL - cannot be
//! implemented by anyone in this design: the host does not emit the guest's
//! HTML, and the guest must never see the token (it guards the guest's own
//! port). A cookie is the one transport the browser adds to requests the host
//! never sees being formed. Every authenticated response therefore sets
//! `lca_token` (`HttpOnly` so a page's script cannot read it, `SameSite=Strict`
//! so no other site's page can make the browser send it, `Path=/` so it reaches
//! the namespaces), and the gate accepts it beside `?token=` and the bearer
//! header. The query form stays: it is how the notice's URL works and how a
//! script authenticates.
//!
//! # Two bounds, and why each is a number (gh #626)
//!
//! - `MAX_HEAD_BYTES` caps the request line plus headers. Without it a single
//!   `read_line` could grow to gigabytes, and a client that dribbles a byte per
//!   read kept a thread alive for as long as it liked.
//! - `MAX_CONNECTIONS` caps concurrent handlers. The accept loop used to spawn
//!   one thread per connection with nothing counting them, so a burst was a
//!   thread-count denial of service on a port any local program can reach.
//!
//! A connection also has a wall-clock budget (`CONNECTION_BUDGET`) and reads in
//! `READ_SLICE` slices, which is what lets `stop()` **join** every connection
//! thread instead of detaching them: a handler notices the stop flag within one
//! slice.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lca_protocol::CapabilityError;

use super::Capabilities;

mod shell;
use shell::host_response;
// Re-exported so every path a caller names is unchanged (`serve_http::SHELL_PATH`,
// `…::TOKEN_COOKIE`), which is what makes the split invisible from outside.
pub use shell::{SHELL_CSS_PATH, SHELL_JS_PATH, SHELL_PATH, TOKEN_COOKIE};

/// The port the listener tries first (the issue's default).
pub const DEFAULT_PORT: u16 = 8080;

/// How many ports above [`DEFAULT_PORT`] are tried before the capability
/// reports unavailable. Nine attempts is enough for a handful of concurrent
/// sessions and small enough that a machine with a busy range is not held up.
pub const PORT_ATTEMPTS: u16 = 10;

/// A request body larger than this is refused with 413 rather than buffered.
/// A browser UI posts forms, not files; `net`'s outbound path has its own
/// limits, and an inbound body has to be bounded somewhere because the whole
/// thing is held in memory before the guest sees it.
pub const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

/// The token length in bytes. 32 bytes of CSPRNG output rendered as hex is
/// 64 characters: short enough to paste, far past guessing.
const TOKEN_BYTES: usize = 32;

/// The most a request line plus its headers may occupy (gh #626). A browser's
/// largest realistic head is under 8 KiB (Safari allows 8 KiB per header line);
/// 16 KiB leaves room for a fat `Cookie` header and still bounds one connection's
/// memory with no per-line accounting.
pub const MAX_HEAD_BYTES: usize = 16 * 1024;

/// How many connections the listener serves at once (gh #626). A browser opens
/// about six per origin and the shell's page needs three; 32 covers several tabs
/// plus a `curl`, and past it the listener answers `503` rather than spawning.
pub const MAX_CONNECTIONS: usize = 32;

/// How long one connection may take, from accept to close (gh #626). A local
/// browser is not slow, and a request that has not finished in half a minute is
/// not going to: the budget is what makes "a request that never sends a newline"
/// a bounded thread rather than a pinned one.
pub const CONNECTION_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

/// How long one read waits before the handler re-checks the stop flag (gh #626).
/// This is the bound `stop()` joins within: a handler in a read notices a stop
/// after at most one slice.
pub const READ_SLICE: std::time::Duration = std::time::Duration::from_millis(100);

/// The contract types live in `lca-protocol` so the listener, the guest call,
/// and the dispatch trait share one definition (see that module's docs).
pub use lca_protocol::http::{HttpRequest as IncomingRequest, HttpResponse, ServeHttpNamespace};

/// What a parsed request asks for after routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routed {
    /// The session id segment.
    pub session: String,
    /// The extension name segment.
    pub extension: String,
    /// The remainder, always starting with `/`.
    pub rest: String,
}

/// Why a request was turned away before any extension saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// No token, or the wrong one.
    Unauthorized,
    /// A `Host` header naming something other than this listener: the
    /// DNS-rebinding shape, recorded distinctly (see the module docs).
    Rebinding(String),
    /// No session segment, or no extension segment.
    NoRoute,
    /// The path named a session or extension the listener does not serve.
    UnknownNamespace(String),
    /// The request body exceeded [`MAX_BODY_BYTES`].
    BodyTooLarge,
    /// The request line or headers were malformed.
    Malformed(String),
    /// The client asked to upgrade (WebSocket), which this phase refuses
    /// rather than bridging (ADR-0049's deferral, stated cleanly).
    UpgradeNotSupported,
    /// [`MAX_CONNECTIONS`] handlers are already live (gh #626): refused without
    /// spawning a thread, so a burst cannot grow the thread count.
    Busy,
}

impl Refusal {
    /// The status code the client sees.
    #[must_use]
    pub fn status(&self) -> u16 {
        match self {
            // 401 rather than 403: the caller may authenticate and retry, and
            // the token's absence is what is wrong. No `WWW-Authenticate`
            // challenge is sent, because there is no scheme to advertise -
            // the token is a shared secret, not a browser auth scheme.
            Refusal::Unauthorized => 401,
            Refusal::Rebinding(_) | Refusal::UnknownNamespace(_) => 404,
            Refusal::NoRoute => 404,
            Refusal::BodyTooLarge => 413,
            Refusal::Malformed(_) => 400,
            Refusal::UpgradeNotSupported => 501,
            Refusal::Busy => 503,
        }
    }

    /// The one-line body. Deliberately terse and identical for every
    /// unauthorised case, so the response cannot be used to probe which
    /// namespaces exist.
    #[must_use]
    pub fn body(&self) -> &'static str {
        match self {
            Refusal::Unauthorized => "unauthorized: this listener needs its session token",
            Refusal::Rebinding(_) => "not found",
            Refusal::NoRoute => "not found: expected /<session-id>/<extension-name>/",
            Refusal::UnknownNamespace(_) => "not found",
            Refusal::BodyTooLarge => "request body too large",
            Refusal::Malformed(_) => "bad request",
            Refusal::UpgradeNotSupported => "websocket upgrades are not bridged yet",
            Refusal::Busy => "the listener is at its connection limit; try again",
        }
    }

    /// What to record when this refusal happens. `None` means nothing
    /// worth recording: a request with no token and no route is a scanner,
    /// and journaling every one of those would fill the denial log with
    /// noise a user cannot act on.
    #[must_use]
    pub fn record(&self) -> Option<(&'static str, String)> {
        match self {
            Refusal::Unauthorized => None,
            Refusal::Rebinding(host) => Some(("serve-http", format!("host: {host}"))),
            Refusal::NoRoute | Refusal::UnknownNamespace(_) => None,
            Refusal::BodyTooLarge => Some(("serve-http", "body".to_string())),
            Refusal::Malformed(reason) => Some(("serve-http", format!("request: {reason}"))),
            Refusal::UpgradeNotSupported => Some(("serve-http", "upgrade: websocket".to_string())),
            // A burst is a load signal, not a denial worth journaling per
            // request: the journal is the extension's own denial log.
            Refusal::Busy => None,
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Unauthorized => write!(f, "no valid token"),
            Refusal::Rebinding(host) => write!(f, "rebinding attempt via Host: {host}"),
            Refusal::NoRoute => write!(f, "path names no session and extension"),
            Refusal::UnknownNamespace(what) => write!(f, "unknown namespace {what}"),
            Refusal::BodyTooLarge => write!(f, "request body over {MAX_BODY_BYTES} bytes"),
            Refusal::Malformed(reason) => write!(f, "malformed request: {reason}"),
            Refusal::UpgradeNotSupported => write!(f, "websocket upgrade refused"),
            Refusal::Busy => write!(f, "at the {MAX_CONNECTIONS}-connection limit"),
        }
    }
}

/// The per-process auth token.
///
/// Equality is constant-time: `==` on a `String` short-circuits at the first
/// differing byte, which leaks the length of the matching prefix to anyone
/// who can time the responses. That is a real attack against a local port
/// (the attacker controls both ends and can average), and it costs one
/// fold to close.
#[derive(Clone)]
pub struct SessionToken(String);

impl SessionToken {
    /// Mint a fresh token from the platform CSPRNG.
    ///
    /// A random source that fails is a startup-fatal condition for this
    /// capability: a predictable token is worse than no listener, so the
    /// caller degrades the capability to unavailable rather than falling
    /// back to a counter or a timestamp.
    pub fn generate() -> Result<SessionToken, CapabilityError> {
        let mut bytes = [0u8; TOKEN_BYTES];
        getrandom::fill(&mut bytes).map_err(|err| {
            CapabilityError::Io(format!("no random source for the session token: {err}"))
        })?;
        let mut hex = String::with_capacity(TOKEN_BYTES * 2);
        for byte in bytes {
            hex.push_str(&format!("{byte:02x}"));
        }
        Ok(SessionToken(hex))
    }

    /// Build a token from a known string (tests only: a real one is minted by
    /// [`SessionToken::generate`] from the CSPRNG).
    #[must_use]
    pub fn from_known(value: impl Into<String>) -> SessionToken {
        SessionToken(value.into())
    }

    /// The token's text, for the one place it is displayed (the session
    /// notice). Never log the result of this.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Constant-time comparison.
    #[must_use]
    pub fn matches(&self, candidate: &str) -> bool {
        let a = self.0.as_bytes();
        let b = candidate.as_bytes();
        // The length is not secret (it is a fixed 64 hex characters for a
        // generated token), but folding over the longer slice keeps the
        // loop count independent of where the first difference is.
        let mut diff = (a.len() ^ b.len()) as u8;
        let len = a.len().max(b.len());
        for index in 0..len {
            let left = a.get(index).copied().unwrap_or(0);
            let right = b.get(index).copied().unwrap_or(0);
            diff |= left ^ right;
        }
        diff == 0
    }
}

/// Hand-written so a stray `{:?}` cannot print the token.
impl std::fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionToken(<redacted>)")
    }
}

/// Where the listener ended up, and how to reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    /// The address actually bound (always loopback).
    pub addr: SocketAddr,
    /// `http://127.0.0.1:<port>` — the origin, without a trailing slash.
    pub origin: String,
}

/// Where the listener's mounts come from (gh #626).
///
/// Asked **per request**, so the listener never serves a snapshot: a table
/// captured at bind time goes stale on the first session switch, `/reload` or
/// `/ext disable` - and a stale mount is a revoked extension still reachable
/// over HTTP. The implementor owns whatever freshness it needs; the listener
/// only ever reads.
pub trait MountSource: Send + Sync {
    /// The namespaces mounted right now.
    fn mounts(&self) -> Vec<Arc<dyn ServeHttpNamespace>>;
}

/// A fixed set of mounts: a test fixture, or a caller with no live source.
pub struct StaticMounts(Vec<Arc<dyn ServeHttpNamespace>>);

impl StaticMounts {
    /// Wrap a fixed list.
    #[must_use]
    pub fn new(mounts: Vec<Arc<dyn ServeHttpNamespace>>) -> StaticMounts {
        StaticMounts(mounts)
    }

    /// Whether the list is empty (the start-time "nothing to serve" answer).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl MountSource for StaticMounts {
    fn mounts(&self) -> Vec<Arc<dyn ServeHttpNamespace>> {
        self.0.clone()
    }
}

/// A running listener. Dropping it stops the accept loop and frees the port,
/// which is the shutdown contract (`serve-http` stops with the session).
pub struct Listener {
    bound: Bound,
    token: SessionToken,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    /// The live connection threads (gh #626): `stop()` joins them, so no thread
    /// outlives the listener. The accept loop prunes finished entries as it
    /// goes, so this tracks `MAX_CONNECTIONS` plus whatever finished since.
    connections: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `bound` only: the token is redacted by its own impl, and the
        // handle is not interesting.
        f.debug_struct("Listener")
            .field("bound", &self.bound)
            .finish()
    }
}

impl Listener {
    /// The address actually bound. The notice renders from this, never from
    /// the requested port: a user told "8080" while the listener is on 8083
    /// has been told something false.
    #[must_use]
    pub fn bound(&self) -> &Bound {
        &self.bound
    }

    /// The token, for the notice.
    #[must_use]
    pub fn token(&self) -> &SessionToken {
        &self.token
    }

    /// The URL a user should open: the origin plus the token, in the shape a
    /// browser can navigate to.
    #[must_use]
    pub fn browser_url(&self) -> String {
        format!("{}/?token={}", self.bound.origin, self.token.expose())
    }

    /// Stop the accept loop, then **join every connection it started**. Also
    /// runs on drop, so a caller that forgets still leaves no bound port and no
    /// thread behind.
    ///
    /// The joins are bounded: a handler checks the stop flag on every
    /// [`READ_SLICE`] (100 ms) while reading, and a write is bounded by the
    /// socket's write timeout, so a stop costs at most one slice plus one write.
    /// The accept thread is joined **first**, so no new connection can join the
    /// list while it is being drained.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Unblock `accept`: it is blocking with no timeout, so one loopback
        // connection of our own is what wakes it. Best effort - if the
        // connect fails the loop notices the flag at its next iteration.
        let _ = TcpStream::connect_timeout(&self.bound.addr, std::time::Duration::from_millis(50));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let live: Vec<std::thread::JoinHandle<()>> = {
            let mut connections = lock(&self.connections);
            connections.drain(..).collect()
        };
        for connection in live {
            let _ = connection.join();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Bind the listener and start the accept loop.
///
/// Tries [`DEFAULT_PORT`], then [`PORT_ATTEMPTS`]-1 ports above it. Every
/// attempt binds `127.0.0.1` specifically (`Ipv4Addr::LOCALHOST`), never a
/// wildcard, so a failed attempt cannot accidentally expose anything.
///
/// Returns `Err` when no port in the range is free, which the caller turns
/// into "the capability reports unavailable and the session continues": a web
/// UI is a convenience, and the agent must not fail to start because of a port
/// collision (ADR-0049's decision 5).
pub fn bind(
    source: Arc<dyn MountSource>,
    token: SessionToken,
) -> Result<Listener, CapabilityError> {
    let mut last_err = String::new();
    let mut chosen: Option<TcpListener> = None;
    for offset in 0..PORT_ATTEMPTS {
        let port = DEFAULT_PORT.saturating_add(offset);
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        match TcpListener::bind(addr) {
            Ok(listener) => {
                chosen = Some(listener);
                break;
            }
            Err(err) => last_err = format!("{addr}: {err}"),
        }
    }
    let Some(listener) = chosen else {
        return Err(CapabilityError::Io(format!(
            "no free loopback port in {}..{} ({last_err})",
            DEFAULT_PORT,
            DEFAULT_PORT.saturating_add(PORT_ATTEMPTS - 1)
        )));
    };
    let addr = listener
        .local_addr()
        .map_err(|err| CapabilityError::Io(err.to_string()))?;
    let bound = Bound {
        addr,
        origin: format!("http://127.0.0.1:{}", addr.port()),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let stop_for_thread = stop.clone();
    let token_for_thread = token.clone();
    let origin = bound.origin.clone();
    let connections: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let connections_for_thread = connections.clone();
    let handle = std::thread::Builder::new()
        .name("lca-serve-http".to_string())
        .spawn(move || {
            accept_loop(
                listener,
                stop_for_thread,
                token_for_thread,
                source,
                origin,
                connections_for_thread,
            );
        })
        .map_err(|err| CapabilityError::Io(format!("cannot start the listener: {err}")))?;
    Ok(Listener {
        bound,
        token,
        stop,
        handle: Some(handle),
        connections,
    })
}

fn accept_loop(
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    token: SessionToken,
    source: Arc<dyn MountSource>,
    origin: String,
    connections: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
) {
    let live = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        // Finished connections are reaped here, so the list tracks the live
        // ones (plus the last `MAX_CONNECTIONS` that ended since this ran).
        lock(&connections).retain(|handle| !handle.is_finished());
        // The cap is checked **before** spawning: a burst is refused with 503
        // instead of growing the thread count (gh #626).
        if live.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            refuse_busy(stream);
            continue;
        }
        live.fetch_add(1, Ordering::SeqCst);
        let token = token.clone();
        let source = source.clone();
        let origin = origin.clone();
        let stop = stop.clone();
        let live_for_conn = live.clone();
        let spawned = std::thread::Builder::new()
            .name("lca-serve-http-conn".to_string())
            .spawn(move || {
                handle_connection(stream, &token, source.as_ref(), &origin, &stop);
                live_for_conn.fetch_sub(1, Ordering::SeqCst);
            });
        match spawned {
            // One thread per live connection, capped: a browser's fan-out is
            // ~6, so `MAX_CONNECTIONS` covers several tabs and a `curl`.
            Ok(handle) => lock(&connections).push(handle),
            // A machine out of threads answers the one request and keeps
            // serving; the counter must not be left holding the slot.
            Err(_) => {
                live.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }
}

/// Answer [`Refusal::Busy`] and close **without a reset** (gh #626).
///
/// The client's request is already in the socket's buffer. Closing with unread
/// data makes the kernel send `RST`, which turns a legible `503` into a "connection
/// reset" for the client - measured: the burst row read `ECONNRESET` instead of the
/// status. So the request is drained first, on 1 ms slices: a client that sent
/// nothing (the burst case) returns immediately, and one that did gets its answer.
fn refuse_busy(mut stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(1)));
    write_response(&mut stream, &refuse(Refusal::Busy));
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(1)));
    let mut sink = [0u8; 1024];
    for _ in 0..8 {
        match stream.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    token: &SessionToken,
    source: &dyn MountSource,
    origin: &str,
    stop: &AtomicBool,
) {
    let deadline = std::time::Instant::now() + CONNECTION_BUDGET;
    let _ = stream.set_nonblocking(false);
    // Reads take [`READ_SLICE`] so the handler can notice a stop; the wall-clock
    // budget ([`CONNECTION_BUDGET`]) is what bounds the whole connection, and a
    // slow-drip client that keeps every slice alive still runs out of budget.
    let _ = stream.set_read_timeout(Some(READ_SLICE));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
    let response = match read_request(&mut stream, stop, deadline) {
        Ok(request) => {
            let authority = authority_of(origin);
            route_and_answer(request, token, source, &authority)
        }
        Err(refusal) => refuse(refusal),
    };
    write_response(&mut stream, &response);
}

/// Split `http://127.0.0.1:8080` into `127.0.0.1:8080` for `Host` comparison.
fn authority_of(origin: &str) -> String {
    origin.strip_prefix("http://").unwrap_or(origin).to_string()
}

/// Read one request: request line, headers, then a `Content-Length`-bounded
/// body. Chunked bodies are refused (`411`-adjacent: this listener answers a
/// browser and a `curl`, both of which send a length).
///
/// Bounded three ways (gh #626): [`MAX_HEAD_BYTES`] of head, [`READ_SLICE`] per
/// read (so a stop is noticed), and `deadline` for the whole connection. The
/// shipped reader used `BufReader::read_line`, which grew one line without limit
/// and let a client that dripped a byte per read keep the thread alive for as
/// long as it wanted.
fn read_request(
    stream: &mut TcpStream,
    stop: &AtomicBool,
    deadline: std::time::Instant,
) -> Result<IncomingRequest, Refusal> {
    let (head, leftover) = read_head(stream, stop, deadline)?;
    parse_request(&head, leftover, stream, stop, deadline)
}

/// Read until the head's terminator (`\r\n\r\n`, or a bare `\n\n` from a
/// hand-written client), bounded by [`MAX_HEAD_BYTES`]. Returns the head bytes
/// and any bytes that arrived in the same read past the terminator.
fn read_head(
    stream: &mut TcpStream,
    stop: &AtomicBool,
    deadline: std::time::Instant,
) -> Result<(Vec<u8>, Vec<u8>), Refusal> {
    let mut buffer: Vec<u8> = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(Refusal::Malformed("the listener is stopping".into()));
        }
        if std::time::Instant::now() >= deadline {
            return Err(Refusal::Malformed(
                "the request head did not arrive in time".into(),
            ));
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(Refusal::Malformed(if buffer.is_empty() {
                    "empty request".into()
                } else {
                    "the connection closed before the headers ended".into()
                }));
            }
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(end) = head_end(&buffer) {
                    let leftover = buffer[end..].to_vec();
                    buffer.truncate(end);
                    return Ok((buffer, leftover));
                }
                if buffer.len() > MAX_HEAD_BYTES {
                    return Err(Refusal::Malformed(format!(
                        "the request head is over {MAX_HEAD_BYTES} bytes"
                    )));
                }
            }
            // The read slice elapsed with nothing to read: re-check the stop
            // flag and the budget.
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(err) => return Err(Refusal::Malformed(err.to_string())),
        }
    }
}

/// Where the head ends: the offset just past `\r\n\r\n` (or `\n\n`).
fn head_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|at| at + 4)
        .or_else(|| {
            buffer
                .windows(2)
                .position(|window| window == b"\n\n")
                .map(|at| at + 2)
        })
}

/// Parse the head into a method, a target, and headers, then read the body.
fn parse_request(
    head: &[u8],
    leftover: Vec<u8>,
    stream: &mut TcpStream,
    stop: &AtomicBool,
    deadline: std::time::Instant,
) -> Result<IncomingRequest, Refusal> {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split('\n').map(|line| line.trim_end_matches('\r'));
    let request_line = lines
        .next()
        .ok_or_else(|| Refusal::Malformed("no request line".into()))?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| Refusal::Malformed("no method".into()))?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or_else(|| Refusal::Malformed("no request target".into()))?;
    // HTTP/1.1 requires a version token; accepting anything is harmless here
    // because the framing below is HTTP/1.0-compatible anyway.
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (target.to_string(), String::new()),
    };

    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
        if headers.len() > 128 {
            return Err(Refusal::Malformed("too many headers".into()));
        }
    }

    // Refuse an upgrade before reading a body: a WebSocket handshake has none,
    // and `501` is the honest answer for a phase that does not bridge.
    if headers
        .iter()
        .any(|(name, value)| name == "upgrade" && value.eq_ignore_ascii_case("websocket"))
    {
        return Err(Refusal::UpgradeNotSupported);
    }
    if headers.iter().any(|(name, _)| name == "transfer-encoding") {
        return Err(Refusal::Malformed(
            "chunked request bodies are not accepted".into(),
        ));
    }

    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    if length > MAX_BODY_BYTES {
        return Err(Refusal::BodyTooLarge);
    }
    // Whatever arrived with the head is the body's start; a pipelined request
    // after it is dropped, because this listener answers one request per
    // connection (`connection: close`).
    let mut body = leftover;
    body.truncate(length);
    let mut chunk = [0u8; 4096];
    while body.len() < length {
        if stop.load(Ordering::SeqCst) {
            return Err(Refusal::Malformed("the listener is stopping".into()));
        }
        if std::time::Instant::now() >= deadline {
            return Err(Refusal::Malformed(
                "the request body did not arrive in time".into(),
            ));
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(Refusal::Malformed("short body".into()));
            }
            Ok(read) => {
                let room = length - body.len();
                body.extend_from_slice(&chunk[..read.min(room)]);
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(err) => return Err(Refusal::Malformed(format!("short body: {err}"))),
        }
    }

    Ok(IncomingRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

/// The auth and routing gate, then the extension's own answer.
pub(super) fn route_and_answer(
    mut request: IncomingRequest,
    token: &SessionToken,
    source: &dyn MountSource,
    authority: &str,
) -> HttpResponse {
    // (1) `Host`. Checked first, before the token, because a rebinding attempt
    // is the case worth journaling even when it also lacks a token - and
    // refusing it as "rebinding" rather than "unauthorized" is what makes the
    // record meaningful.
    match request.header("host") {
        Some(host) if !host_matches(host, authority) => {
            let refusal = Refusal::Rebinding(host.to_string());
            if let Some((capability, parameter)) = refusal.record() {
                record_on_all(
                    &source.mounts(),
                    capability,
                    &parameter,
                    &refusal.to_string(),
                );
            }
            return refuse(refusal);
        }
        // A request with no `Host` at all is HTTP/1.0-shaped. Allowed: it is
        // not a rebinding shape (a browser always sends one), and refusing it
        // would break a plain `curl --http1.0`.
        _ => {}
    }

    // (2) The token: query parameter or bearer header, checked before the path
    // is parsed for a namespace, so an unauthenticated caller learns nothing
    // about what is mounted.
    let authorized = request
        .query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .any(|(key, value)| key == "token" && token.matches(&percent_decode(value)))
        || request
            .header("authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|candidate| token.matches(candidate.trim()))
        // Gh #626: the cookie a page's own sub-resource requests carry. This is
        // what makes `link rel=stylesheet` and `script src` work: the browser
        // forms those requests, and the host never sees the guest's HTML to add
        // a query parameter to them.
        || request
            .header("cookie")
            .is_some_and(|header| cookie_tokens(header).any(|value| token.matches(value)));
    if !authorized {
        return refuse(Refusal::Unauthorized);
    }

    // (3a) The host's own paths: the shell and its two assets. Before the
    // namespace route, because `/` has no session segment and the assets belong
    // to the host, not to any extension (gh #626).
    if let Some(response) = host_response(&request.path, source) {
        return with_token_cookie(response, token);
    }

    // (3b) Routing: `/<session>/<extension>/<rest>`.
    let routed = match route(&request.path) {
        Ok(routed) => routed,
        Err(refusal) => return with_token_cookie(refuse(refusal), token),
    };

    // (4) Resolve the namespace from the **live** source (gh #626). An unknown
    // one answers 404 with the same body as "not found", so the port cannot be
    // walked to enumerate extensions - and a disabled or unloaded extension's
    // route is exactly this case.
    let namespace = source.mounts().iter().find_map(|candidate| {
        (candidate.extension() == routed.extension && candidate.session() == routed.session)
            .then(|| Arc::clone(candidate))
    });
    let Some(namespace) = namespace else {
        return with_token_cookie(
            refuse(Refusal::UnknownNamespace(format!(
                "{}/{}",
                routed.session, routed.extension
            ))),
            token,
        );
    };

    // The guest sees the stripped path, which is the contract that lets
    // `index.html` and `./style.css` work without knowing the mount point.
    let base_url = format!(
        "{}/{}/{}/",
        origin_origin(authority),
        routed.session,
        routed.extension
    );
    request.path = routed.rest;
    // The guest must never see the host token (it guards the guest's own port).
    // Preserve every other cookie pair so an extension (webcontrol auth) can
    // run its own session cookie behind the gateway's `lca_token` cookie.
    strip_host_token_cookie(&mut request.headers);
    let response = match namespace.answer(&base_url, request) {
        Ok(response) => response,
        // `NotFound` is the mount saying it is gone (an unloaded extension, or a
        // revoked grant): the route no longer exists, so answer the same 404 an
        // unmounted namespace would give rather than a 500 (gh #626).
        Err(CapabilityError::NotFound(reason)) => {
            return with_token_cookie(
                refuse(Refusal::UnknownNamespace(format!(
                    "{}/{}: {reason}",
                    routed.session, routed.extension
                ))),
                token,
            );
        }
        Err(err) => {
            // One bad handler must not take the listener down: answer 500,
            // record it, and keep accepting (FR-EXT-3/4).
            namespace.record_refusal("handler", &err.to_string());
            HttpResponse::text(500, format!("the extension failed: {err}"))
        }
    };
    with_token_cookie(response, token)
}

/// Remove the gateway's token cookie from every `Cookie` header, preserving
/// guest cookie pairs (gh #168 slice 2). A header with no pairs left is dropped.
pub(super) fn strip_host_token_cookie(headers: &mut Vec<(String, String)>) {
    headers.retain_mut(|(name, value)| {
        if name.as_str() != "cookie" {
            return true;
        }
        let kept: Vec<&str> = value
            .split(';')
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
            .filter(|pair| {
                pair.split_once('=')
                    .is_none_or(|(key, _)| key.trim() != TOKEN_COOKIE)
            })
            .collect();
        if kept.is_empty() {
            return false;
        }
        *value = kept.join("; ");
        true
    });
}

/// The tokens a `Cookie` header carries under [`TOKEN_COOKIE`].
fn cookie_tokens(header: &str) -> impl Iterator<Item = &str> {
    header.split(';').filter_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name.trim() == TOKEN_COOKIE).then(|| value.trim())
    })
}

/// Set the token cookie on an authenticated response (gh #626).
///
/// Every authenticated response sets it, not only the shell's: a browser that
/// lands directly on `/<session>/<extension>/?token=` then loads that page's
/// sub-resources with no token in their URLs, which is the property the shell was
/// needed for.
fn with_token_cookie(mut response: HttpResponse, token: &SessionToken) -> HttpResponse {
    response.headers.push((
        "set-cookie".to_string(),
        format!(
            "{TOKEN_COOKIE}={}; HttpOnly; SameSite=Strict; Path=/",
            token.expose()
        ),
    ));
    response
}

fn origin_origin(authority: &str) -> String {
    format!("http://{authority}")
}

fn record_on_all(
    namespaces: &[Arc<dyn ServeHttpNamespace>],
    capability: &str,
    parameter: &str,
    reason: &str,
) {
    // A rebinding attempt arrived on the shared port, so no single extension
    // owns it. Journal it against every mounted extension: the user reading
    // `ext info` should see that something probed the listener, and the
    // alternative - a port-wide record with no home - would be invisible.
    for namespace in namespaces {
        namespace.record_refusal(&format!("{capability}/{parameter}"), reason);
    }
}

/// Whether a `Host` header names this listener.
///
/// Accepts `127.0.0.1:<port>`, `localhost:<port>`, and the same without a port
/// (a `curl --http1.0` may send a bare host). IPv6 loopback is accepted in
/// bracketed form for a caller that resolved `::1`.
fn host_matches(host: &str, authority: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    if host == authority.to_ascii_lowercase() {
        return true;
    }
    let Some((_, port)) = authority.rsplit_once(':') else {
        return false;
    };
    let expected = [
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
        "localhost".to_string(),
        "127.0.0.1".to_string(),
        "[::1]".to_string(),
    ];
    expected.contains(&host)
}

/// `/<session>/<extension>/<rest>` → its three parts, with `rest` starting `/`.
///
/// A path with no trailing content (`/<session>/<ext>`) routes with `rest` of
/// `/`, so the extension's index handler sees the same thing a browser
/// requesting `/` would.
pub fn route(path: &str) -> Result<Routed, Refusal> {
    let mut segments = path.splitn(4, '/');
    // A leading `/` yields an empty first segment.
    let _ = segments.next();
    let session = segments.next().unwrap_or("");
    let extension = segments.next().unwrap_or("");
    let rest = segments.next().unwrap_or("");
    if session.is_empty() || extension.is_empty() {
        return Err(Refusal::NoRoute);
    }
    // Segments are single components: a `.` or `..` here is a traversal
    // attempt against the mount, never a legitimate name (extension names
    // cannot contain them either - the manifest identifier rules are
    // `[a-z0-9-]`).
    if session == "." || session == ".." || extension == "." || extension == ".." {
        return Err(Refusal::UnknownNamespace(format!("{session}/{extension}")));
    }
    Ok(Routed {
        session: session.to_string(),
        extension: extension.to_string(),
        rest: format!("/{rest}"),
    })
}

/// Percent-decode one query value (the token arrives encoded if it ever holds
/// a character a browser escapes; a hex-only token never does, but a
/// hand-written `?token=` in a terminal may).
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hi = (bytes[index + 1] as char).to_digit(16);
            let lo = (bytes[index + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi as u8) << 4 | lo as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn refuse(refusal: Refusal) -> HttpResponse {
    HttpResponse::text(refusal.status(), refusal.body())
}

/// Write the response with the host's own framing.
///
/// `content-length` and `connection` are the host's, not the guest's: the host
/// owns the socket, so it owns the framing that tells the client how much to
/// read. A guest that set its own `content-length` would be able to hang a
/// browser by lying about it.
fn write_response(stream: &mut TcpStream, response: &HttpResponse) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\ncontent-length: {}\r\nconnection: close\r\n",
        response.status,
        status_text(response.status),
        response.body.len()
    );
    for (name, value) in &response.headers {
        let lowered = name.to_ascii_lowercase();
        if lowered == "content-length" || lowered == "connection" || lowered == "transfer-encoding"
        {
            continue;
        }
        // A header value with a newline would inject a header; refuse to write
        // it rather than trusting the guest (the response is host-framed, but
        // the values are not).
        if value.contains(['\r', '\n']) {
            continue;
        }
        head.push_str(&format!("{lowered}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

/// The reason phrase for a status the host writes itself. A guest may return
/// any status; an unknown one gets an empty reason phrase, which HTTP allows.
fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// Expose the `Host` predicate to the unit rows without making it part of the
/// public surface (it is a policy detail, not an API).
#[doc(hidden)]
#[must_use]
pub fn host_matches_for_test(host: &str, authority: &str) -> bool {
    host_matches(host, authority)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Capabilities {
    /// Record a `serve-http` refusal (gh #363). The listener owns the socket
    /// and the gate; this is how a refusal or a failed handler reaches the
    /// extension's own denial journal, which is what `ext info` counts.
    pub fn note_serve_http(&self, parameter: &str, reason: &str) {
        self.record("serve-http", parameter, reason);
    }

    /// Whether this extension declared `serve-http` at all (gh #363). The
    /// listener mounts a namespace only when this is true, so an ungranted
    /// extension has no route to be reached on rather than a route that
    /// refuses.
    pub fn serves_http(&self) -> bool {
        self.grants.serve_http.is_some()
    }

    /// Record and answer a refusal, for callers outside the capability engine
    /// (the host's `serve-http` mount records through the engine rather than
    /// around it, so a denial lands in the extension's own journal).
    ///
    /// The same contract as the engine's internal `refused`, which stays
    /// private because a denial is only meaningful with the capability family
    /// that produced it.
    pub fn refused_for(
        &self,
        capability: &str,
        parameter: &str,
        err: CapabilityError,
    ) -> CapabilityError {
        self.refused(capability, parameter, err)
    }
}
