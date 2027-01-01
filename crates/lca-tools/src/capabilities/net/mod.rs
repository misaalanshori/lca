//! The net capability's routing, consent and exchange (gh #629 split this
//! file by subject when it reached gate 11's ceiling: `body.rs` owns the
//! streaming read and its checkout guard, `oauth.rs` owns the loopback flow,
//! `admit.rs` owns the decision and exchange and `hostname.rs` the name-only
//! check a browser transport needs; gh #686).
//!
//! Behaviour unchanged by the split: every public path is
//! `lca_tools::Capabilities::<name>` as before, and the module is the same
//! module a file named `net.rs` was.

use super::MAX_OAUTH_FLOW_HOSTS;
use super::*;

/// Recorded when a call that already gave up asked for consent anyway (gh #634).
///
/// A given-up call asks nothing, so this text is evidence rather than a message
/// the user sees on screen: it says which host a dead fetch would have asked
/// about, and that no modal was raised for it.
const ABANDONED_CONSENT: &str =
    "the call gave up before asking (its own timeout expired); no consent was requested";

/// Whether `deadline` has passed (no deadline never has).
pub(super) fn past(deadline: Option<std::time::Instant>) -> bool {
    deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline)
}

/// Lowercase, bracket-free, trailing-dot-free host spelling (gh #777).
pub(super) fn normalize_host(host: &str) -> String {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// `www.HOST` and `HOST` are one site everywhere approvals are checked.
pub(super) fn site_variants(host: &str) -> Vec<String> {
    let host = normalize_host(host);
    if let Some(bare) = host.strip_prefix("www.") {
        vec![host.clone(), bare.to_string()]
    } else {
        vec![host.clone(), format!("www.{host}")]
    }
}

/// Whether a host names the local machine or local network: an address the
/// canonical local ranges cover, `localhost`, or a name under `.localhost` /
/// `.local`. Shared by the consent question's pattern and its `public_site`
/// flag so a local host can never be treated as a public website (gh #777).
pub(super) fn is_local_name(host: &str) -> bool {
    let lower = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    lower
        .parse::<IpAddr>()
        .map(is_local_address)
        .unwrap_or(false)
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
}

/// `None` when `limit` passed first. The only timer in the network path.
pub(super) async fn within<F: std::future::Future>(
    limit: std::time::Duration,
    future: F,
) -> Option<F::Output> {
    crate::rt::timeout(limit, future).await.ok()
}

/// How one request may ask for consent: the two facts that travel together.
///
/// `may_ask` is a property of the *call* (gh #302) and `deadline` is the caller's
/// own budget (gh #634); one belongs to the other, because a caller with a
/// deadline is by definition one that bounds its work and therefore one whose
/// ask a human is expected to answer.
#[derive(Clone, Copy, Default)]
pub(super) struct Ask<'a> {
    /// Whether an ungranted host may be offered for consent.
    pub(super) may_ask: bool,
    /// When the caller gives up asking (gh #634).
    pub(super) deadline: Option<std::time::Instant>,
    /// A per-request stop flag: when it fires the in-flight exchange is
    /// dropped, closing the connection (gh #767).
    pub(super) stop: Option<&'a crate::CancelFlag>,
}

impl Ask<'static> {
    /// Never ask: a provider probe or a retry after an approval, where a second
    /// modal cannot fix the refusal it just got.
    pub(super) const DENY: Ask<'static> = Ask {
        may_ask: false,
        deadline: None,
        stop: None,
    };

    /// A user-initiated call, with an optional deadline.
    pub(super) fn asking(deadline: Option<std::time::Instant>) -> Ask<'static> {
        Ask {
            may_ask: true,
            deadline,
            stop: None,
        }
    }
}

mod admit;
mod body;
mod hostname;
mod oauth;
pub(crate) use body::{DEFAULT_BODY_READ_TIMEOUT, DEFAULT_HEADER_TIMEOUT};
pub(crate) use oauth::OAuthFlow;
pub use oauth::OAuthHostScope;

impl Capabilities {
    // ------------------------------------------------------------------
    // net / net-local (capability catalog, ADR-0011)
    // ------------------------------------------------------------------

    /// Whether a deny rule refuses this host or `host:port` (gh #777).
    pub(super) fn host_denied(&self, host: &str, port: u16, local: bool) -> bool {
        let store = lock(&self.store);
        site_variants(host).iter().any(|candidate| {
            let action = |name: String| Action::Net {
                host: name,
                public_site: !local,
            };
            store.rule_denied(&self.project, &action(candidate.clone()))
                || store.rule_denied(&self.project, &action(format!("{candidate}:{port}")))
        })
    }

    /// Start an outbound request through the host (the `net` and
    /// `net-local` dispatch rules from the capability catalog, applied
    /// once here): named internet hosts under `net` rules (HTTPS only,
    /// rebinding refused, FR-PERM-13), local names/addresses/cidrs under
    /// `net-local` rules (HTTP allowed, ADR-0011), and user-attached ad
    /// hoc hosts (FR-PERM-16). Every refusal is recorded (FR-PERM-5).
    pub fn net_request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        self.request(method, url, headers, body, Ask::DENY, None, None)
    }

    /// [`Self::net_request`] with a stop flag: cancelling it drops the
    /// in-flight exchange, which closes the HTTP/1.1 connection (gh #767).
    pub fn net_request_until(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        stop: &crate::CancelFlag,
    ) -> Result<u32, CapabilityError> {
        let ask = Ask {
            stop: Some(stop),
            ..Ask::DENY
        };
        self.request(method, url, headers, body, ask, None, None)
    }

    /// Reach one host **for one OAuth flow only** (gh #418 Phase D, gh #632).
    ///
    /// An MCP server's authorization server can live on a host the static
    /// grant list never names: the 401's `resource_metadata` or the RFC 8414
    /// issuer points somewhere else (Auth0, Okta, Sentry). Granting every
    /// such host permanently would widen what ordinary tool traffic can
    /// reach, which is not what the user consented to. So the caller attaches
    /// the discovered hosts to **its own flow** with
    /// [`Self::oauth_flow_attach`], runs that flow's requests through this
    /// method, and the hosts disappear when that flow ends.
    ///
    /// The set is per flow, which is the whole point of taking `flow`: a second
    /// sign-in or refresh in the same process attaches and releases its own
    /// hosts, so it can neither reach another flow's IdP nor clear it
    /// mid-exchange (gh #632). The set is **only** consulted here:
    /// [`Self::net_request`] sees the static grants alone, so a flow host can
    /// never carry ordinary traffic. Loopback `http://` is allowed (RFC 8252,
    /// and how a local IdP is reached); everything else must be `https://`,
    /// checked before any request leaves.
    pub fn oauth_flow_net_request(
        &self,
        flow: FlowId,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        self.request(method, url, headers, body, Ask::DENY, Some(flow), None)
    }

    /// The host patterns reachable for one flow (empty outside one).
    pub fn oauth_flow_hosts(&self, flow: FlowId) -> Vec<lca_permissions::NetPattern> {
        lock(&self.flow_hosts)
            .get(&flow)
            .cloned()
            .unwrap_or_default()
    }

    /// Attach the hosts a sign-in will need. Extends the set: the caller may
    /// attach in two waves (the discovery URLs it can see, then the endpoints
    /// discovery named).
    ///
    /// **Bounded** (gh #290 design point 5): the host list comes from a
    /// metadata document, which is attacker-influenced input, so one flow may
    /// hold at most [`MAX_OAUTH_FLOW_HOSTS`] distinct hosts. The check is
    /// against the cap *after* the whole wave is parsed and deduplicated, so
    /// attaching the same host twice is free and a wave that would exceed the
    /// cap is refused whole - a partially applied wave would leave the flow
    /// reaching some of what it asked for and failing later at a request whose
    /// denial names no reason.
    pub fn oauth_flow_attach(
        &self,
        flow: FlowId,
        hosts: impl IntoIterator<Item = String>,
    ) -> Result<(), CapabilityError> {
        let mut patterns = Vec::new();
        for host in hosts {
            let pattern = lca_permissions::parse_net_pattern(&host).map_err(|err| {
                CapabilityError::Invalid(format!("OAuth host {host:?} is not usable: {err}"))
            })?;
            if !patterns.contains(&pattern) {
                patterns.push(pattern);
            }
        }
        let merged: Vec<lca_permissions::NetPattern> = {
            let all = lock(&self.flow_hosts);
            let mut merged = all.get(&flow).cloned().unwrap_or_default();
            for pattern in patterns {
                if !merged.contains(&pattern) {
                    merged.push(pattern);
                }
            }
            merged
        };
        if merged.len() > MAX_OAUTH_FLOW_HOSTS {
            return Err(CapabilityError::Invalid(format!(
                "an OAuth flow may admit at most {MAX_OAUTH_FLOW_HOSTS} hosts; this one asked for {}",
                merged.len()
            )));
        }
        lock(&self.flow_hosts).insert(flow, merged);
        Ok(())
    }

    /// Drop one flow's hosts. Called when that flow ends, whatever the outcome,
    /// and by [`OAuthHostScope`]'s drop; a no-op for a flow nobody attached to.
    pub fn oauth_flow_clear(&self, flow: FlowId) {
        lock(&self.flow_hosts).remove(&flow);
    }

    /// [`Self::net_request`] for a **user-initiated** call: where a prompt
    /// is reachable, an ungranted host is offered as an ad hoc `net` grant
    /// (gh #302, FR-PERM-16) instead of failing outright, and an approval
    /// re-runs the dispatch once.
    ///
    /// This is deliberately *not* what `net_request` does. Most network
    /// calls inside this host are not the user's intent - `discover_models`
    /// probes an endpoint and falls back to a curated list on any error,
    /// and a provider's login flow has its own consent already. Turning
    /// every one of those into a modal would ask the same question twice
    /// (the second time from a background thread, with no user action
    /// behind it) and would leave a spinner behind a modal nobody expected.
    /// So the ask is a property of the *call*, not of the capability: the
    /// tool path that the model or the user deliberately invoked opts in
    /// here, and everything else keeps the plain deny. The deny remains the
    /// enforcement backstop either way - an approval is what lets the
    /// request out, never the absence of a prompt.
    pub fn net_request_asking(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        // One consent round per request: an approval re-runs the whole
        // dispatch, so a refusal consent cannot fix (a port pin, a
        // rebinding address) still ends in the honest denial instead of
        // looping.
        self.request(method, url, headers, body, Ask::asking(None), None, None)
    }

    /// [`Self::net_request_asking`] with the caller's **deadline** (gh #634).
    ///
    /// A tool that bounds its own work (`webfetch`'s `timeout`) must not leave a
    /// consent modal waiting after it has given up: the ask would be answered
    /// minutes later, into a fetch nobody is waiting for, and the prompt's lock
    /// is held for all that time. So the deadline rides the ask -
    /// [`lca_permissions::PermissionPrompt::ask_until`] - and the two facts are
    /// then the same instant: the call gives up, and the question stops being
    /// asked. A request that arrives **after** the deadline is refused without a
    /// modal at all, which is what stops an abandoned worker from opening one.
    pub fn net_request_asking_until(
        &self,
        deadline: Option<std::time::Instant>,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        self.request(
            method,
            url,
            headers,
            body,
            Ask::asking(deadline),
            None,
            None,
        )
    }

    /// Ask for one host's consent through the permission layer's own
    /// `net` action (gh #302): the same modal, grant store, deny-rule
    /// precedence, yolo answer and session-pattern semantics every other
    /// approval uses, so this builds no second prompt path.
    ///
    /// The pattern the user (or the countdown) just approved, or `None` when
    /// the request stays refused.
    pub(super) fn consent_to_host(
        &self,
        host: &str,
        port: u16,
        ask: Ask<'_>,
    ) -> Option<lca_permissions::NetPattern> {
        self.consent_to_host_as("net", host, port, ask)
    }

    /// [`Self::consent_to_host`] recording refusals under `capability`, so
    /// `browse`'s questions land in its own denial journal (gh #771).
    pub(super) fn consent_to_host_as(
        &self,
        capability: &str,
        host: &str,
        port: u16,
        ask: Ask<'_>,
    ) -> Option<lca_permissions::NetPattern> {
        // Gh #634: a call that has already given up asks nothing. Without this
        // check an abandoned worker could still raise a modal **after** its
        // deadline - the ask would be waiting on a human for a fetch nobody is
        // waiting for, which is the orphan this deadline exists to remove.
        if past(ask.deadline) {
            self.record(capability, host, ABANDONED_CONSENT);
            return None;
        }
        let pattern = self.consent_pattern(host, port);
        let public_site = !is_local_name(host) && host.contains('.');
        let action = Action::Net {
            host: pattern.clone(),
            public_site,
        };
        // Gh #627: a guest on the TUI's own thread must not wait for a modal the
        // TUI is waiting for - the same gate the `ui-dialogs` import passes, now
        // covering the prompt. The answer is an immediate refusal, recorded like
        // every other one.
        if crate::dialogs::dialogs_forbidden() {
            self.record(capability, host, crate::dialogs::LOOP_THREAD_DENIAL);
            return None;
        }
        let decision = {
            // Gh #630: `authorize` takes the store's lock itself and releases it
            // for the modal; the prompt's lock is what keeps one modal at a time.
            let mut prompt = lock(&self.prompt);
            // The deadline rides the ask (gh #634): the prompt stops waiting at
            // the same instant the calling tool gives up, and answers `Denied`,
            // so the lock this holds is released rather than kept for a session.
            authorize_until(
                &self.store,
                &self.project,
                &action,
                self.proposals.as_ref(),
                &mut *prompt,
                None,
                ask.deadline,
            )
        };
        match decision {
            Ok(outcome) if outcome.allowed => lca_permissions::parse_net_pattern(&pattern).ok(),
            Ok(_) => None,
            Err(err) => {
                // A store that cannot persist must not silently become a
                // grant: refuse and let the caller report the denial.
                // No tracing dependency in this crate: the refusal the
                // caller reports carries the store failure's own text.
                let _ = &err;
                None
            }
        }
    }

    /// The ad hoc pattern that will actually cover this request
    /// (ADR-0022's vocabulary): the bare host only when the default
    /// 443 path applies, otherwise `host:port`. A local name needs no
    /// port because the ad hoc local branch in the tier-1 rule matches
    /// on the host alone (FR-PERM-16's literal-address shape).
    fn consent_pattern(&self, host: &str, port: u16) -> String {
        let host = host.trim_end_matches('.');
        if is_local_name(host) || port == 443 {
            host.to_string()
        } else {
            format!("{host}:{port}")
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
        super::resolve_addrs(host, port)
    }

    /// The response's HTTP status.
    pub fn net_response_status(&self, handle: u32) -> Result<u16, CapabilityError> {
        let table = lock(&self.handles);
        match table.entries.get(&handle) {
            Some(HandleEntry::Response { status, .. }) => Ok(*status),
            Some(_) => Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a response"
            ))),
            None => Err(CapabilityError::NotFound(format!(
                "unknown handle {handle}"
            ))),
        }
    }

    /// The response's headers, in receive order.
    pub fn net_response_headers(
        &self,
        handle: u32,
    ) -> Result<Vec<(String, String)>, CapabilityError> {
        let table = lock(&self.handles);
        match table.entries.get(&handle) {
            Some(HandleEntry::Response { headers, .. }) => Ok(headers.clone()),
            Some(_) => Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a response"
            ))),
            None => Err(CapabilityError::NotFound(format!(
                "unknown handle {handle}"
            ))),
        }
    }

    /// Release the response.
    pub fn net_close_response(&self, handle: u32) -> Result<(), CapabilityError> {
        let mut table = lock(&self.handles);
        match table.entries.remove(&handle) {
            Some(HandleEntry::Response { .. }) => Ok(()),
            Some(_) => Err(CapabilityError::Invalid(format!(
                "handle {handle} is not a response"
            ))),
            None => Err(CapabilityError::NotFound(format!(
                "unknown handle {handle}"
            ))),
        }
    }
}

#[cfg(feature = "debug-trace")]
fn truncate_chars(s: &str, max_chars: usize) -> (&str, usize) {
    if let Some((idx, _)) = s.char_indices().nth(max_chars) {
        (&s[..idx], s.len() - idx)
    } else {
        (s, 0)
    }
}

pub(super) fn log_http_request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) {
    #[cfg(feature = "debug-trace")]
    {
        let redacted_url = lca_debug::redact::redact_url(url);
        let header_lines = headers
            .iter()
            .map(|(k, v)| lca_debug::redact::redact_header(k, v))
            .collect::<Vec<_>>()
            .join("; ");
        lca_debug::net::event(
            "http.request",
            &format!(
                "{method} {redacted_url} headers=[{header_lines}] body_bytes={}",
                body.map(|b| b.len()).unwrap_or(0)
            ),
        );
        if let Some(b) = body
            && !b.is_empty()
        {
            let content_type = headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| *value);
            let redacted = lca_debug::redact::wire_body(content_type, b, true);
            let (head, extra) = truncate_chars(&redacted, 4096);
            let preview = if extra > 0 {
                format!("{head}... [+{extra} bytes]")
            } else {
                head.to_string()
            };
            lca_debug::net::event("http.request.body", &preview);
        }
    }
    #[cfg(not(feature = "debug-trace"))]
    {
        let _ = (method, url, headers, body);
    }
}

pub(super) fn log_http_response(status: u16, elapsed_ms: u128, headers: &[(String, String)]) {
    #[cfg(feature = "debug-trace")]
    {
        let resp_header_lines = headers
            .iter()
            .map(|(k, v)| lca_debug::redact::redact_header(k, v))
            .collect::<Vec<_>>()
            .join("; ");
        lca_debug::net::event(
            "http.response",
            &format!("status={status} ms={elapsed_ms} headers=[{resp_header_lines}]"),
        );
    }
    #[cfg(not(feature = "debug-trace"))]
    {
        let _ = (status, elapsed_ms, headers);
    }
}

impl Capabilities {
    /// Log one response body chunk by its handle's stored `content-type`
    /// (gh #761), masking through the shared wire-body rule.
    fn log_response_body_chunk(&self, handle: u32, chunk: &[u8]) {
        #[cfg(feature = "debug-trace")]
        {
            if chunk.is_empty() {
                return;
            }
            let content_type = {
                let table = lock(&self.handles);
                match table.entries.get(&handle) {
                    Some(HandleEntry::Response { headers, .. }) => headers
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                        .map(|(_, value)| value.clone()),
                    _ => None,
                }
            };
            let redacted = lca_debug::redact::wire_body(content_type.as_deref(), chunk, false);
            let (head, extra) = truncate_chars(&redacted, 2048);
            let preview = if extra > 0 {
                format!("{head}... [+{extra} bytes]")
            } else {
                head.to_string()
            };
            lca_debug::net::event("http.response.body", &format!("handle={handle} {preview}"));
        }
        #[cfg(not(feature = "debug-trace"))]
        {
            let _ = (handle, chunk);
        }
    }
}
