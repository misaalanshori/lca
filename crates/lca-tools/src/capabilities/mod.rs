//! The capability engine shared by both delivery modes: the WASM host's
//! import functions and a native-linked extension call the exact same
//! code, which is what makes conformance results identical by
//! construction (ADR-0013, capability catalog).
//!
//! Every refusal records a [`Denial`] so `lca ext info` can show what an
//! extension attempted (FR-EXT-9), and every user-facing decision runs
//! through the same prompt and grant store the model's own commands use
//! (`docs/flows.md`).

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use http_body_util::Full;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::connect::dns::{GaiResolver, Name};
use lca_permissions::{
    Action, GrantStore, PermissionPrompt, Proposals, ScopeRoots, authorize, is_local_address,
    normalize_ip,
};
use lca_protocol::CapabilityError;
use tower_service::Service;

mod errors;
// gh #570: the vocabulary and free helpers, split for the ceiling.
mod fs;
mod model;
mod net;
mod oauth_page;
#[cfg(test)]
mod pinned_tests;
mod process_io;
mod proxy;
#[cfg(test)]
mod query_tests;
/// The inbound HTTP listener (gh #363, ADR-0049). Public because the host
/// builds the namespace list and the session lifecycle owns the `Listener`.
pub mod serve_http;
#[cfg(test)]
mod serve_http_tests;
mod store;
mod tls;
mod traits;
#[cfg(test)]
mod turn_feed_tests;

pub use oauth_page::{decode_query_component, loopback_oauth_page, parse_callback_query};
use tls::proxied_stack;

/// Replace a file's ACL with an owner-only DACL (NFR-14, Windows).
///
/// Re-exported as **one** implementation rather than a copy per caller: the
/// credential store (`write_credentials`) and `mcp.json` (`lca-mcp`'s
/// `write_json_file`) both publish owner-only files carrying secrets, and two
/// hand-written Win32 sequences are two chances to get the ACE wrong. Both call
/// this, so a fix lands in both.
///
/// A no-op does not exist here on purpose: on Windows a file created in the user
/// profile inherits that directory's ACL, which is usually right but is not a
/// guarantee, so callers get a real result and decide what a failure means.
#[cfg(windows)]
pub fn set_owner_only(path: &std::path::Path) -> Result<(), String> {
    // Gh #630 moved the implementation to `lca-permissions`, where the grant
    // store needed the same ACE sequence; this re-export keeps one
    // implementation and this crate's public path unchanged.
    lca_permissions::set_owner_only(path)
}

pub use errors::{BrowserError, CompletionError};
pub use model::{
    BrowserOpener, CapabilityGrants, Denial, MAX_FEED_TEXT, MAX_OAUTH_FLOW_HOSTS, MAX_TURN_TEXT,
    MAX_TURNS, RESOURCE_FILE_MAX_BYTES, RESOURCE_PACKAGE_MAX_BYTES, RESOURCE_READ_MAX_BYTES,
    ResourceSource, STATE_TOTAL_MAX_BYTES, STATE_VALUE_MAX_BYTES, SharedTurns, TurnMessage,
    TurnSource, default_user_agent,
};
pub(crate) use model::{
    clamp_turn_text, collect_resources, lock, resolve_addrs, resource_relative, resource_under,
};

type HttpClient = Client<hyper_rustls::HttpsConnector<proxy::ProxyTcp>, Full<hyper::body::Bytes>>;

/// A resolver that returns the address [`Capabilities::net_request`] already
/// checked for a hostname, so hyper cannot re-resolve to a different address
/// between the rebinding check and the connect (FR-PERM-13, ADR-0011). A name
/// with no pin (an IP literal, an ad-hoc local name) falls through to the
/// system resolver.
#[derive(Clone)]
struct PinnedResolver {
    inner: GaiResolver,
    pins: Arc<Mutex<HashMap<String, Vec<SocketAddr>>>>,
}

impl Service<Name> for PinnedResolver {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, name: Name) -> Self::Future {
        let pinned = self
            .pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&name.as_str().to_ascii_lowercase())
            .cloned();
        if let Some(addrs) = pinned {
            return Box::pin(async move { Ok(addrs.into_iter()) });
        }
        let future = self.inner.call(name);
        Box::pin(async move {
            let addrs = future.await?;
            Ok(addrs.collect::<Vec<_>>().into_iter())
        })
    }
}

/// One in-flight loopback OAuth flow: the receiver half lives here, the
/// listener runs on its own thread (FR-PROV-3; the extension never binds).
struct OAuthFlow {
    rx: Option<std::sync::mpsc::Receiver<Vec<(String, String)>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// A live sender for the manual-callback fallback (R4): a pasted
    /// callback URL is delivered on this channel, waking `oauth_await`
    /// exactly as the loopback listener would.
    tx: std::sync::mpsc::Sender<Vec<(String, String)>>,
}

/// The host-mediated model call (capability catalog `completion`): a
/// granted extension asks; the host routes to whichever provider is
/// currently active, which keeps the extension graph a star with the
/// host at the center (ADR-0008, ADR-0015). Synchronous by contract:
/// the callers are blocking regions (ADR-0014), and the backend does
/// its own runtime bridging.
pub trait CompletionBackend: Send + Sync {
    /// One non-streaming completion: the assistant text plus the usage
    /// the host attributes to the session record that caused the call.
    fn complete(
        &self,
        messages: &[lca_protocol::ChatMessage],
    ) -> Result<(String, lca_protocol::Usage), CompletionError>;

    /// Usage summed from `complete` calls since the caller last drained
    /// it; the caller writes it onto the session record it is about to
    /// append (capability catalog: spend shows in session cost).
    /// Backends that track nothing return `None`.
    fn take_usage(&self) -> Option<lca_protocol::Usage> {
        None
    }
}

/// The runtime capability calls fall back to when no ambient runtime
/// exists (see [`Capabilities::drive`]).
static SHARED_RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();

/// Resolve once `generation` has moved past `seen` (gh #627).
///
/// The capability engine's cancellation used to be a single latched flag, so a
/// `net` wait that started *after* a cancel was cancelled too - the same
/// extension-wide latch the host's call scopes replace, and the reason a
/// post-turn hook's completion import failed with "request cancelled by the
/// user" until the next chat turn. A wait is cancelled by a cancel that lands
/// while it waits, which is what a generation compares.
///
/// `notify_one` stores a permit when no waiter is registered, and the
/// generation is re-checked after registering, so a cancel is never missed and
/// an old permit is consumed harmlessly by the loop.
async fn wait_cancelled_since(
    generation: &std::sync::atomic::AtomicU64,
    notify: &tokio::sync::Notify,
    seen: u64,
) {
    loop {
        if generation.load(std::sync::atomic::Ordering::SeqCst) != seen {
            return;
        }
        let notified = notify.notified();
        if generation.load(std::sync::atomic::Ordering::SeqCst) != seen {
            return;
        }
        notified.await;
    }
}

enum HandleEntry {
    Response {
        status: u16,
        headers: Vec<(String, String)>,
        body: ResponseBody,
    },
    Process {
        child: crate::process::TreeChild,
        stdout: Option<std::process::ChildStdout>,
        stderr: Option<std::process::ChildStderr>,
        stdin: Option<std::process::ChildStdin>,
    },
    Pty(crate::pty::PtyChild),
}

/// The body half of a response: a live stream the reader pulls frames
/// from, the `Busy` placeholder while a reader holds it outside the
/// lock (the catalog's streaming body reader; one reader per handle),
/// or finished. `Failed` keeps a mid-body error visible to later reads.
enum ResponseBody {
    /// Frames arrive as the server sends them; nothing is buffered
    /// beyond the chunk a read is assembling.
    Live(Box<hyper::body::Incoming>),
    /// Another read holds the body right now.
    Busy,
    /// EOF reached (or a failure consumed the stream).
    Finished,
    /// The stream failed after a chunk was already handed back; the
    /// next read reports it (ponytail: a failure lands on the read
    /// after the one that carried the last bytes).
    Failed(String),
}

#[derive(Default)]
struct HandleTable {
    next: u32,
    entries: HashMap<u32, HandleEntry>,
}

/// The engine: one per loaded extension.
pub struct Capabilities {
    name: String,
    grants: CapabilityGrants,
    roots: ScopeRoots,
    prompt: Arc<Mutex<dyn PermissionPrompt>>,
    store: Arc<Mutex<GrantStore>>,
    project: PathBuf,
    proposals: Option<Proposals>,
    completion: Arc<Mutex<Option<Arc<dyn CompletionBackend>>>>,
    denials: Arc<Mutex<Vec<Denial>>>,
    /// Auth URLs the extension asked to open (host diagnostics; the
    /// provider-flow tests read the state from here).
    oauth_opened: Arc<Mutex<Vec<String>>>,
    /// Redirect URLs `oauth_begin` bound. Both delivery modes' tests read
    /// the flow's URL from here: the guest cannot report it back, and the
    /// native `identity_login` blocks inside `oauth_await`.
    oauth_begun: Arc<Mutex<Vec<String>>>,
    /// Overrides the platform browser launch (tests record the URL instead
    /// of spawning a browser). `None` uses `xdg-open`/`open`/`cmd start`.
    browser_opener: Arc<Mutex<Option<BrowserOpener>>>,
    /// Set when the host cancels this extension's in-flight work. Blocking
    /// host imports poll it (the OAuth callback today) so a cancelled turn
    /// does not wait out their window: an epoch bump cannot interrupt host
    /// code that is already blocked (FR-CONC-1, NFR-21).
    /// Hosts this engine may reach **for the current OAuth flow only** (gh
    /// #418 Phase D): discovered authorization/token endpoints that sit
    /// outside the static grant list. Attached when the flow starts, cleared
    /// when it ends, never persisted, and consulted only from
    /// [`Capabilities::oauth_flow_net_request`] - so ordinary traffic sees
    /// exactly the static grants.
    oauth_flow_hosts: Arc<Mutex<Vec<lca_permissions::NetPattern>>>,
    /// A caller-supplied override for the loopback flow's callback window
    /// (gh #418 Phase F). `None` keeps the grant's value.
    oauth_timeout: Arc<Mutex<Option<u64>>>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    /// Bumped by [`Capabilities::cancel`] (gh #627): the number a
    /// `drive_cancellable` wait compares against the one it saw when it started.
    cancelled_generation: Arc<std::sync::atomic::AtomicU64>,
    /// Wakes a blocked `net` wait the moment [`Capabilities::cancel`] fires.
    /// A `Notify`, not a sleep timer: the wait runs on a caller-owned
    /// runtime that the caller may drop mid-request, and a timer on a
    /// shutting-down runtime panics.
    cancelled_notify: Arc<tokio::sync::Notify>,
    handles: Arc<Mutex<HandleTable>>,
    /// The last session's drain conclusion (gh #606's diagnostic).
    last_drain: Arc<Mutex<Option<crate::pty::DrainDiagnostic>>>,
    client: HttpClient,
    /// Addresses already checked for a hostname, consulted by
    /// [`PinnedResolver`] so the connect uses the checked address.
    pins: Arc<Mutex<HashMap<String, Vec<SocketAddr>>>>,
    flows: Arc<Mutex<HashMap<u32, OAuthFlow>>>,
    next_flow: std::sync::atomic::AtomicU32,
    /// The extension's read-only resource bag (ADR-0030, ADR-0032).
    resources: ResourceSource,
    /// The session's own turns, when the host has installed a feed (gh #354).
    /// Unlike every capability above this is **not** grant-gated: reading the
    /// session one is already inside is not an act that needs consent, so the
    /// only gate is the numeric one - [`MAX_TURNS`] and [`MAX_TURN_TEXT`].
    /// Empty until installed, which is honest for a host with no session.
    turns: Arc<Mutex<Option<Arc<dyn TurnSource>>>>,
    /// The session's file-freshness record (gh #628). A bare engine starts with
    /// its **own** tracker and the gate off (what an extension write did before
    /// the gate existed, gh #436); the host injects the session's instance with
    /// [`Self::set_freshness`], so `fs_read` and `fs_write` obey the same rule
    /// as the built-in `edit`.
    freshness: Arc<crate::freshness::FileFreshnessTracker>,
}

/// A completion backend behind a type-free boundary (#49): the
/// extension-dispatch trait cannot name `CompletionBackend` without
/// dragging the tools crate into the contract crate, so the turn
/// wraps the `Arc` in this sized carrier and hosts downcast it back.
/// Carries no behavior of its own.
#[derive(Clone)]
pub struct SharedBackend(pub Arc<dyn CompletionBackend>);

impl Capabilities {
    /// Build the engine for one extension. `roots.private` is the base
    /// directory; each extension gets its own subdirectory inside it
    /// (capability catalog: `private` is per-extension).
    pub fn new(
        name: impl Into<String>,
        grants: CapabilityGrants,
        roots: ScopeRoots,
        prompt: Arc<Mutex<dyn PermissionPrompt>>,
        store: Arc<Mutex<GrantStore>>,
        project: PathBuf,
        proposals: Option<Proposals>,
    ) -> Capabilities {
        let name = name.into();
        let mut roots = roots;
        roots.private = roots.private.join(&name);
        // The per-extension private directory is the one scope the state-
        // directory exclusion sanctions; create it up front so the first
        // read resolves against a real root rather than a dangling path.
        let _ = std::fs::create_dir_all(&roots.private);
        let pins: Arc<Mutex<HashMap<String, Vec<SocketAddr>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_webpki_roots()
            .https_or_http()
            .enable_http1()
            .wrap_connector(proxied_stack(&pins));
        Capabilities {
            name,
            grants,
            roots,
            prompt,
            store,
            project,
            proposals,
            completion: Arc::new(Mutex::new(None)),
            denials: Arc::new(Mutex::new(Vec::new())),
            oauth_opened: Arc::new(Mutex::new(Vec::new())),
            oauth_begun: Arc::new(Mutex::new(Vec::new())),
            browser_opener: Arc::new(Mutex::new(None)),
            oauth_flow_hosts: Arc::new(Mutex::new(Vec::new())),
            oauth_timeout: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cancelled_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            cancelled_notify: Arc::new(tokio::sync::Notify::new()),
            handles: Arc::new(Mutex::new(HandleTable::default())),
            last_drain: Arc::new(Mutex::new(None)),
            client: Client::builder(hyper_util::rt::TokioExecutor::new()).build(https),
            pins,
            flows: Arc::new(Mutex::new(HashMap::new())),
            next_flow: std::sync::atomic::AtomicU32::new(1),
            resources: ResourceSource::None,
            turns: Arc::new(Mutex::new(None)),
            freshness: Arc::new(crate::freshness::FileFreshnessTracker::new(false)),
        }
    }

    /// Share the session's freshness record (gh #628).
    ///
    /// Called by the extension host's `load`, which the front end gives the
    /// tracker of the session it is driving: the built-in tools and every
    /// extension-backed writer must consult **one** table, or a read through one
    /// is invisible to a write through the other - the defect this replaces.
    pub fn set_freshness(&mut self, freshness: Arc<crate::freshness::FileFreshnessTracker>) {
        self.freshness = freshness;
    }

    /// This engine's freshness record (the extension host reads it in tests).
    pub fn freshness(&self) -> Arc<crate::freshness::FileFreshnessTracker> {
        self.freshness.clone()
    }

    /// The field [`Self::freshness`] exposes, for the `fs` half of this module
    /// (a method of the same name would shadow it there).
    pub(crate) fn inner_freshness(&self) -> Arc<crate::freshness::FileFreshnessTracker> {
        self.freshness.clone()
    }

    /// Drive a future to completion from a host call. Capability calls
    /// run on a blocking thread (or a plain thread outside any runtime),
    /// never inside a runtime poll, so the ambient-handle path is always
    /// legal there (ADR-0014's blocking-region rule). Outside any runtime,
    /// one process-long shared runtime drives the call: a live HTTP
    /// connection's background task must outlive the call that opened it,
    /// or a streaming body reader finds the connection dead on its second
    /// read (which is exactly what a throwaway runtime per call did).
    ///
    /// # Three caller shapes, and the one that used to panic (gh #476)
    ///
    /// To be precise about `block_on` on an ambient handle: it is legal from a
    /// **worker** thread and from a **`block_on` frame**, and it panics from
    /// inside a **poll**. `Handle::try_current()` succeeds in all three, so the
    /// old code could not tell them apart; it documented the gap as an assumption
    /// ("callers already inside an async poll would panic") rather than checking
    /// it, and a TUI callback broke the assumption: `/mcp` → Sign in ran inside
    /// `main`'s `Runtime::block_on` poll and killed the session.
    ///
    /// `block_in_place` closes the poll case on a **multi-threaded** runtime: it
    /// re-enters a blocking region (tokio's own documented pairing), works from a
    /// poll *and* a worker thread, and - the part that matters - stays on the
    /// **ambient** runtime, so a connection's background task is not orphaned.
    ///
    /// It cannot be used unconditionally, though: `block_in_place` **panics** on a
    /// current-thread runtime, where the old plain `block_on` is exactly right
    /// (that runtime's only thread is running the frame, so a nested `block_on`
    /// is not a poll). `tui/runner.rs` drives each turn on one of those, so both
    /// branches are live paths - which is why the flavour is checked rather than
    /// guessed.
    #[allow(clippy::expect_used)] // startup-fatal: a capability runtime that cannot start leaves no host calls runnable.
    pub(super) fn drive<F: std::future::Future>(future: F) -> F::Output {
        match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| handle.block_on(future))
            }
            Ok(handle) => handle.block_on(future),
            Err(_) => SHARED_RUNTIME
                .get_or_init(|| {
                    tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(1)
                        .enable_all()
                        .build()
                        .expect("capability runtime")
                })
                .handle()
                .block_on(future),
        }
    }

    /// Drive a future, but return as soon as this extension is cancelled
    /// instead of waiting it out (NFR-21 for `net` waits: a hung request
    /// must return within the polling window). The future is dropped on
    /// cancellation, which aborts the in-flight request.
    pub(super) fn drive_cancellable<F: std::future::Future>(
        &self,
        future: F,
    ) -> Result<F::Output, CapabilityError> {
        // Gh #627: **the cancel that matters is the one that lands while this
        // wait runs.** The generation is read here, before the future is polled,
        // so a cancel from an earlier call (a turn the user already stopped) does
        // not cancel a request that starts afterwards. The condition reads the
        // time the *extension* is cancelled, not the call site - and the latch
        // (`self.cancelled`) is left alone for the native pollers.
        let generation = self.cancelled_generation.clone();
        let seen = generation.load(std::sync::atomic::Ordering::SeqCst);
        let notify = self.cancelled_notify.clone();
        Self::drive(async move {
            tokio::select! {
                biased;
                () = wait_cancelled_since(&generation, &notify, seen) => {
                    Err(CapabilityError::Io("request cancelled by the user".into()))
                }
                output = future => Ok(output),
            }
        })
    }

    /// Drive one future through the engine's cancellation rule (gh #627).
    ///
    /// A thin public door onto `drive_cancellable`, which is crate-private: the
    /// rule ("a wait is ended by a cancel that lands while it waits") is about the
    /// engine, and the row that pins it lives outside this crate.
    pub fn drive_cancellable_probe<F: std::future::Future>(
        &self,
        future: F,
    ) -> Result<F::Output, CapabilityError> {
        self.drive_cancellable(future)
    }

    /// The extension's identity.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Every recorded refusal (FR-EXT-9's data).
    pub fn denials(&self) -> Vec<Denial> {
        lock(&self.denials).clone()
    }

    /// Attach the backend behind the `completion` capability (the host
    /// routes to the active provider; ADR-0008's star topology).
    pub fn set_completion(&self, backend: Arc<dyn CompletionBackend>) {
        *lock(&self.completion) = Some(backend);
    }

    /// Install the turn's nested-completion backend where none is
    /// installed (#49): tool guests complete through it, and the turn
    /// drains per-call and per-turn usage from it. Handles with their
    /// own backend (compaction) keep it; the install is a no-op for
    /// them. Takes the type-free carrier because the dispatch trait
    /// cannot name the backend type; anything else is ignored.
    pub fn install_completion_backend(&self, shared: &SharedBackend) {
        let mut slot = lock(&self.completion);
        if slot.is_none() {
            *slot = Some(shared.0.clone());
        }
    }

    /// Ask the host for one response (capability catalog `completion`).
    /// Undeclared means permission-denied and recorded (FR-PERM-3);
    /// declared without a backend means there is no provider to ask.
    pub fn complete(
        &self,
        messages: Vec<lca_protocol::ChatMessage>,
    ) -> Result<(String, lca_protocol::Usage), CapabilityError> {
        if !self.grants.completion {
            return Err(self.refused(
                "completion",
                &self.name,
                CapabilityError::NotGranted(
                    "the manifest does not declare the completion capability".to_string(),
                ),
            ));
        }
        let backend = {
            let slot = lock(&self.completion);
            slot.clone()
        };
        let Some(backend) = backend else {
            return Err(self.refused(
                "completion",
                &self.name,
                CapabilityError::Invalid("no active provider is available".to_string()),
            ));
        };
        backend.complete(&messages).map_err(|detail| {
            let err = CapabilityError::Io(format!("completion failed: {detail}"));
            self.record("completion", &self.name, &err.to_string());
            err
        })
    }

    /// Install the session-turn feed (gh #354, ADR-0052): the host owns the
    /// store and installs one source per session; the import answers through it.
    pub fn set_turn_source(&self, source: Arc<dyn TurnSource>) {
        *lock(&self.turns) = Some(source);
    }

    /// The session's most recent display turns (gh #354, ADR-0052), clamped to
    /// what the host allows a guest to pull.
    ///
    /// `max_turns` is a request: it is clamped to [`MAX_TURNS`], and each
    /// message's text is clamped to [`MAX_TURN_TEXT`] head-and-tail with a
    /// marker naming the bytes that went. Both clamps live here, at the trust
    /// boundary, so no source - in-tree or installed by a future host - can hand
    /// a guest an unbounded document. No source installed answers empty: a host
    /// with no session has nothing to hand off, which is a fact, not a refusal.
    pub fn recent_turns(&self, max_turns: u32) -> Vec<TurnMessage> {
        let max_turns = max_turns.min(MAX_TURNS) as usize;
        if max_turns == 0 {
            return Vec::new();
        }
        let source = lock(&self.turns).clone();
        let Some(source) = source else {
            return Vec::new();
        };
        // A source is asked for `max_turns` and then **held to it**: the ceiling
        // is the host's promise, so an in-tree source that over-answers (a bug)
        // or a future host's source that ignores the argument cannot widen it.
        let mut turns: Vec<Vec<TurnMessage>> = source.recent_turns(max_turns);
        let keep_from = turns.len().saturating_sub(max_turns);
        turns.drain(..keep_from);
        let turns: Vec<Vec<TurnMessage>> = turns
            .into_iter()
            .map(|turn| {
                turn.into_iter()
                    .map(|mut message| {
                        message.text = clamp_turn_text(&message.text, MAX_TURN_TEXT);
                        message
                    })
                    .collect()
            })
            .collect();
        // Spend the byte budget from the newest end and keep **whole** turns, so
        // the answer never opens with a tool result whose question was cut away.
        let mut kept: Vec<Vec<TurnMessage>> = Vec::new();
        let mut total = 0usize;
        for mut turn in turns.into_iter().rev() {
            let size: usize = turn.iter().map(|message| message.text.len()).sum();
            if total + size > MAX_FEED_TEXT {
                if kept.is_empty() {
                    // The newest turn alone is over budget: keep the newest
                    // messages of it that fit, so the feed still ends where the
                    // conversation did rather than returning nothing.
                    let mut partial: Vec<TurnMessage> = Vec::new();
                    let mut part = 0usize;
                    for message in turn.drain(..).rev() {
                        if !partial.is_empty() && part + message.text.len() > MAX_FEED_TEXT {
                            break;
                        }
                        part += message.text.len();
                        partial.push(message);
                    }
                    partial.reverse();
                    kept.push(partial);
                }
                break;
            }
            total += size;
            kept.push(turn);
        }
        kept.reverse();
        kept.into_iter().flatten().collect()
    }

    /// The grant store this engine reads ad hoc grants from, shared so
    /// the consent flow that attaches one mid-session writes to the
    /// same instance the next request consults (FR-PERM-18).
    pub fn grant_store(&self) -> Arc<Mutex<lca_permissions::GrantStore>> {
        self.store.clone()
    }

    /// The ad hoc hosts for this session: the manifest's own plus
    /// whatever the user has attached in the grant store for this
    /// project (FR-PERM-18: an attachment during a session is honored
    /// for subsequent calls without a restart). ponytail: parsed per
    /// request; the set is tiny, cache it if a hot loop ever notices.
    pub(super) fn live_adhoc_net(&self) -> Vec<lca_permissions::NetPattern> {
        let mut patterns = self.grants.adhoc_net.clone();
        let stored = lock(&self.store).net_patterns(&self.project);
        for pattern in stored {
            if let Ok(parsed) = lca_permissions::parse_net_pattern(&pattern)
                && !patterns.contains(&parsed)
            {
                patterns.push(parsed);
            }
        }
        patterns
    }

    /// Remember the addresses checked for `host`, so the HTTP client's
    /// resolver returns exactly these on connect instead of resolving again
    /// (the TOCTOU the rebinding check otherwise has). Ports are filled in by
    /// the connector from the request URI.
    pub(super) fn pin(&self, host: &str, addrs: &[IpAddr]) {
        let entries: Vec<SocketAddr> = addrs.iter().map(|ip| SocketAddr::new(*ip, 0)).collect();
        self.pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(host.to_ascii_lowercase(), entries);
    }

    /// Note a `ui` ask for a region the manifest never declared
    /// (FR-EXT-9's journal; the render export itself is never called,
    /// capability catalog `ui`).
    pub fn note_ui_denial(&self, region: &str) {
        self.record("ui", region, "the manifest does not declare this region");
    }

    /// Every URL this extension asked the host to open, in order: how
    /// a test (or an audit) sees the authorization URL a login built.
    pub fn oauth_opened(&self) -> Vec<String> {
        lock(&self.oauth_opened).clone()
    }

    /// Redirect URLs `oauth_begin` bound, oldest first.
    pub fn oauth_begun(&self) -> Vec<String> {
        lock(&self.oauth_begun).clone()
    }

    /// Set how long a loopback flow waits for its callback.
    ///
    /// The grant's own value is the default (the manifest's 300 seconds);
    /// a caller with an explicit budget - `lca mcp login --timeout` - says so
    /// here rather than the flow silently ignoring the flag it accepted
    /// (gh #418 Phase F).
    pub fn oauth_set_timeout(&self, seconds: u64) {
        lock(&self.oauth_timeout).replace(seconds);
    }

    /// Replace the browser launcher `oauth_open` uses (tests record the
    /// URL instead of opening one); `None` restores the platform default.
    pub fn set_browser_opener(&self, opener: Option<BrowserOpener>) {
        *lock(&self.browser_opener) = opener;
    }

    /// Signal that this extension's in-flight work is cancelled. Blocking
    /// host waits poll this so a cancelled turn returns within the NFR-21
    /// window instead of waiting out their window. Called from the host's
    /// interrupt path (a WASM epoch bump cannot reach a blocked host call).
    pub fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // Gh #627: the generation is what a *wait* is cancelled by; the flag
        // stays for the native callers that poll `is_cancelled`.
        self.cancelled_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // Wake a `net` wait blocked on the notify (the flag alone is
        // polled only by waits that slice their own timeouts). `notify_one`
        // stores a permit when no waiter is registered yet, so a cancel
        // that lands just before the wait registers is not lost.
        self.cancelled_notify.notify_one();
    }

    /// The cancellation generation (gh #627): bumped by every `cancel()`, read
    /// by a wait that wants to know whether a cancel landed *after* it started.
    pub fn cancel_generation(&self) -> u64 {
        self.cancelled_generation
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether [`Capabilities::cancel`] fired for the current work.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Clear the cancellation a finished turn left behind: a new turn
    /// starts clean, so this turn's blocking waits and the host's store
    /// deadline see this turn's state only (FR-CONC-1, the turn
    /// boundary that `Dispatch::turn_started` calls).
    pub fn reset_cancellation(&self) {
        self.cancelled
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// How many attempts were refused (FR-EXT-9).
    pub fn denial_count(&self) -> usize {
        lock(&self.denials).len()
    }

    pub(super) fn record(&self, capability: &str, parameter: &str, reason: &str) {
        lock(&self.denials).push(Denial {
            capability: capability.to_string(),
            parameter: parameter.to_string(),
            reason: reason.to_string(),
        });
        // FR-EXT-9: `lca ext info` counts these when nothing from this
        // session is running, so each one also lands in the extension's
        // journal - the same path lca-registry::InstallTree::denials_path
        // reads. Best effort: a denial that cannot be journaled is still
        // recorded in memory and still refused.
        let path = self
            .roots
            .state_dir
            .join("extensions")
            .join(&self.name)
            .join("denials.jsonl");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_millis() as u64)
            .unwrap_or(0);
        // Built with serde, not string concatenation: a guest-supplied path or
        // host can contain quotes, backslashes, or newlines, and this journal is
        // counted line by line by `ext info`.
        let line = format!(
            "{}\n",
            serde_json::json!({
                "capability": capability,
                "parameter": parameter,
                "reason": reason,
                "ts": now,
            })
        );
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            use std::io::Write as _;
            let _ = file.write_all(line.as_bytes());
        }
    }

    /// The `tools` gate (gh #77): one tool calling another needs the
    /// manifest grant; undeclared means refused and recorded
    /// (FR-PERM-3), like every other capability.
    pub fn check_tools(&self) -> Result<(), CapabilityError> {
        if self.grants.tools {
            Ok(())
        } else {
            Err(self.undeclared("tools"))
        }
    }

    pub(super) fn undeclared(&self, capability: &str) -> CapabilityError {
        let err = CapabilityError::NotGranted(format!(
            "the manifest does not declare the {capability} capability"
        ));
        self.record(capability, capability, &err.to_string());
        err
    }

    pub(super) fn refused(
        &self,
        capability: &str,
        parameter: &str,
        err: CapabilityError,
    ) -> CapabilityError {
        self.record(capability, parameter, &err.to_string());
        err
    }

    fn resolve(&self, scope: &str, path: &str, write: bool) -> Result<PathBuf, CapabilityError> {
        self.roots
            .resolve(&self.grants.fs, scope, path, write)
            .map_err(|violation| {
                let err = CapabilityError::from(violation.clone());
                self.record("fs", &format!("{scope}:{path}"), &violation.to_string());
                err
            })
    }

    // ------------------------------------------------------------------
    // process
    // ------------------------------------------------------------------

    /// Spawn a program (argv, no shell) in a granted scope, through the
    /// same prompt and grant store the model's commands use.
    pub fn process_spawn(
        &self,
        program: &str,
        args: &[String],
        cwd_scope: &str,
    ) -> Result<u32, CapabilityError> {
        self.process_spawn_in(
            program,
            args,
            cwd_scope,
            None,
            &std::collections::BTreeMap::new(),
        )
    }

    /// [`Capabilities::process_spawn`] with a directory *path* inside a
    /// scope and extra environment variables.
    ///
    /// `cwd` is resolved through the named scope, so `..`, an absolute path,
    /// and a symlink are refused exactly as any other guest path is - a
    /// config file naming `"cwd": "../../etc"` cannot aim the child outside
    /// the workspace (gh #418 Phase C#C1). `None` means the scope's own root.
    /// `env` is overlaid on the inherited environment, never substituted for
    /// it.
    pub fn process_spawn_in(
        &self,
        program: &str,
        args: &[String],
        cwd_scope: &str,
        cwd: Option<&str>,
        env: &std::collections::BTreeMap<String, String>,
    ) -> Result<u32, CapabilityError> {
        if !self.grants.process {
            return Err(self.undeclared("process"));
        }
        let dir = match cwd.filter(|cwd| !cwd.is_empty()) {
            Some(cwd) => self.resolve(cwd_scope, cwd, false),
            None => self.scope_dir(cwd_scope),
        }
        .inspect_err(|err| {
            self.record(
                "process",
                &format!("{program} (in {cwd_scope})"),
                &err.to_string(),
            );
        })?;
        let display = format!("{program} {}", args.join(" "));
        let action = Action::Shell {
            command: display.clone(),
            cwd: dir.clone(),
        };
        let decision = {
            // Gh #627: **a prompt on the loop thread is refused, not waited on.**
            // The interface dispatches `render`/interaction/command calls on its
            // own thread; a modal opened from there waits for the loop that is
            // waiting for the guest. The `ui-dialogs` import has had this gate
            // since gh #124; the permission prompt reaches the same thread
            // through this call, so it passes the same predicate.
            if crate::dialogs::dialogs_forbidden() {
                return Err(self.refused(
                    "process",
                    &display,
                    CapabilityError::Permission(crate::dialogs::LOOP_THREAD_DENIAL.to_string()),
                ));
            }
            // Gh #630: the prompt's own lock keeps one modal on screen; the
            // grant store is taken and released by `authorize` itself, so a
            // human answer never blocks another thread's read of it.
            let mut prompt = lock(&self.prompt);
            authorize(
                &self.store,
                &self.project,
                &action,
                self.proposals.as_ref(),
                &mut *prompt,
                None,
            )
        };
        match decision {
            Ok(outcome) if outcome.allowed => {}
            Ok(_) => {
                return Err(self.refused(
                    "process",
                    &display,
                    CapabilityError::Permission(format!("the user declined {display}")),
                ));
            }
            Err(err) => {
                return Err(self.refused(
                    "process",
                    &display,
                    CapabilityError::Io(err.to_string()),
                ));
            }
        }
        let child =
            crate::process::spawn_direct_with_env(program, args, &dir, env).map_err(|err| {
                let err = CapabilityError::from(err);
                self.record("process", &display, &err.to_string());
                err
            })?;
        let mut table = lock(&self.handles);
        let id = table.next;
        table.next += 1;
        table.entries.insert(
            id,
            HandleEntry::Process {
                child,
                stdout: None,
                stderr: None,
                stdin: None,
            },
        );
        Ok(id)
    }

    /// Wait for the child; returns its exit code and releases the handle.
    ///
    /// The entry is removed *before* the blocking wait, which does two
    /// things (gh #318): a normally-exiting child no longer leaks a
    /// `HandleEntry` for the rest of the session, and the `handles` mutex is
    /// not held across `wait()`, so waiting on a slow child cannot stall
    /// every other handle operation.
    ///
    /// A wrong-type handle is refused *without* being removed - asking the
    /// process API about a PTY must not destroy the PTY.
    pub fn process_wait(&self, handle: u32) -> Result<i32, CapabilityError> {
        let mut child = self.take_process(handle)?;
        Ok(child.wait()?)
    }

    /// Remove a process entry from the handle table, refusing without
    /// removing when the handle is unknown or another type (gh #318).
    fn take_process(&self, handle: u32) -> Result<crate::process::TreeChild, CapabilityError> {
        let mut table = lock(&self.handles);
        match table.entries.get(&handle) {
            None => Err(CapabilityError::NotFound(format!(
                "unknown handle {handle}"
            ))),
            Some(HandleEntry::Process { .. }) => match table.entries.remove(&handle) {
                Some(HandleEntry::Process { child, .. }) => Ok(child),
                // Unreachable: the check above ran under the same lock.
                _ => Err(CapabilityError::NotFound(format!(
                    "unknown handle {handle}"
                ))),
            },
            Some(_) => Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a process"
            ))),
        }
    }

    /// Remove a PTY entry from the handle table, same rule as
    /// [`Capabilities::take_process`] (gh #318).
    fn take_pty(&self, handle: u32) -> Result<crate::pty::PtyChild, CapabilityError> {
        let mut table = lock(&self.handles);
        match table.entries.get(&handle) {
            None => Err(CapabilityError::NotFound(format!(
                "unknown handle {handle}"
            ))),
            Some(HandleEntry::Pty(_)) => match table.entries.remove(&handle) {
                Some(HandleEntry::Pty(pty)) => Ok(pty),
                // Unreachable: the check above ran under the same lock.
                _ => Err(CapabilityError::NotFound(format!(
                    "unknown handle {handle}"
                ))),
            },
            Some(_) => Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a pty"
            ))),
        }
    }

    /// Kill the child's whole tree and release the handle.
    pub fn process_kill(&self, handle: u32) -> Result<(), CapabilityError> {
        let mut table = lock(&self.handles);
        match table.entries.remove(&handle) {
            Some(HandleEntry::Process { mut child, .. }) => {
                child.kill_tree();
                Ok(())
            }
            Some(_) => Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a process"
            ))),
            None => Err(CapabilityError::NotFound(format!(
                "unknown handle {handle}"
            ))),
        }
    }

    // ------------------------------------------------------------------
    // pty
    // ------------------------------------------------------------------

    /// Spawn a program attached to a new pseudo-terminal (ADR-0016).
    pub fn pty_spawn(
        &self,
        program: &str,
        args: &[String],
        cwd_scope: &str,
        rows: u16,
        cols: u16,
    ) -> Result<u32, CapabilityError> {
        if !self.grants.pty {
            return Err(self.undeclared("pty"));
        }
        if rows == 0 || cols == 0 {
            return Err(CapabilityError::Invalid(
                "terminal dimensions must be non-zero".to_string(),
            ));
        }
        let dir = self.scope_dir(cwd_scope).inspect_err(|err| {
            self.record(
                "pty",
                &format!("{program} (in {cwd_scope})"),
                &err.to_string(),
            );
        })?;
        let display = format!("{program} {}", args.join(" "));
        let action = Action::Shell {
            command: display.clone(),
            cwd: dir.clone(),
        };
        let decision = {
            // Gh #627: **a prompt on the loop thread is refused, not waited on.**
            // The interface dispatches `render`/interaction/command calls on its
            // own thread; a modal opened from there waits for the loop that is
            // waiting for the guest. The `ui-dialogs` import has had this gate
            // since gh #124; the permission prompt reaches the same thread
            // through this call, so it passes the same predicate.
            if crate::dialogs::dialogs_forbidden() {
                return Err(self.refused(
                    "pty",
                    &display,
                    CapabilityError::Permission(crate::dialogs::LOOP_THREAD_DENIAL.to_string()),
                ));
            }
            // Gh #630: the prompt's own lock keeps one modal on screen; the
            // grant store is taken and released by `authorize` itself, so a
            // human answer never blocks another thread's read of it.
            let mut prompt = lock(&self.prompt);
            authorize(
                &self.store,
                &self.project,
                &action,
                self.proposals.as_ref(),
                &mut *prompt,
                None,
            )
        };
        match decision {
            Ok(outcome) if outcome.allowed => {}
            Ok(_) => {
                return Err(self.refused(
                    "pty",
                    &display,
                    CapabilityError::Permission(format!("the user declined {display}")),
                ));
            }
            Err(err) => {
                return Err(self.refused("pty", &display, CapabilityError::Io(err.to_string())));
            }
        }
        let child =
            crate::pty::PtyChild::spawn(program, args, &dir, rows, cols, &[]).map_err(|err| {
                let err = CapabilityError::from(err);
                self.record("pty", &display, &err.to_string());
                err
            })?;
        let mut table = lock(&self.handles);
        let id = table.next;
        table.next += 1;
        table.entries.insert(id, HandleEntry::Pty(child));
        Ok(id)
    }

    /// Read up to `max` terminal bytes; `None` when the session ended.
    ///
    /// Gh #606: when a `None` rests on the drain window rather than on the kernel
    /// naming the end, the conclusion is logged (`lca.host.log`, `pty.drain`) so a
    /// sixth macOS firing of the conformance row names the attempt and byte counts
    /// instead of repeating its empty payload. **The answer itself is unchanged**: the
    /// ABI return is `option<list<u8>>`.
    pub fn pty_read(&self, handle: u32, max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        let mut table = lock(&self.handles);
        let entry = table
            .entries
            .get_mut(&handle)
            .ok_or_else(|| CapabilityError::NotFound(format!("unknown handle {handle}")))?;
        let HandleEntry::Pty(pty) = entry else {
            return Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a pty"
            )));
        };
        let answer = pty.read(max)?;
        #[cfg(unix)]
        if answer.is_none()
            && let Some(diagnostic) = pty.drain_diagnostic()
        {
            lca_debug::core::event(
                "pty.drain",
                &format!("pty_read handle={handle} {}", diagnostic.describe()),
            );
            // Kept on a per-engine cell so a test row (and, in a real session,
            // `lca.host.log`) can quote it: `pty.read`'s answer carries bytes only.
            *lock(&self.last_drain) = Some(diagnostic);
        }
        Ok(answer)
    }

    /// The last `pty.read` drain conclusion, for the host's log and for rows (gh #606).
    ///
    /// `None` until an `None`-answer rested on a drain window. One slot, not a per-handle
    /// map: the diagnostic exists to explain a firing, and a session opening two ptys
    /// still reports one shape at a time.
    pub fn last_drain(&self) -> Option<crate::pty::DrainDiagnostic> {
        *lock(&self.last_drain)
    }

    /// Forward keystrokes to the program.
    pub fn pty_write(&self, handle: u32, bytes: &[u8]) -> Result<u64, CapabilityError> {
        let mut table = lock(&self.handles);
        let entry = table
            .entries
            .get_mut(&handle)
            .ok_or_else(|| CapabilityError::NotFound(format!("unknown handle {handle}")))?;
        let HandleEntry::Pty(pty) = entry else {
            return Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a pty"
            )));
        };
        Ok(pty.write(bytes)?)
    }

    /// Resize the terminal.
    pub fn pty_resize(&self, handle: u32, rows: u16, cols: u16) -> Result<(), CapabilityError> {
        let mut table = lock(&self.handles);
        let entry = table
            .entries
            .get_mut(&handle)
            .ok_or_else(|| CapabilityError::NotFound(format!("unknown handle {handle}")))?;
        let HandleEntry::Pty(pty) = entry else {
            return Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a pty"
            )));
        };
        Ok(pty.resize(rows, cols)?)
    }

    /// Wait for the program; returns its exit code and releases the handle.
    ///
    /// Same rule as [`Capabilities::process_wait`] (gh #318): the entry is
    /// removed before the blocking wait, so a normally-exiting PTY does not
    /// leak the entry or its master fd, and a wrong-type handle is refused
    /// without being consumed.
    pub fn pty_wait(&self, handle: u32) -> Result<i32, CapabilityError> {
        let mut pty = self.take_pty(handle)?;
        Ok(pty.wait()?)
    }

    /// End the session and release the handle.
    pub fn pty_kill(&self, handle: u32) -> Result<(), CapabilityError> {
        let mut table = lock(&self.handles);
        match table.entries.remove(&handle) {
            Some(HandleEntry::Pty(mut pty)) => {
                pty.kill();
                Ok(())
            }
            Some(_) => Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a pty"
            ))),
            None => Err(CapabilityError::NotFound(format!(
                "unknown handle {handle}"
            ))),
        }
    }
}
