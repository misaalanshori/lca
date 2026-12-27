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
    Action, GrantStore, PermissionPrompt, Proposals, ScopeRoots, authorize, authorize_until,
    is_local_address, normalize_ip,
};
use lca_protocol::CapabilityError;
use tower_service::Service;

// Gh #629: the cancellation rule (gh #627's generation/notify), split out for
// gate 11's ceiling when this file reached it.
mod cancel;
mod child;
mod errors;
// gh #570: the vocabulary and free helpers, split for the ceiling.
mod fs;
#[cfg(test)]
mod handle_tests;
mod model;
mod net;
mod oauth_page;
#[cfg(test)]
mod pinned_tests;
mod process_io;
mod proxy;
#[cfg(test)]
mod query_tests;
mod screen;
/// The inbound HTTP listener (gh #363, ADR-0049). Public because the host
/// builds the namespace list and the session lifecycle owns the `Listener`.
pub mod serve_http;
#[cfg(test)]
mod serve_http_tests;
pub use screen::{
    MAX_KEY_BYTES, MAX_SCREEN_LINE_BYTES, MAX_SCREEN_ROWS, MAX_SCREEN_TOTAL_BYTES, ScreenSnapshot,
    ScreenSource, SharedScreen,
};
mod store;
mod tls;
mod traits;
#[cfg(test)]
mod turn_feed_tests;
#[cfg(test)]
#[path = "ui_state_tests.rs"]
mod ui_state_tests;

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
    BrowserOpener, CapabilityGrants, Denial, FlowId, MAX_FEED_TEXT, MAX_OAUTH_FLOW_HOSTS,
    MAX_TURN_TEXT, MAX_TURNS, RESOURCE_FILE_MAX_BYTES, RESOURCE_PACKAGE_MAX_BYTES,
    RESOURCE_READ_MAX_BYTES, ResourceSource, STATE_TOTAL_MAX_BYTES, STATE_VALUE_MAX_BYTES,
    SessionControlSource, SessionInfo, SharedSessionControl, SharedTurns, SharedUiState,
    TurnIdentity, TurnMessage, TurnSource, UiStateSource, default_user_agent,
};
pub(crate) use model::{
    clamp_turn_text, collect_resources, lock, resolve_addrs, resource_relative, resource_under,
};
pub use net::OAuthHostScope;

type HttpClient = Client<hyper_rustls::HttpsConnector<proxy::ProxyTcp>, Full<hyper::body::Bytes>>;

/// A test-only hostname resolver (gh #771/#777's `set_test_resolver`).
type TestResolver = Arc<dyn Fn(&str, u16) -> Result<Vec<IpAddr>, String> + Send + Sync>;

/// A resolver that returns the address [`Capabilities::net_request`] already
/// checked for a hostname, so hyper cannot re-resolve to a different address
/// between the rebinding check and the connect (FR-PERM-13, ADR-0011). A name
/// with no pin (an IP literal, an ad-hoc local name) falls through to the
/// system resolver.
#[derive(Clone)]
struct PinnedResolver {
    inner: GaiResolver,
    pins: Arc<Mutex<HashMap<String, PinnedAddress>>>,
}

/// One host's checked addresses and when the check was made (gh #629 §3).
///
/// The addresses are what the capability's rebinding/range check saw; the
/// resolver returns exactly them for [`PIN_TTL`] so the connect cannot be
/// re-resolved behind that check. After the TTL the resolver **refuses** the
/// stale pin instead of resolving on its own: a fresh resolution has no grant
/// check attached to it, so silently connecting to whatever DNS now answers
/// would be the TOCTOU the pin exists to close. The next capability request
/// re-resolves and re-checks the host, then overwrites the pin - which is how a
/// provider that moved behind its CDN recovers without a restart.
#[derive(Clone)]
pub(super) struct PinnedAddress {
    pub(super) addrs: Vec<SocketAddr>,
    pub(super) at: std::time::Instant,
}

impl PinnedAddress {
    pub(super) fn fresh(addrs: Vec<SocketAddr>) -> PinnedAddress {
        PinnedAddress {
            addrs,
            at: std::time::Instant::now(),
        }
    }
}

/// How long a checked address may be used without a fresh capability check
/// (gh #629 §3). Five minutes: longer than a provider's usual DNS TTL turnover
/// and shorter than a session, and a normal request re-pins long before it.
pub(super) const PIN_TTL: std::time::Duration = std::time::Duration::from_secs(300);

impl Service<Name> for PinnedResolver {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, name: Name) -> Self::Future {
        let host = name.as_str().to_ascii_lowercase();
        let pinned = self
            .pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&host)
            .cloned();
        if let Some(pin) = pinned {
            if pin.at.elapsed() <= PIN_TTL {
                return Box::pin(async move { Ok(pin.addrs.into_iter()) });
            }
            // Deliberately no fall-through to `inner`: this host was pinned
            // because its addresses were checked, and a resolver-level
            // re-resolution would bypass that check.
            let message = format!(
                "the checked address for `{host}` expired after {}s; the request was refused \
                 rather than re-resolved without its grant check - retry it",
                PIN_TTL.as_secs()
            );
            return Box::pin(async move { Err(std::io::Error::other(message)) });
        }
        let future = self.inner.call(name);
        Box::pin(async move {
            let addrs = future.await?;
            Ok(addrs.collect::<Vec<_>>().into_iter())
        })
    }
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

enum HandleEntry {
    Response {
        status: u16,
        headers: Vec<(String, String)>,
        body: ResponseBody,
        /// The call that created this handle (gh #629 §3). A guest that traps while
        /// holding it leaves nothing behind: the host releases the trapped call's
        /// handles, and only those. `0` is the engine's own lifetime (a native
        /// caller, or a host-side use), released only when the engine drops.
        owner: u64,
    },
    Process {
        child: crate::process::TreeChild,
        stdout: Option<std::process::ChildStdout>,
        stderr: Option<std::process::ChildStderr>,
        stdin: Option<std::process::ChildStdin>,
        /// A wait is polling this entry right now (gh #629 §2).
        ///
        /// The child **stays here** while it is waited on. Before this, the wait
        /// removed the entry and then blocked: a wait that was cancelled left a
        /// live child with no handle, so `kill` answered "unknown handle" for a
        /// process nobody could stop, and the handle table could not tell a live
        /// child from a reaped one. At most one waiter, so a second is refused by
        /// name instead of racing the first for the same exit status.
        waiting: bool,
        /// The call that created this child (gh #629 §3), as on `Response`.
        owner: u64,
    },
    Pty {
        pty: crate::pty::PtyChild,
        /// The same claim as `Process::waiting`, for the same reason.
        waiting: bool,
        /// The call that created this session (gh #629 §3), as above.
        owner: u64,
    },
}

impl HandleEntry {
    /// The call that created this handle (gh #629 §3).
    fn owner(&self) -> u64 {
        match self {
            HandleEntry::Response { owner, .. }
            | HandleEntry::Process { owner, .. }
            | HandleEntry::Pty { owner, .. } => *owner,
        }
    }

    /// Whether a wait currently polls this entry.
    fn waiting(&self) -> bool {
        match self {
            HandleEntry::Process { waiting, .. } | HandleEntry::Pty { waiting, .. } => *waiting,
            HandleEntry::Response { .. } => false,
        }
    }

    fn set_waiting(&mut self, value: bool) {
        match self {
            HandleEntry::Process { waiting, .. } | HandleEntry::Pty { waiting, .. } => {
                *waiting = value
            }
            HandleEntry::Response { .. } => {}
        }
    }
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

impl HandleTable {
    /// Allocate a **vacant** id, wrapping without panicking (gh #629 §3).
    ///
    /// The old `next += 1` panicked in debug and wrapped in release at
    /// `u32::MAX`; a wrapped id could name a live entry, so `process_kill` or
    /// `net_read_body` would act on somebody else's handle. This probes at most
    /// one full cycle's worth of ids (bounded by the entry count, since a table
    /// with more holes than that always finds one), never returns a live id, and
    /// refuses with a named error when every candidate is taken instead of
    /// reusing one.
    fn allocate(&mut self) -> Result<u32, CapabilityError> {
        for _ in 0..=self.entries.len() {
            let id = self.next;
            self.next = self.next.wrapping_add(1);
            if !self.entries.contains_key(&id) {
                return Ok(id);
            }
        }
        Err(CapabilityError::Io(
            "the handle table is full; close some handles".to_string(),
        ))
    }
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
    /// The hosts each **flow** may reach (gh #418 Phase D), keyed by that flow's
    /// id: discovered authorization/token endpoints that sit outside the static
    /// grant list. A flow's own set is attached when it starts and released when
    /// it ends, never persisted, and consulted only from
    /// [`Capabilities::oauth_flow_net_request`] - so ordinary traffic sees
    /// exactly the static grants, and one flow's discovery cannot widen another's
    /// reach (gh #632).
    flow_hosts: Arc<Mutex<std::collections::BTreeMap<FlowId, Vec<lca_permissions::NetPattern>>>>,
    /// A caller-supplied override for the loopback flow's callback window
    /// (gh #418 Phase F). `None` keeps the grant's value.
    oauth_timeout: Arc<Mutex<Option<u64>>>,
    /// A caller-supplied override for the response-header deadline (gh #629
    /// §1). `None` is `DEFAULT_HEADER_TIMEOUT`.
    http_header_timeout: Arc<Mutex<Option<std::time::Duration>>>,
    /// A caller-supplied override for one body-frame wait (gh #629 §1). `None`
    /// is `DEFAULT_BODY_READ_TIMEOUT`.
    body_read_timeout: Arc<Mutex<Option<std::time::Duration>>>,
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
    /// The call that owns handles created from now on (gh #629 §3). Set by the host
    /// at every call's `arm` and cleared at `checkin`; `0` is the engine's own
    /// lifetime. A guest that traps leaves live handles in the table - the store is
    /// dropped without a checkin - so the host releases this generation's handles
    /// instead of leaking them for the session.
    handle_owner: std::sync::atomic::AtomicU64,
    /// The last session's drain conclusion (gh #606's diagnostic).
    last_drain: Arc<Mutex<Option<crate::pty::DrainDiagnostic>>>,
    client: HttpClient,
    /// Addresses already checked for a hostname, consulted by
    /// [`PinnedResolver`] so the connect uses the checked address.
    pins: Arc<Mutex<HashMap<String, PinnedAddress>>>,
    flows: Arc<Mutex<HashMap<u32, net::OAuthFlow>>>,
    next_flow: std::sync::atomic::AtomicU32,
    /// The extension's read-only resource bag (ADR-0030, ADR-0032).
    resources: ResourceSource,
    /// The session's own turns, when the host has installed a feed (gh #354).
    /// Unlike every capability above this is **not** grant-gated: reading the
    /// session one is already inside is not an act that needs consent, so the
    /// only gate is the numeric one - [`MAX_TURNS`] and [`MAX_TURN_TEXT`].
    /// Empty until installed, which is honest for a host with no session.
    turns: Arc<Mutex<Option<Arc<dyn TurnSource>>>>,
    /// The session's branch-scoped UI state, when the host has installed a
    /// source (gh #407 §4.7): the `ui` world's `read-state`/`write-state`.
    ui_state: Arc<Mutex<Option<Arc<dyn UiStateSource>>>>,
    /// The session-control seam (gh #135): installed by the interface host
    /// over its live session, read by the session-control import.
    session_control: Arc<Mutex<Option<Arc<dyn SessionControlSource>>>>,
    /// The rendered-screen and key-injection seam (gh #168): installed by the
    /// interface host over the live loop, read by the `screen` import.
    screen: Arc<Mutex<Option<Arc<dyn ScreenSource>>>>,
    /// The session's file-freshness record (gh #628). A bare engine starts with
    /// its **own** tracker and the gate off (what an extension write did before
    /// the gate existed, gh #436); the host injects the session's instance with
    /// [`Self::set_freshness`], so `fs_read` and `fs_write` obey the same rule
    /// as the built-in `edit`.
    freshness: Arc<crate::freshness::FileFreshnessTracker>,
    /// A test-only hostname resolver (gh #771's `set_test_resolver`): `None`
    /// uses the platform lookup, `Some` replaces it for this engine.
    test_resolver: Arc<Mutex<Option<TestResolver>>>,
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
        let pins: Arc<Mutex<HashMap<String, PinnedAddress>>> = Arc::new(Mutex::new(HashMap::new()));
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
            flow_hosts: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
            oauth_timeout: Arc::new(Mutex::new(None)),
            http_header_timeout: Arc::new(Mutex::new(None)),
            body_read_timeout: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cancelled_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            cancelled_notify: Arc::new(tokio::sync::Notify::new()),
            handles: Arc::new(Mutex::new(HandleTable::default())),
            handle_owner: std::sync::atomic::AtomicU64::new(0),
            last_drain: Arc::new(Mutex::new(None)),
            client: Client::builder(hyper_util::rt::TokioExecutor::new()).build(https),
            pins,
            flows: Arc::new(Mutex::new(HashMap::new())),
            next_flow: std::sync::atomic::AtomicU32::new(1),
            resources: ResourceSource::None,
            turns: Arc::new(Mutex::new(None)),
            ui_state: Arc::new(Mutex::new(None)),
            session_control: Arc::new(Mutex::new(None)),
            screen: Arc::new(Mutex::new(None)),
            freshness: Arc::new(crate::freshness::FileFreshnessTracker::new(false)),
            test_resolver: Arc::new(Mutex::new(None)),
        }
    }

    /// Replace hostname resolution for this engine (tests only, gh #771/#777):
    /// a test that needs a public name to resolve to a local address cannot
    /// rely on the platform DNS.
    #[doc(hidden)]
    pub fn set_test_resolver(
        &self,
        resolver: impl Fn(&str, u16) -> Result<Vec<IpAddr>, String> + Send + Sync + 'static,
    ) {
        *self
            .test_resolver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::new(resolver));
    }

    /// Resolve through the test override when one is installed, else the
    /// platform resolver.
    pub(crate) fn resolve_addrs(
        &self,
        host: &str,
        port: u16,
    ) -> Result<Vec<IpAddr>, CapabilityError> {
        let resolver = self
            .test_resolver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(resolver) = resolver {
            return resolver(host, port)
                .map_err(|err| CapabilityError::Io(format!("cannot resolve {host}: {err}")));
        }
        resolve_addrs(host, port)
    }

    /// Whether these grants can change the workspace or the system (gh
    /// #409 §4.1): a write-capable `fs` scope, process or pty execution, or
    /// the `tools` capability (which can call a mutating tool of its own).
    ///
    /// The capability engine is the truth this answers from - not a tool's
    /// self-declared hint - so plan mode cannot be talked past by an
    /// annotation. `state`, `net`, `completion`, `oauth`, `credentials` and
    /// `serve-http` are outside it: they do not write the workspace, and
    /// treating a network read as mutation would make exploration useless.
    #[must_use]
    pub fn may_mutate_workspace(&self) -> bool {
        self.grants
            .fs
            .iter()
            .any(|grant| grant.mode == lca_permissions::FsMode::ReadWrite)
            || self
                .live_adhoc_fs()
                .iter()
                .any(|grant| grant.mode == lca_permissions::FsMode::ReadWrite)
            || self.grants.process
            || self.grants.pty
            || self.grants.tools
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

    /// The extension's identity.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the manifest granted the live stream-guard capability
    /// (gh #194). A native handle checks this before intercepting a stream.
    pub fn stream_guard_granted(&self) -> bool {
        self.grants.stream_guard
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

    /// Install the branch-scoped UI-state source (gh #407 §4.7) every `ui`
    /// render and interaction reads through.
    pub fn set_ui_state_source(&self, source: Arc<dyn UiStateSource>) {
        *lock(&self.ui_state) = Some(source);
    }

    /// Install the session-control source (gh #135): the host's live session
    /// seam the `session-control` import reads and queues into.
    pub fn set_session_control_source(&self, source: Arc<dyn SessionControlSource>) {
        *lock(&self.session_control) = Some(source);
    }

    /// The installed session-control source, when the host has one.
    fn session_control_source(&self) -> Option<Arc<dyn SessionControlSource>> {
        lock(&self.session_control).clone()
    }

    /// The grant gate and source lookup every session-control action shares.
    fn session_control_call<T>(
        &self,
        parameter: &str,
        action: impl FnOnce(&dyn SessionControlSource) -> Result<T, CapabilityError>,
    ) -> Result<T, CapabilityError> {
        if !self.grants.session_control {
            return Err(self.undeclared("session-control"));
        }
        let Some(source) = self.session_control_source() else {
            return Err(self.refused(
                "session-control",
                parameter,
                CapabilityError::Io("no active session is attached to this host".to_string()),
            ));
        };
        action(source.as_ref()).map_err(|err| self.refused("session-control", parameter, err))
    }

    /// `lca:host/session-control.submit-prompt` (gh #135).
    pub fn session_control_submit(&self, text: &str) -> Result<(), CapabilityError> {
        self.session_control_call("submit-prompt", |source| source.submit_prompt(text))
    }

    /// `lca:host/session-control.abort-turn` (gh #135).
    pub fn session_control_abort(&self) -> Result<(), CapabilityError> {
        self.session_control_call("abort-turn", |source| source.abort_turn())
    }

    /// `lca:host/session-control.switch-session` (gh #135).
    pub fn session_control_switch(&self, id: &str) -> Result<(), CapabilityError> {
        self.session_control_call("switch-session", |source| source.switch_session(id))
    }

    /// The active session's identifier, when the host installed a
    /// session-control source (gh #224): **always granted**, like the
    /// session-turn feed - a world needs one identifier to key its own
    /// per-session store, and asking which session one is already inside is
    /// not a consent-gated act. No grant check and no denial record; a host
    /// with no source answers `None`.
    pub fn current_session_id(&self) -> Option<String> {
        // Gh #661: a turn pins its owning session for this call; the source's
        // ambient snapshot names whichever tab the reader last looked at.
        if let Some(id) = crate::current_session_scope() {
            return Some(id);
        }
        self.session_control_source()
            .and_then(|source| source.session_info().session_id)
    }

    /// `lca:host/session-control.get-session-info` (gh #135): the record has
    /// no error channel, so an ungranted ask records the denial and answers
    /// the empty record rather than trapping.
    pub fn session_control_info(&self) -> SessionInfo {
        if !self.grants.session_control {
            self.record(
                "session-control",
                "get-session-info",
                "the manifest does not declare the session-control capability",
            );
            return SessionInfo::default();
        }
        let mut info = self
            .session_control_source()
            .map(|source| source.session_info())
            .unwrap_or_default();
        if let Some(id) = crate::current_session_scope() {
            info.session_id = Some(id);
        }
        info
    }

    /// The active branch's UI state for `(self.name(), key)` (gh #407 §4.7).
    ///
    /// `None` for no record, for a cleared key, or when no source is installed
    /// (a host with no session): a widget starts empty, never failed. A key
    /// outside the identifier rule answers `None` too - the write side refuses
    /// it, so nobody can have written one.
    pub fn read_ui_state(&self, key: &str) -> Option<String> {
        if !lca_protocol::ui_state::valid_key(key) {
            return None;
        }
        let source = lock(&self.ui_state).clone()?;
        source.read(&self.name, key)
    }

    /// Persist `key`'s value for this extension on the active branch (gh #407
    /// §4.7). `None` writes a tombstone that clears it.
    ///
    /// Key and value are checked **here**, at the boundary, with the same rule
    /// the `state` bag applies: a key is an identifier, and a value is bounded
    /// because the session log is append-only.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::Invalid`] for a bad key or an oversized value,
    /// [`CapabilityError::Io`] when the append itself fails (no session open, a
    /// store error).
    pub fn write_ui_state(&self, key: &str, value: Option<&str>) -> Result<(), CapabilityError> {
        if !lca_protocol::ui_state::valid_key(key) {
            return Err(CapabilityError::Invalid(format!(
                "ui state key `{key}` is not a safe identifier (1-200 ASCII letters, digits, `.`, `_`, `-`, not starting with `.`)"
            )));
        }
        if let Some(value) = value
            && value.len() > lca_protocol::ui_state::UI_STATE_VALUE_MAX
        {
            return Err(CapabilityError::Invalid(format!(
                "ui state value is {} bytes; the cap is {} bytes",
                value.len(),
                lca_protocol::ui_state::UI_STATE_VALUE_MAX
            )));
        }
        let source = lock(&self.ui_state).clone().ok_or_else(|| {
            CapabilityError::Io("this host has no session to store UI state in".to_string())
        })?;
        source
            .write(&self.name, key, value)
            .map_err(CapabilityError::Io)
    }

    /// The current active-branch turn identity (gh #667). No grant check:
    /// like the session id, naming the turn one is already inside needs no
    /// consent. A host with no turn source answers `None`.
    pub fn current_turn_identity(&self) -> Option<TurnIdentity> {
        let source = lock(&self.turns).clone()?;
        source.current_turn()
    }

    /// The 1-based active-branch turn `turn` (gh #667), resolved by the same
    /// source `/tree` reads; `None` for an unknown turn or no source.
    pub fn turn_identity_at(&self, turn: u32) -> Option<TurnIdentity> {
        let source = lock(&self.turns).clone()?;
        source.turn_at(turn)
    }

    /// The active-branch turn containing `record_id` (gh #667); `None` when
    /// the record is on an abandoned branch or no source is installed.
    pub fn turn_identity_of_record(&self, record_id: &str) -> Option<TurnIdentity> {
        let source = lock(&self.turns).clone()?;
        source.turn_of_record(record_id)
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

    /// The ad hoc filesystem path grants for this session (gh #5): whatever
    /// the user attached to this extension in the grant store for this
    /// project, plus any snapshot a caller installed directly. Read live so an
    /// attach or revoke in the running interface is honored on the next `fs`
    /// call without a restart (FR-PERM-18).
    pub(super) fn live_adhoc_fs(&self) -> Vec<lca_permissions::FsPathGrant> {
        let mut grants = self.grants.adhoc_fs.clone();
        let stored = lock(&self.store).fs_path_grants(&self.project, &self.name);
        for grant in stored {
            if !grants.contains(&grant) {
                grants.push(grant);
            }
        }
        grants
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
            .insert(host.to_ascii_lowercase(), PinnedAddress::fresh(entries));
    }

    /// Note a `ui` ask for a region the manifest never declared
    /// (FR-EXT-9's journal; the render export itself is never called,
    /// capability catalog `ui`).
    pub fn note_ui_denial(&self, region: &str) {
        self.record("ui", region, "the manifest does not declare this region");
    }

    /// Note a `tool-renderer` card failure or ungranted ask (gh #407 §4.4):
    /// the journal records which tool's renderer broke and why, once per tool,
    /// while the interface keeps drawing the generic card.
    pub fn note_tool_card_denial(&self, tool: &str, reason: &str) {
        self.record("tool-renderer", tool, reason);
    }

    /// Note an `editor-component` composer failure or ungranted ask (gh #407
    /// §4.4): the journal records why the composer override fell back to the
    /// app editor, once per extension.
    pub fn note_editor_component_denial(&self, reason: &str) {
        self.record("editor-component", "composer", reason);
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

    /// Set how long `net_request` waits for a response head (gh #629 §1).
    ///
    /// The default is `DEFAULT_HEADER_TIMEOUT`. A caller with its own budget
    /// says so here; a test that must observe the timeout says so in
    /// milliseconds. It is a separate clock from the body-frame wait: a request
    /// that never answers and a download that is slow are different failures.
    pub fn set_http_header_timeout(&self, timeout: Option<std::time::Duration>) {
        *lock(&self.http_header_timeout) = timeout;
    }

    /// The response-header deadline this engine uses.
    pub fn http_header_timeout(&self) -> std::time::Duration {
        lock(&self.http_header_timeout).unwrap_or(net::DEFAULT_HEADER_TIMEOUT)
    }

    /// Set how long one `net_read_body` call waits for the next frame (gh #629
    /// §1). `None` restores `DEFAULT_BODY_READ_TIMEOUT`.
    pub fn set_body_read_timeout(&self, timeout: Option<std::time::Duration>) {
        *lock(&self.body_read_timeout) = timeout;
    }

    /// The body-frame deadline this engine uses.
    pub fn body_read_timeout(&self) -> std::time::Duration {
        lock(&self.body_read_timeout).unwrap_or(net::DEFAULT_BODY_READ_TIMEOUT)
    }

    /// Replace the browser launcher `oauth_open` uses (tests record the
    /// URL instead of opening one); `None` restores the platform default.
    pub fn set_browser_opener(&self, opener: Option<BrowserOpener>) {
        *lock(&self.browser_opener) = opener;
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
            .resolve_with_adhoc(&self.grants.fs, &self.live_adhoc_fs(), scope, path, write)
            .map_err(|violation| {
                let err = CapabilityError::from(violation.clone());
                self.record("fs", &format!("{scope}:{path}"), &violation.to_string());
                err
            })
    }

    /// Mark which call owns handles created from now on (gh #629 §3).
    ///
    /// The host calls this at `arm` with the call's scope generation and at
    /// `checkin` with `0`. Public because a **native** handle shares the seam; an
    /// extension that spawns from several threads should set it per call, and a
    /// caller that never sets it gets `0` - the engine's lifetime.
    pub fn set_handle_owner(&self, owner: u64) {
        self.handle_owner
            .store(owner, std::sync::atomic::Ordering::SeqCst);
    }

    /// The owner handles created right now would carry.
    fn handle_owner(&self) -> u64 {
        self.handle_owner.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Release every handle a call created, and only those (gh #629 §3).
    ///
    /// The entries are removed under the table lock and dropped **outside** it: a
    /// `TreeChild`/`PtyChild` drop kills and reaps a process tree, and holding the
    /// table across that is gh #569's deadlock again. Handles owned by another call,
    /// and the engine's own (`0`), are untouched - which is the whole rule: a trap
    /// in one call must not release another call's work.
    pub fn release_handles_owned_by(&self, owner: u64) {
        if owner == 0 {
            // The engine's lifetime is not a call, and a store that was never armed
            // must not become a hammer.
            return;
        }
        self.release_where(|entry| entry.owner() == owner);
    }

    /// Release every **call-owned** handle (gh #629 §3's disable half).
    ///
    /// Administrative disable is not a trap: a trap knows its own call and must
    /// not touch another call's handles, but disabling an extension ends every
    /// call that extension made, so every non-engine owner goes. `owner == 0`
    /// (the engine's own lifetime, a host-side use) stays. Removal is under the
    /// table lock and the drops are outside it, for the same reason as the
    /// per-call sweep: a child tree's `Drop` kills and reaps processes.
    pub fn release_call_handles(&self) {
        self.release_where(|entry| entry.owner() != 0);
    }

    /// Remove and drop the entries `doomed` selects, outside the table lock.
    fn release_where(&self, doomed: impl Fn(&HandleEntry) -> bool) {
        let mut removed = Vec::new();
        {
            let mut table = lock(&self.handles);
            let ids: Vec<u32> = table
                .entries
                .iter()
                .filter(|(_, entry)| doomed(entry))
                .map(|(id, _)| *id)
                .collect();
            for id in ids {
                if let Some(entry) = table.entries.remove(&id) {
                    removed.push(entry);
                }
            }
        }
        // Outside the lock: this is where a child tree is killed and reaped.
        drop(removed);
    }

    /// How many handles the engine holds (gh #629 §3's row seam).
    ///
    /// A test seam, not a capability: a row that proves a trap released only its own
    /// call's handles needs the count, and no guest-visible API should.
    #[doc(hidden)]
    pub fn handle_count(&self) -> usize {
        lock(&self.handles).entries.len()
    }

    /// Whether a wait currently holds the claim on `handle` (gh #629 §2).
    ///
    /// A test seam, not a capability: the claim is what makes "at most one waiter"
    /// true, and a row that proves a cancelled wait leaves the child killable has to
    /// know its cancel landed **while** the wait ran. Polling `process_wait` for the
    /// refusal instead races the waiter for the claim - which is how the first
    /// version of these rows failed: the probe won the claim and blocked for 30 s.
    #[doc(hidden)]
    pub fn wait_claim_held(&self, handle: u32) -> bool {
        lock(&self.handles)
            .entries
            .get(&handle)
            .is_some_and(HandleEntry::waiting)
    }
}
