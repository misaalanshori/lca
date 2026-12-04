//! The loopback OAuth flow (FR-PROV-3, FR-PROV-4; gh #629 §2's one flow
//! per path).

use super::*;

/// One in-flight loopback OAuth flow: the receiver half lives here, the
/// listener runs on its own thread (FR-PROV-3; the extension never binds).
pub(crate) struct OAuthFlow {
    /// The path this flow registered (`/callback`). A loopback request is
    /// answered only when its own path matches exactly (gh #629 §2).
    pub(crate) redirect_path: String,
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
    pub fn oauth_begin(
        &self,
        redirect_path: &str,
        state: &str,
    ) -> Result<(String, u32), CapabilityError> {
        // A new flow starts uncancelled: a cancel from earlier work must not
        // poison this wait (the host's interrupt is what sets it).
        self.cancelled
            .store(false, std::sync::atomic::Ordering::SeqCst);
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
        let (tx, rx) = std::sync::mpsc::channel::<Vec<(String, String)>>();
        // A second sender so the manual-callback fallback can wake the wait
        // without the loopback listener (R4).
        let tx_for_manual = tx.clone();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_for_thread = stop.clone();
        let cell = std::sync::Arc::new(FlowCell::new());
        let cell_for_thread = cell.clone();
        let path_for_thread = redirect_path.to_string();
        let state_for_thread = state.to_string();
        listener
            .set_nonblocking(true)
            .map_err(|err| CapabilityError::Io(err.to_string()))?;
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
            while !stop_for_thread.load(std::sync::atomic::Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Read until a full request line arrives, the peer
                        // goes away, or patience runs out - one read is not
                        // enough: a client can connect and then sit on the
                        // socket for a beat (a descheduled test thread, a
                        // browser's preconnect), and answering the empty
                        // read would close the connection under it and
                        // fail its write with EPIPE, which is exactly how
                        // this flaked on macOS CI. A connection that never
                        // sends a query-carrying request line is a probe or
                        // a stray; it does not consume the flow, the loop
                        // just goes back to accepting.
                        // BSD and Linux disagree about whether an
                        // accepted socket inherits the listener's
                        // nonblocking flag: macOS it does, so the first
                        // read would come back WouldBlock before the
                        // client had typed, get treated as "peer gone",
                        // and close the connection under it. Explicitly
                        // blocking, the read_timeout below is the only
                        // clock in play on both platforms.
                        let _ = stream.set_nonblocking(false);
                        // Unchanged on purpose: the row
                        // `oauth_callback_survives_a_client_that_connects_before_it_writes`
                        // pins the listener's patience for a client that
                        // connects and then waits 5.5s before writing (a
                        // descheduled thread, a preconnect). Shortening this
                        // window would trade that guarantee for the
                        // single-thread stall the issue records, which is a
                        // separate change with its own rows.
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
                            continue;
                        };
                        // The routing key: this flow's own path, then the
                        // query, then the `state` inside it. A request that
                        // fails any of these is answered without touching the
                        // flow, and the listener keeps waiting.
                        let (path, query) = match target.split_once('?') {
                            Some((path, query)) => (path, Some(query)),
                            None => (target.as_str(), None),
                        };
                        if path != path_for_thread {
                            reply(&mut stream, "404 Not Found", "not this flow's callback");
                            continue;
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
                            continue;
                        }
                        if !cell_for_thread.complete() {
                            // Already answered: a replayed callback, a second
                            // tab, a refresh. The code it carried is not
                            // forwarded a second time.
                            reply(
                                &mut stream,
                                "409 Conflict",
                                "this sign-in has already completed",
                            );
                            continue;
                        }
                        let page = super::loopback_oauth_page();
                        let _ = stream.write_all(page.as_bytes());
                        let _ = tx.send(params);
                        // The listener stays up until the flow is **ended**, so
                        // a second tab gets the `409` above rather than a
                        // connection reset, and the port closes the moment the
                        // extension ends the flow (every in-tree caller does,
                        // right after the wait returns).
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
                    expected_state: state.to_string(),
                    cell,
                    rx: Some(rx),
                    stop,
                    tx: tx_for_manual,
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
        crate::open_url(url).map_err(CapabilityError::Io)
    }

    /// Wait for the flow's callback; returns its parsed query parameters,
    /// a timeout (the catalog's 300-second default comes from the manifest;
    /// the per-thread deadline above is the hard ceiling), or a cancellation.
    ///
    /// The flow is removed from the map on **every** return, so an ended or
    /// completed flow cannot be addressed again (gh #629: a lingering entry is
    /// what let a pasted callback land in a dead flow).
    pub fn oauth_await(&self, handle: u32) -> Result<Vec<(String, String)>, CapabilityError> {
        let timeout = lock(&self.oauth_timeout).unwrap_or_else(|| {
            self.grants
                .oauth
                .as_ref()
                .map(|settings| settings.timeout_seconds)
                .unwrap_or(300)
        });
        let (receiver, cell) = {
            let mut flows = lock(&self.flows);
            let flow = flows
                .get_mut(&handle)
                .ok_or_else(|| CapabilityError::NotFound(format!("unknown oauth flow {handle}")))?;
            let receiver = flow.rx.take().ok_or_else(|| {
                CapabilityError::Invalid(format!("oauth flow {handle} is already awaited"))
            })?;
            (receiver, flow.cell.clone())
        };
        // Poll in short slices rather than one long receive: a host wait must
        // observe the cancellation flag within NFR-21's window, and the epoch
        // bump that cancels a WASM call cannot interrupt blocked host code.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
        loop {
            if self.is_cancelled() {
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
                    return Err(CapabilityError::Io(format!(
                        "oauth flow {handle} listener ended"
                    )));
                }
            }
        }
    }

    /// Abandon a flow and stop its listener.
    ///
    /// Only the addressed flow: a second flow's end cannot touch a first one
    /// that is still waiting (gh #629 §2). The entry is removed when nobody is
    /// awaiting it, and the awaiter removes it on its way out otherwise.
    pub fn oauth_end(&self, handle: u32) -> Result<(), CapabilityError> {
        let mut flows = lock(&self.flows);
        let Some(flow) = flows.get(&handle) else {
            return Err(CapabilityError::NotFound(format!(
                "unknown oauth flow {handle}"
            )));
        };
        flow.cell.end();
        flow.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // A live awaiter holds the receiver, and removing the flow would drop
        // the sender under it (turning "ended" into "listener ended"). It
        // removes its own entry when it observes the state.
        if flow.rx.is_some() {
            flows.remove(&handle);
        }
        Ok(())
    }

    /// Drop a finished flow's entry; a no-op when it is already gone.
    fn forget_flow(&self, handle: u32) {
        lock(&self.flows).remove(&handle);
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
                let bound = lock(&self.oauth_begun);
                let url = bound
                    .iter()
                    .rev()
                    .find(|url| url_origin(url).as_deref() == Some(origin.as_str()))
                    .ok_or_else(|| {
                        CapabilityError::NotFound(format!("no oauth flow is bound to {origin}"))
                    })?
                    .clone();
                let bound_path = url_path(&url).unwrap_or_default();
                if let Some(pasted_path) = pasted_path
                    && pasted_path != bound_path
                {
                    return Err(CapabilityError::NotFound(format!(
                        "{origin}{pasted_path} is not a callback of any oauth flow"
                    )));
                }
                awaiting
                    .iter()
                    .find(|(_, flow)| flow.redirect_path == bound_path)
                    .map(|(id, flow)| (**id, *flow))
                    .ok_or_else(|| {
                        CapabilityError::NotFound(format!(
                            "no starting oauth flow is bound to {origin}{bound_path}"
                        ))
                    })?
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
