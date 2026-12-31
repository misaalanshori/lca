//! The loopback OAuth flow (FR-PROV-3, FR-PROV-4; gh #629 §2's one flow
//! per path, gh #632's flow-is-the-unit).
//!
//! # Where the registry lives (gh #632)
//!
//! The flows table and the per-flow host sets are **fields on [`Capabilities`]**,
//! the engine value one extension owns. They are never a process `static`, and
//! that is a decision, not an accident of layout:
//!
//! * A `static` is process-wide, and a process-wide table shared by two sign-ins
//!   is exactly the defect this slice removed - one flow's cleanup cleared
//!   another's hosts, and the engine-wide cancel latch stopped another's wait.
//! * The engine is the long-lived value gh #627's per-call scopes and the host's
//!   handle-table rebuilds already hang off, so a flow survives every rebuild
//!   inside its engine and no rebuild can copy, orphan or drop it. Two
//!   extensions get two engines, so one extension's sign-in is not addressable
//!   from another's.
//! * Dropping the engine drops every flow with it, which is the only lifetime an
//!   abandoned sign-in should have.
//!
//! A scoped operation that is not an interactive flow (a token refresh, a
//! discovery probe) gets the same treatment through [`OAuthHostScope`]: an id of
//! its own, released by its `Drop`, so it can neither inherit nor clear a
//! sign-in's hosts.

use super::*;

/// One in-flight loopback OAuth flow: the receiver half lives here, the
/// listener runs on its own thread (FR-PROV-3; the extension never binds).
pub(crate) struct OAuthFlow {
    /// The path this flow registered (`/callback`). A loopback request is
    /// answered only when its own path matches exactly (gh #629 §2).
    pub(crate) redirect_path: String,
    /// The origin this flow bound (`http://127.0.0.1:48321`). The port is the
    /// flow's identity for a **pasted** callback (gh #629 §2), and two flows
    /// that share a path share nothing else - so routing reads this, never the
    /// path alone (gh #632: two sign-ins both register `/callback`).
    pub(crate) origin: String,
    /// The CSRF `state` the extension will put in the authorization URL. A
    /// callback carrying anything else is refused, and the flow keeps waiting.
    pub(crate) expected_state: String,
    /// `Awaiting` -> `Completed` happens exactly once, whichever path gets
    /// there first (the listener or a pasted callback).
    pub(crate) cell: std::sync::Arc<FlowCell>,
    pub(crate) rx: Option<std::sync::mpsc::Receiver<Vec<(String, String)>>>,
    pub(crate) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// A live sender for the manual-callback fallback (R4): a pasted
    /// callback URL is delivered on this channel, waking `oauth_await`
    /// exactly as the loopback listener would.
    pub(crate) tx: std::sync::mpsc::Sender<Vec<(String, String)>>,
    /// Gh #632: this flow's own abandonment flag. `oauth_cancel` sets it and
    /// `oauth_await` polls **it** (alongside the engine-wide turn cancel), so
    /// cancelling one sign-in cannot stop another one's wait.
    pub(crate) cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The engine's cancel generation when this flow started (gh #632).
    ///
    /// `oauth_await` compares against **this**, not against the generation it
    /// sees on entry. A sign-in is in flight from `begin`, and an interrupt that
    /// lands between `begin` and `await` - the caller is registering a client or
    /// discovering the IdP in between - is a cancel of this sign-in, not a stale
    /// one. Reading at entry lost it: CI 47556886808 caught both a native and a
    /// WASM login sitting out the whole callback window after `interrupt()`.
    pub(crate) generation_at_begin: u64,
}

/// Where a flow is (gh #629 §2): the state a request is matched against, so
/// "which flow does this callback belong to" has an answer that a stray
/// request cannot change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlowState {
    /// Bound and waiting for its callback (or its paste).
    Awaiting,
    /// Its callback arrived exactly once.
    Completed,
    /// The extension abandoned it.
    Ended,
}

/// The shared lifecycle cell of one flow. `compare-and-set`-shaped on purpose:
/// two requests that arrive together race for the transition, and exactly one
/// wins.
pub(crate) struct FlowCell {
    state: Mutex<FlowState>,
}

impl FlowCell {
    pub(crate) fn new() -> FlowCell {
        FlowCell {
            state: Mutex::new(FlowState::Awaiting),
        }
    }

    pub(crate) fn state(&self) -> FlowState {
        *lock(&self.state)
    }

    pub(crate) fn is_awaiting(&self) -> bool {
        self.state() == FlowState::Awaiting
    }

    /// `Awaiting -> Completed`, exactly once; `false` when it was not waiting.
    pub(crate) fn complete(&self) -> bool {
        let mut state = lock(&self.state);
        if *state == FlowState::Awaiting {
            *state = FlowState::Completed;
            true
        } else {
            false
        }
    }

    /// `Awaiting -> Ended`; `false` when the flow already finished.
    pub(crate) fn end(&self) -> bool {
        let mut state = lock(&self.state);
        if *state == FlowState::Awaiting {
            *state = FlowState::Ended;
            true
        } else {
            false
        }
    }
}

impl Capabilities {
    // oauth (FR-PROV-3, FR-PROV-4)
    // ------------------------------------------------------------------

    /// Start a loopback flow: the listener binds `127.0.0.1` on an
    /// ephemeral port (FR-PROV-4: local interface only) and serves callbacks
    /// **for this flow alone** until it completes or is abandoned (FR-PROV-3).
    ///
    /// `state` is the CSRF token the extension puts in the authorization URL
    /// (RFC 6749 §10.12). A request is answered only when **both** of these
    /// hold, and anything else is `404` with a short body and no flow change
    /// (gh #629 §2):
    ///
    /// * its path is exactly this flow's `redirect_path` - a browser's
    ///   `/favicon.ico?v=1`, or another flow's path, is not this flow's
    ///   callback;
    /// * its query carries this flow's `state` (an empty `state` means the
    ///   server does not echo one, and the unguessable path is the identity).
    ///
    /// The flow completes **once**: a second request on the same path is
    /// `409` and cannot overwrite the code the first one delivered.
    #[allow(clippy::disallowed_methods)] // not reached: has_os() refused above
    pub fn oauth_begin(
        &self,
        redirect_path: &str,
        state: &str,
    ) -> Result<(String, u32), CapabilityError> {
        // Gh #632: a new flow starts uncancelled **on its own flag**. It used to
        // clear the engine-wide one, so starting one sign-in re-armed the cancel
        // another flow had already observed - and a cancel stopped every flow at
        // once. The engine generation is captured before anything is bound, so a
        // cancel that lands while this flow is being set up still ends it (and a
        // cancel from *before* it started does not).
        let generation_at_begin = self.cancel_generation();
        let Some(_settings) = self.grants.oauth.clone() else {
            return Err(self.refused(
                "oauth",
                redirect_path,
                CapabilityError::NotGranted("oauth is not declared".into()),
            ));
        };
        if !redirect_path.starts_with('/') {
            return Err(CapabilityError::Invalid(
                "redirect path must start with `/`".into(),
            ));
        }
        // Gh #687: after the grant and path checks, refuse before binding or
        // asking anything. No flow exists, so a follow-up await/end answers
        // "unknown oauth flow" unchanged.
        if !crate::platform::has_os() {
            return Err(self.refused(
                "oauth",
                redirect_path,
                CapabilityError::Permission(
                    "this build cannot listen for a sign-in callback".to_string(),
                ),
            ));
        }
        // An empty `state` means the authorization server does not echo one
        // (OpenRouter's shape, where pi substitutes a random callback path).
        // Such a flow is identified by its path **alone**, which is why that
        // provider binds an unguessable one; a flow that registers a state has
        // it enforced on every request.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|err| {
            self.refused("oauth", redirect_path, CapabilityError::Io(err.to_string()))
        })?;
        let port = listener
            .local_addr()
            .map_err(|err| CapabilityError::Io(err.to_string()))?
            .port();
        let redirect_url = format!("http://127.0.0.1:{port}{redirect_path}");
        let origin = format!("http://127.0.0.1:{port}");
        let (tx, rx) = std::sync::mpsc::channel::<Vec<(String, String)>>();
        // A second sender so the manual-callback fallback can wake the wait
        // without the loopback listener (R4).
        let tx_for_manual = tx.clone();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_for_thread = stop.clone();
        let cell = std::sync::Arc::new(FlowCell::new());
        let flow_cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cell_for_thread = cell.clone();
        let path_for_thread = redirect_path.to_string();
        let state_for_thread = state.to_string();
        listener
            .set_nonblocking(true)
            .map_err(|err| CapabilityError::Io(err.to_string()))?;
        // Gh #629 §3: each accepted connection is served on its own thread.
        // The listener used to read the request line inline, so one idle
        // pre-connect (a browser's, or anyone's) stalled `accept()` for the
        // full 60 s patience. The read keeps that patience - a client may
        // legitimately connect and type 5.5 s later - but it no longer holds
        // the accept loop. The worker count is capped; beyond it a connection
        // is refused without touching the flow.
        let live = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
            while !stop_for_thread.load(std::sync::atomic::Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if live.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                            >= MAX_OAUTH_CONNECTIONS
                        {
                            live.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                            refuse_callback_connection(stream);
                            continue;
                        }
                        let slot = ConnectionSlot(live.clone());
                        let tx = tx.clone();
                        let cell = Arc::clone(&cell_for_thread);
                        let path = path_for_thread.clone();
                        let state = state_for_thread.clone();
                        let stop = stop_for_thread.clone();
                        std::thread::spawn(move || {
                            // The slot outlives every return and a panic: the
                            // cap cannot leak a permit by unwinding.
                            let _slot = slot;
                            if stop.load(std::sync::atomic::Ordering::SeqCst) {
                                return;
                            }
                            serve_callback_connection(stream, &path, &state, &cell, &tx);
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    Err(_) => return,
                }
                if std::time::Instant::now() > deadline {
                    return;
                }
            }
        });
        let id = self
            .next_flow
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        {
            // Sweep: a flow nobody ended after it finished cannot be addressed
            // again, and keeping it would make a paste's "which flow" answer
            // depend on history (gh #629 §2).
            let mut flows = lock(&self.flows);
            flows.retain(|_, flow| flow.cell.is_awaiting() || flow.rx.is_some());
            flows.insert(
                id,
                OAuthFlow {
                    redirect_path: redirect_path.to_string(),
                    origin,
                    expected_state: state.to_string(),
                    cell,
                    rx: Some(rx),
                    stop,
                    tx: tx_for_manual,
                    cancelled: flow_cancelled,
                    generation_at_begin,
                },
            );
        }
        lock(&self.oauth_begun).push(redirect_url.clone());
        Ok((redirect_url, id))
    }

    /// Open a URL in the user's browser (best effort; the extension falls
    /// back to displaying the URL when this fails).
    pub fn oauth_open(&self, url: &str) -> Result<(), CapabilityError> {
        // A loopback address, not the literal `127.0.0.1` string: an
        // authorization server can be `127.0.0.2`, `localhost`, or `::1`, and
        // refusing those made a legitimate local IdP unopenable (gh #418
        // Phase D).
        let loopback_http = url
            .strip_prefix("http://")
            .and_then(|rest| rest.split('/').next())
            .map(|authority| {
                let host_port = authority.rsplit('@').next().unwrap_or(authority);
                let host = if host_port.starts_with('[') {
                    host_port
                        .split_once(']')
                        .map(|(inside, _)| format!("{inside}]"))
                        .unwrap_or_else(|| host_port.to_string())
                } else {
                    host_port.split(':').next().unwrap_or(host_port).to_string()
                };
                let bare = host.trim_start_matches('[').trim_end_matches(']');
                bare.eq_ignore_ascii_case("localhost")
                    || bare.ends_with(".localhost")
                    || bare
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            })
            .unwrap_or(false);
        if !loopback_http && !url.starts_with("https://") {
            return Err(CapabilityError::Invalid(format!(
                "refusing to open {url}: only a loopback flow or https"
            )));
        }
        lock(&self.oauth_opened).push(url.to_string());
        if let Some(opener) = lock(&self.browser_opener).clone() {
            return opener(url).map_err(|err| CapabilityError::Io(err.to_string()));
        }
        // R3: the shared shell-free launcher. The old inline Windows path
        // was `cmd /C start "" <url>`, whose parser split the authorize URL
        // at the first `&`; see `crate::open`.
        crate::open_url(url).map_err(|err| CapabilityError::Io(err.to_string()))
    }

    /// Wait for the flow's callback; returns its parsed query parameters,
    /// a timeout (the catalog's 300-second default comes from the manifest;
    /// the per-thread deadline above is the hard ceiling), or a cancellation.
    ///
    /// The flow is removed from the map on **every** return, so an ended or
    /// completed flow cannot be addressed again (gh #629: a lingering entry is
    /// what let a pasted callback land in a dead flow).
    #[allow(clippy::disallowed_methods)] // not reached on wasm: oauth_begin refuses first (#687)
    pub fn oauth_await(&self, handle: u32) -> Result<Vec<(String, String)>, CapabilityError> {
        let timeout = lock(&self.oauth_timeout).unwrap_or_else(|| {
            self.grants
                .oauth
                .as_ref()
                .map(|settings| settings.timeout_seconds)
                .unwrap_or(300)
        });
        let (receiver, cell, flow_cancelled, seen_generation) = {
            let mut flows = lock(&self.flows);
            let flow = flows
                .get_mut(&handle)
                .ok_or_else(|| CapabilityError::NotFound(format!("unknown oauth flow {handle}")))?;
            let receiver = flow.rx.take().ok_or_else(|| {
                CapabilityError::Invalid(format!("oauth flow {handle} is already awaited"))
            })?;
            (
                receiver,
                flow.cell.clone(),
                flow.cancelled.clone(),
                flow.generation_at_begin,
            )
        };
        // Poll in short slices rather than one long receive: a host wait must
        // observe the cancellation flag within NFR-29's window, and the epoch
        // bump that cancels a WASM call cannot interrupt blocked host code.
        //
        // Gh #622/#627: the engine-wide cancel that matters is the one that lands
        // **while this flow is in flight** - from its `begin`, not from the
        // moment this wait happens to start. A turn the user already stopped must
        // not fail a sign-in that starts afterwards, which is why `oauth_begin`
        // no longer clears the latch (gh #632: that clear was also what re-armed
        // another flow's cancel).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
        loop {
            // Two cancels are honoured and they are different facts: **this
            // flow's** (gh #632 - a user abandoning one sign-in must not stop
            // another server's) and the engine-wide turn cancel (FR-CONC-1: the
            // epoch bump that stops a turn cannot reach blocked host code, so the
            // wait polls for it).
            if flow_cancelled.load(std::sync::atomic::Ordering::SeqCst)
                || self.cancel_generation() != seen_generation
            {
                let _ = self.oauth_end(handle);
                return Err(CapabilityError::Io(format!(
                    "oauth flow {handle} cancelled"
                )));
            }
            // Another thread ended the flow while this wait ran: say so now
            // rather than waiting out the clock.
            if cell.state() == FlowState::Ended {
                self.forget_flow(handle);
                return Err(CapabilityError::Io(format!(
                    "oauth flow {handle} was ended"
                )));
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                let _ = self.oauth_end(handle);
                return Err(CapabilityError::Timeout(format!(
                    "no callback within {timeout}s on flow {handle}"
                )));
            }
            match receiver.recv_timeout(remaining.min(std::time::Duration::from_millis(50))) {
                // Success keeps the entry (now `Completed`) so the caller's
                // `oauth_end` can still address it; a completed flow is never
                // routable again, and the next `oauth_begin` sweeps it.
                Ok(params) => return Ok(params),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.forget_flow(handle);
                    // A cancel removes the entry and stops the listener, so a
                    // wait that was blocked in `recv_timeout` can see the closed
                    // channel before it next polls the flag. It is still a
                    // cancel, and says so (gh #632: the report is the contract).
                    if flow_cancelled.load(std::sync::atomic::Ordering::SeqCst) {
                        return Err(CapabilityError::Io(format!(
                            "oauth flow {handle} cancelled"
                        )));
                    }
                    return Err(CapabilityError::Io(format!(
                        "oauth flow {handle} listener ended"
                    )));
                }
            }
        }
    }

    /// Abandon a flow, stop its listener, and release its hosts.
    ///
    /// Only the addressed flow: a second flow's end cannot touch a first one
    /// that is still waiting (gh #629 §2), and it cannot clear the first one's
    /// hosts (gh #632 - they are the first flow's own).
    ///
    /// **The entry goes, and the hosts with it.** A completed flow used to survive
    /// until the *next* `oauth_begin` swept it, which is a table that grows per
    /// login; and a completed flow's discovered hosts sat in the process-wide set
    /// until someone cleared it. Removing here is safe for a live awaiter: its
    /// receiver is its own, and a dropped sender is a `Disconnected` the wait
    /// reports (as an end, which is what happened).
    ///
    /// **This never touches a stored credential.** Ending a *flow* says nothing
    /// about a token an *earlier* flow earned; invalidating a credential is
    /// `credentials_delete` (or `/logout`), which says so.
    pub fn oauth_end(&self, handle: u32) -> Result<(), CapabilityError> {
        let removed = {
            let mut flows = lock(&self.flows);
            let Some(flow) = flows.remove(&handle) else {
                return Err(CapabilityError::NotFound(format!(
                    "unknown oauth flow {handle}"
                )));
            };
            flow.cell.end();
            flow.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            true
        };
        if removed {
            self.oauth_flow_clear(handle);
        }
        Ok(())
    }

    /// Cancel one flow: stop its listener, wake its `oauth_await`, and release
    /// everything the flow held (gh #632).
    ///
    /// The flag is the flow's own, so this is what an `Esc` in a sign-in screen
    /// should call instead of [`Capabilities::cancel`] - the engine-wide flag
    /// exists for a turn, and using it here stopped every flow and the turn with
    /// it.
    ///
    /// **Cancelling ends the flow.** The entry and its hosts go here rather than
    /// waiting for the awaiter to call [`Self::oauth_end`]: a flow cancelled
    /// before anyone awaited it would otherwise keep its hosts, its paste slot
    /// and its table row with no one left to release them, and `oauth_begin`'s
    /// sweep deliberately keeps an unawaited entry. One path, so "cancelled" and
    /// "ended" cannot disagree about what the registry holds.
    pub fn oauth_cancel(&self, handle: u32) -> Result<(), CapabilityError> {
        {
            let flows = lock(&self.flows);
            let flow = flows
                .get(&handle)
                .ok_or_else(|| CapabilityError::NotFound(format!("unknown oauth flow {handle}")))?;
            flow.cancelled
                .store(true, std::sync::atomic::Ordering::SeqCst);
            flow.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        // The awaiter's own `oauth_end` is a no-op NotFound after this, which it
        // ignores (`let _ =`); its flag is already set, so it reports cancelled.
        let _ = self.oauth_end(handle);
        Ok(())
    }

    /// Drop a finished flow's entry and its hosts; a no-op when already gone.
    fn forget_flow(&self, handle: u32) {
        lock(&self.flows).remove(&handle);
        self.oauth_flow_clear(handle);
    }

    /// Deliver a manually pasted OAuth callback to **the flow it belongs to**
    /// (R4's manual fallback, pi's `acquireAuthCode`).
    ///
    /// The pasted redirect URL's query parameters wake [`Self::oauth_await`]
    /// exactly as the loopback listener would, so a browser that cannot reach
    /// the loopback (or a failed auto-open) still completes the login. The
    /// target is chosen by identity, never by "some flow is pending"
    /// (gh #629 §2):
    ///
    /// * when the paste names an origin (`http://127.0.0.1:PORT/...`) it must
    ///   be the flow that bound that port, and its path must be that flow's
    ///   `redirect_path`;
    /// * otherwise (a `code#state` paste from a provider with no loopback) the
    ///   flow is the **single** awaiting one whose registered `state` matches.
    ///   Two matches is ambiguity, and ambiguity is refused.
    ///
    /// The `state` is checked in both cases, and the flow completes once.
    pub fn oauth_deliver_manual(
        &self,
        params: Vec<(String, String)>,
        origin: Option<&str>,
    ) -> Result<(), CapabilityError> {
        let state = params
            .iter()
            .find(|(key, _)| key == "state")
            .map(|(_, value)| value.as_str())
            .unwrap_or_default()
            .to_string();
        let flows = lock(&self.flows);
        let awaiting: Vec<(&u32, &OAuthFlow)> = flows
            .iter()
            .filter(|(_, flow)| flow.cell.is_awaiting())
            .collect();
        let selected = match origin {
            Some(pasted) => {
                // The port is the flow's identity: it is what the redirect URL
                // the extension handed the browser carries. A pasted path, when
                // it has one, must be the flow's own.
                let origin = url_origin(pasted).ok_or_else(|| {
                    CapabilityError::Invalid("a pasted callback is not a URL".to_string())
                })?;
                let pasted_path = url_path(pasted);
                // Gh #632: route by **the origin the flow itself bound**, not by
                // the path. Two concurrent sign-ins both register `/callback` on
                // their own ephemeral ports, so a path lookup picked whichever
                // entry came first in the map and then refused the paste for a
                // state mismatch - a live sign-in that could never be completed
                // by pasting. The port is unique for as long as a flow lives.
                let (id, flow) = awaiting
                    .iter()
                    .find(|(_, flow)| flow.origin == origin)
                    .map(|(id, flow)| (**id, *flow))
                    .ok_or_else(|| {
                        CapabilityError::NotFound(format!(
                            "no oauth flow is awaiting a callback on {origin}"
                        ))
                    })?;
                if let Some(pasted_path) = pasted_path
                    && pasted_path != flow.redirect_path
                {
                    return Err(CapabilityError::NotFound(format!(
                        "{origin}{pasted_path} is not a callback of any oauth flow"
                    )));
                }
                (id, flow)
            }
            None => {
                // No origin (a `code`-only paste): match by the registered
                // state, and with no state at all accept the single awaiting
                // flow - one login at a time is the truth, and two candidates
                // is ambiguity rather than a routing rule.
                let matching: Vec<(&u32, &OAuthFlow)> = awaiting
                    .iter()
                    .filter(|(_, flow)| state.is_empty() || flow.expected_state == state)
                    .copied()
                    .collect();
                match matching.as_slice() {
                    [(id, flow)] => (**id, *flow),
                    [] => {
                        return Err(CapabilityError::NotFound(
                            "no oauth flow is waiting for this callback".to_string(),
                        ));
                    }
                    _ => {
                        return Err(CapabilityError::Invalid(
                            "more than one oauth flow is waiting;                              paste the full redirect URL"
                                .to_string(),
                        ));
                    }
                }
            }
        };
        let (id, flow) = selected;
        // An empty registered state means this IdP does not echo one
        // (OpenRouter); nothing to compare, and its unguessable path is the
        // identity instead.
        if !flow.expected_state.is_empty() && flow.expected_state != state {
            return Err(CapabilityError::Invalid(
                "the pasted callback's state does not match the sign-in it was pasted into"
                    .to_string(),
            ));
        }
        if !flow.cell.complete() {
            return Err(CapabilityError::Invalid(format!(
                "oauth flow {id} already completed"
            )));
        }
        flow.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        flow.tx
            .send(params)
            .map_err(|_| CapabilityError::NotFound(format!("oauth flow {id} is no longer waiting")))
    }
}

/// Hosts admitted for **one scoped OAuth operation** that is not an interactive
/// flow (gh #632).
///
/// A token refresh and a discovery probe need the same thing a sign-in does - a
/// host the static grants do not name, reachable for the length of that work and
/// no longer - but they have no loopback listener, no `redirect_path` and no
/// callback, so they cannot carry an `OAuthFlow`. They get an id instead, and this
/// value owns it: attaching is scoped to it, and dropping releases it. That is what
/// keeps a refresh from clearing a sign-in's hosts (the process-wide set used to be
/// cleared by whichever operation finished last, gh #632).
pub struct OAuthHostScope {
    caps: std::sync::Weak<Capabilities>,
    id: FlowId,
}

impl Capabilities {
    /// Open a scoped operation. Prefer [`Self::oauth_begin`] for an interactive
    /// sign-in: this has no listener and no callback routing.
    pub fn oauth_host_scope(self: &std::sync::Arc<Self>) -> OAuthHostScope {
        OAuthHostScope {
            caps: std::sync::Arc::downgrade(self),
            id: self
                .next_flow
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst),
        }
    }

    /// The ids of every flow or scoped operation that currently holds hosts,
    /// oldest first.
    ///
    /// The read is for observability (a pane, a test): a flow's own hosts are
    /// [`Self::oauth_flow_hosts`], and reaching the union is exactly the mistake
    /// gh #632 fixed, so nothing in the product takes the union.
    pub fn oauth_live_scopes(&self) -> Vec<FlowId> {
        lock(&self.flow_hosts).keys().copied().collect()
    }

    /// Whether any flow or scoped operation still holds state (gh #632's leak
    /// row): a registry that grows per login is the next leak.
    pub fn oauth_registry_is_empty(&self) -> bool {
        lock(&self.flows).is_empty() && lock(&self.flow_hosts).is_empty()
    }
}

impl OAuthHostScope {
    /// The id this scope's hosts are keyed by.
    pub fn id(&self) -> FlowId {
        self.id
    }

    /// Admit `hosts` for this scope only (the same cap as a flow's).
    pub fn attach(&self, hosts: impl IntoIterator<Item = String>) -> Result<(), CapabilityError> {
        match self.caps.upgrade() {
            Some(caps) => caps.oauth_flow_attach(self.id, hosts),
            None => Ok(()),
        }
    }

    /// Reach one host with this scope's hosts admitted, exactly as
    /// [`Capabilities::oauth_flow_net_request`] does for a flow.
    pub fn net_request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        match self.caps.upgrade() {
            Some(caps) => caps.oauth_flow_net_request(self.id, method, url, headers, body),
            None => Err(CapabilityError::Io(
                "the capability engine this scope belongs to is gone".to_string(),
            )),
        }
    }
}

impl std::fmt::Debug for OAuthHostScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthHostScope")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Releasing is the drop path, deliberately: an operation that fails or unwinds
/// must not leave its hosts behind for the next one to inherit (the #610/#617
/// lesson).
impl Drop for OAuthHostScope {
    fn drop(&mut self) {
        if let Some(caps) = self.caps.upgrade() {
            caps.oauth_flow_clear(self.id);
        }
    }
}

/// The most callback connections one flow serves at once (gh #629 §3).
///
/// A loopback port is reachable by any local process, so the per-connection
/// threads need a ceiling. Past it a connection is refused with `503` and no
/// flow state is touched; the flow keeps waiting.
const MAX_OAUTH_CONNECTIONS: usize = 32;

/// One live worker's permit: dropping it (on return **or** unwind) gives the
/// slot back, so the cap cannot leak itself closed.
struct ConnectionSlot(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Refuse one connection over the cap without reading it.
fn refuse_callback_connection(mut stream: std::net::TcpStream) {
    use std::io::Write as _;
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(500)));
    let _ = stream.write_all(
        b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
    );
}

/// Serve one callback connection: read the request line (with the flow's
/// patience), route it by path then state, and complete the flow once.
///
/// Runs on its own thread so an idle pre-connect cannot stall `accept()`
/// (gh #629 §3). Every early return leaves the flow untouched, which is what
/// makes a probe, a favicon request, or a wrong-state callback harmless.
fn serve_callback_connection(
    mut stream: std::net::TcpStream,
    path_for_thread: &str,
    state_for_thread: &str,
    cell_for_thread: &FlowCell,
    tx: &std::sync::mpsc::Sender<Vec<(String, String)>>,
) {
    use std::io::{Read, Write};
    // Read until a full request line arrives, the peer goes away, or patience
    // runs out - one read is not enough: a client can connect and then sit on
    // the socket for a beat (a descheduled test thread, a browser's
    // preconnect), and answering the empty read would close the connection
    // under it and fail its write with EPIPE, which is exactly how this
    // flaked on macOS CI. A connection that never sends a query-carrying
    // request line is a probe or a stray; it does not consume the flow.
    //
    // BSD and Linux disagree about whether an accepted socket inherits the
    // listener's nonblocking flag: on macOS it does, so the first read would
    // come back WouldBlock before the client had typed. Explicitly blocking,
    // the read_timeout below is the only clock in play on both platforms.
    let _ = stream.set_nonblocking(false);
    // The row `oauth_callback_survives_a_client_that_connects_before_it_writes`
    // pins this patience for a client that connects and then waits 5.5s
    // before writing. The accept loop is free now, so the patience no longer
    // costs another connection its turn.
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(60)));
    let mut buf = vec![0u8; 8192];
    let mut filled = 0usize;
    let mut target: Option<String> = None;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => {
                filled += n;
                let text = String::from_utf8_lossy(&buf[..filled]);
                if let Some(line) = text.lines().next()
                    && let Some(t) = line.split_whitespace().nth(1)
                {
                    target = Some(t.to_string());
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let Some(target) = target else {
        return;
    };
    // The routing key: this flow's own path, then the query, then the `state`
    // inside it. A request that fails any of these is answered without
    // touching the flow.
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target.as_str(), None),
    };
    if path != path_for_thread {
        reply(&mut stream, "404 Not Found", "not this flow's callback");
        return;
    }
    let params = query.map(super::parse_callback_query).unwrap_or_default();
    let state = params
        .iter()
        .find(|(key, _)| key == "state")
        .map(|(_, value)| value.as_str())
        .unwrap_or_default();
    if state != state_for_thread {
        reply(
            &mut stream,
            "404 Not Found",
            "this callback does not belong to the flow",
        );
        return;
    }
    if !cell_for_thread.complete() {
        // Already answered: a replayed callback, a second tab, a refresh. The
        // code it carried is not forwarded a second time.
        reply(
            &mut stream,
            "409 Conflict",
            "this sign-in has already completed",
        );
        return;
    }
    let page = super::loopback_oauth_page();
    let _ = stream.write_all(page.as_bytes());
    let _ = tx.send(params);
    // The listener stays up until the flow is **ended**, so a second tab gets
    // the `409` above rather than a connection reset, and the port closes the
    // moment the extension ends the flow.
}

/// The `scheme://host:port` prefix of a URL, for matching a pasted callback to
/// the flow that bound it.
fn url_origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    (!authority.is_empty()).then(|| format!("{scheme}://{authority}"))
}

/// The path component of a URL, when it has one.
fn url_path(url: &str) -> Option<String> {
    let origin = url_origin(url)?;
    let rest = &url[origin.len()..];
    let path = rest.split(['?', '#']).next().unwrap_or("");
    (!path.is_empty()).then(|| path.to_string())
}

/// A short reply that never echoes the request target (gh #629 §2: a stray
/// request gets no reflection of what it asked for).
fn reply(stream: &mut std::net::TcpStream, status: &str, body: &str) {
    use std::io::Write;
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/plain; charset=utf-8\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}
