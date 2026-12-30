//! The net capability's routing, consent and exchange (gh #629 split this
//! file by subject when it reached gate 11's ceiling: `body.rs` owns the
//! streaming read and its checkout guard, `oauth.rs` owns the loopback flow).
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
    const DENY: Ask<'static> = Ask {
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

mod body;
mod oauth;
pub(crate) use body::{DEFAULT_BODY_READ_TIMEOUT, DEFAULT_HEADER_TIMEOUT};
pub(crate) use oauth::OAuthFlow;
pub use oauth::OAuthHostScope;

impl Capabilities {
    // ------------------------------------------------------------------
    // net / net-local (capability catalog, ADR-0011)
    // ------------------------------------------------------------------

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
        self.net_request_once(method, url, headers, body, Ask::DENY, None)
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
        self.net_request_once(method, url, headers, body, ask, None)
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
        self.net_request_with(method, url, headers, body, Ask::DENY, Some(flow), None)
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
        self.net_request_once(method, url, headers, body, Ask::asking(None), None)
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
        self.net_request_once(method, url, headers, body, Ask::asking(deadline), None)
    }

    /// [`Self::net_request`] with the consent budget made explicit: the
    /// retry after an approval passes `false` and can only ever deny.
    fn net_request_once(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        ask: Ask<'_>,
        flow: Option<FlowId>,
    ) -> Result<u32, CapabilityError> {
        self.net_request_with(method, url, headers, body, ask, flow, None)
    }

    /// The real dispatch. `flow` names the one flow whose host set is admitted
    /// (gh #418 Phase D); every other caller passes `None`, which is what keeps a
    /// discovered host out of ordinary traffic - and what keeps one flow's hosts
    /// out of another's (gh #632).
    #[allow(clippy::too_many_arguments)] // one dispatch seam: the approved pattern rides the retry (gh #717).
    fn net_request_with(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        ask: Ask<'_>,
        flow: Option<FlowId>,
        approved: Option<&lca_permissions::NetPattern>,
    ) -> Result<u32, CapabilityError> {
        // Gh #302: "declared with no hosts" is the consent-first shape
        // (webfetch ships exactly that), so declaration is the gate here,
        // not a non-empty host list. A sandbox that never declared `net`
        // or `net-local` still gets the flat NotGranted refusal.
        if !self.grants.net_declared
            && self.grants.net.is_empty()
            && self.grants.net_local.is_empty()
            && self.live_adhoc_net().is_empty()
        {
            return Err(self.refused(
                "net",
                url,
                CapabilityError::NotGranted("no network capability declared".to_string()),
            ));
        }
        let uri: hyper::Uri = url.parse().map_err(|err| {
            self.refused(
                "net",
                url,
                CapabilityError::Invalid(format!("bad url: {err}")),
            )
        })?;
        let scheme = uri.scheme_str().unwrap_or("").to_string();
        let host = uri
            .host()
            .ok_or_else(|| {
                self.refused(
                    "net",
                    url,
                    CapabilityError::Invalid("url has no host".into()),
                )
            })?
            .to_ascii_lowercase();
        let port = match uri.port_u16() {
            Some(port) => port,
            None if scheme == "https" => 443,
            None if scheme == "http" => 80,
            None => {
                return Err(self.refused(
                    "net",
                    url,
                    CapabilityError::Invalid("url scheme needs an explicit port".into()),
                ));
            }
        };
        // Gh #733: an unusable proxy stops the request before any DNS check or
        // consent question. `Invalid` is not retried by providers.
        self.proxies
            .endpoint_for(&scheme, &host, port)
            .map_err(|err| CapabilityError::Invalid(err.to_string()))?;

        // Tier1: named hosts (`net` grants plus ad hoc attachments, plus the
        // OAuth flow's own discovered hosts when this *is* the flow).
        let declared_hit = self.grants.net.iter().find(|p| p.matches_host(&host));
        let mut adhoc = self.live_adhoc_net();
        if let Some(flow) = flow {
            for pattern in self.oauth_flow_hosts(flow) {
                if !adhoc.contains(&pattern) {
                    adhoc.push(pattern);
                }
            }
        }
        if let Some(approved) = approved
            && !adhoc.contains(approved)
        {
            adhoc.push(approved.clone());
        }
        let adhoc_hit = adhoc.iter().find(|p| p.matches_host(&host));
        if let Some(pattern) = declared_hit.or(adhoc_hit) {
            let is_adhoc = adhoc_hit.is_some();
            // A bracketed IPv6 literal (`[::1]`, how a URL spells one) has to
            // lose its brackets before it can be parsed as an address; without
            // that, a loopback IdP reached as `http://[::1]:PORT` was refused
            // plain http even though `localhost` was granted (gh #418 Phase D,
            // found by the portable-host fallback in the two-host test).
            let local_named = is_local_name(&host);
            let adhoc_local = is_adhoc && local_named;
            if scheme != "https" && !adhoc_local {
                return Err(self.refused(
                    "net",
                    url,
                    CapabilityError::Permission(format!(
                        "`net` grants HTTPS only (refused {scheme} to {host})"
                    )),
                ));
            }
            if !adhoc_local && !pattern.matches(&host, port) {
                // The hostname matched but the port did not: FR-PERM-5's
                // deny-and-record for a mismatched target.
                return Err(self.refused(
                    "net",
                    url,
                    CapabilityError::Permission(format!(
                        "port {port} on {host} is not granted by `{}`",
                        // reconstruct the pattern text for the record
                        host
                    )),
                ));
            }
            if !adhoc_local {
                // An ad hoc grant naming a literal local address consented
                // to that address (FR-PERM-16); a hostname grant gets the
                // rebinding check (FR-PERM-13), recorded distinctly.
                let addrs = self.resolve_addrs(&host, port)?;
                if addrs.iter().any(|addr| is_local_address(*addr)) {
                    return Err(self.refused(
                        "net",
                        url,
                        CapabilityError::Permission(format!(
                            "rebinding: {host} resolves to a local address"
                        )),
                    ));
                }
                // Connect to the address just checked, not a fresh lookup.
                self.pin(&host, &addrs);
            }
            return self.http_exchange(method, url, headers, body, ask.stop);
        }

        // Tier2: local network.
        if scheme != "http" && scheme != "https" {
            return Err(self.refused(
                "net-local",
                url,
                CapabilityError::Permission("net-local grants HTTP or HTTPS only".into()),
            ));
        }
        // Declared-but-unmatched targets are ordinary denials
        // (FR-PERM-5); the recorded capability is whichever family this
        // sandbox declared, so an IP literal with only `net` granted is
        // a `net` denial, not a phantom `net-local` one. Only "no grant
        // family at all" reached the top's NotGranted.
        let capability = if self.grants.net_local.is_empty() {
            "net"
        } else {
            "net-local"
        };
        if self.grants.net_local.iter().any(|p| p.matches_name(&host)) {
            return self.http_exchange(method, url, headers, body, ask.stop);
        }
        if let Ok(ip) = host.parse::<IpAddr>() {
            let ip = normalize_ip(ip);
            if self.grants.net_local.iter().any(|p| p.matches_ip(ip))
                || (is_local_address(ip)
                    // An ad hoc grant naming a literal local address
                    // consented to that address (FR-PERM-16): host match
                    // only, exactly like tier1's ad hoc local rule.
                    && adhoc.iter().any(|p| p.matches_host(&host)))
            {
                return self.http_exchange(method, url, headers, body, ask.stop);
            }
            // Gh #302: consent covers an ungranted local target too -
            // it is the same "nothing covers this" case as tier 1's tail,
            // reached by a different route.
            if ask.may_ask
                && let Some(approved) = self.consent_to_host(&host, port, ask)
            {
                // The retry keeps the same admission set: an approval must not
                // silently narrow an OAuth flow's reach (gh #418 Phase D).
                return self.net_request_with(
                    method,
                    url,
                    headers,
                    body,
                    Ask {
                        may_ask: false,
                        ..ask
                    },
                    flow,
                    Some(&approved),
                );
            }
            return Err(self.refused(
                capability,
                url,
                CapabilityError::Permission(format!("{ip} matches no granted local range")),
            ));
        }
        if !self.grants.net_local.is_empty() {
            // A name that will not resolve inside the local space is a
            // plain denial, not an I/O failure (FR-PERM-5).
            let addrs = self.resolve_addrs(&host, port).unwrap_or_default();
            if addrs.is_empty() {
                return Err(self.refused(
                    capability,
                    url,
                    CapabilityError::Permission(format!(
                        "cannot resolve {host} to a granted local address"
                    )),
                ));
            }
            if !addrs.is_empty()
                && addrs
                    .iter()
                    .all(|addr| self.grants.net_local.iter().any(|p| p.matches_ip(*addr)))
            {
                self.pin(&host, &addrs);
                return self.http_exchange(method, url, headers, body, ask.stop);
            }
            return Err(self.refused(
                capability,
                url,
                CapabilityError::Permission(format!(
                    "{host} resolves outside the granted local ranges"
                )),
            ));
        }
        // Gh #302: nothing covers this host. Where a prompt is reachable
        // this is where the user gets to attach it (FR-PERM-16) instead of
        // reading a dead end; headless and deny-rule paths answer "no" and
        // fall through to exactly the refusal above.
        if ask.may_ask
            && let Some(approved) = self.consent_to_host(&host, port, ask)
        {
            return self.net_request_with(
                method,
                url,
                headers,
                body,
                Ask {
                    may_ask: false,
                    ..ask
                },
                flow,
                Some(&approved),
            );
        }
        Err(self.refused(
            capability,
            url,
            CapabilityError::Permission(format!("{host}:{port} matches no granted pattern")),
        ))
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

    /// Execute the HTTP exchange and park the buffered response in the
    /// handle table.
    fn http_exchange(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        stop: Option<&crate::CancelFlag>,
    ) -> Result<u32, CapabilityError> {
        log_http_request(method, url, headers, body);
        let started = std::time::Instant::now();
        let http_method = hyper::Method::from_bytes(method.as_bytes())
            .map_err(|err| CapabilityError::Invalid(format!("bad method {method}: {err}")))?;
        let mut builder = hyper::Request::builder().method(http_method).uri(url);
        let mut has_user_agent = false;
        for (key, value) in headers {
            if key.eq_ignore_ascii_case("user-agent") {
                has_user_agent = true;
            }
            let name = hyper::header::HeaderName::from_bytes(key.as_bytes())
                .map_err(|err| CapabilityError::Invalid(format!("bad header name {key}: {err}")))?;
            let value =
                hyper::header::HeaderValue::from_bytes(value.as_bytes()).map_err(|err| {
                    CapabilityError::Invalid(format!("bad header value for {key}: {err}"))
                })?;
            builder = builder.header(name, value);
        }
        // V2 (ADR-0031): one generic User-Agent at the net gate when the
        // caller sets none. Traffic hygiene, not provider semantics, so it
        // lives here rather than in each extension.
        if !has_user_agent {
            builder = builder.header(hyper::header::USER_AGENT, default_user_agent());
        }
        let mut request = builder
            .body(Full::new(hyper::body::Bytes::copy_from_slice(
                body.unwrap_or(&[]),
            )))
            .map_err(|err| CapabilityError::Invalid(format!("bad request: {err}")))?;
        self.proxies
            .prepare(&mut request)
            .map_err(|err| CapabilityError::Invalid(err.to_string()))?;
        // Gh #629 §1: the head is bounded. A peer that accepts the connection
        // and never answers used to block this thread forever (the request
        // future has no deadline of its own), which is a capability an
        // extension can be wedged on. The body keeps its own, longer clock.
        let deadline = self.http_header_timeout();
        let response = match self.drive_cancellable(stop, async {
            tokio::time::timeout(deadline, self.client.request(request)).await
        }) {
            Ok(Ok(Ok(response))) => response,
            Ok(Err(_elapsed)) => {
                return Err(CapabilityError::Timeout(format!(
                    "no response headers within {}s",
                    deadline.as_secs()
                )));
            }
            Ok(Ok(Err(err))) => {
                // hyper's Display stops at "client error (Connect)"; walk the
                // source chain so the actual connect/TLS cause is visible
                // (a pinned-DNS failure and a refused socket look identical
                // otherwise).
                let mut chain = err.to_string();
                let mut source = std::error::Error::source(&err);
                while let Some(cause) = source {
                    chain.push_str(": ");
                    chain.push_str(&cause.to_string());
                    source = cause.source();
                }
                return Err(CapabilityError::Io(format!("request failed: {chain}")));
            }
            Err(cancelled) => return Err(cancelled),
        };
        let status = response.status().as_u16();
        let response_headers = response
            .headers()
            .iter()
            .map(|(key, value)| {
                (
                    key.as_str().to_string(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect::<Vec<_>>();
        log_http_response(status, started.elapsed().as_millis(), &response_headers);
        // The head arrives before the body does: nothing is buffered
        // here, the reader pulls frames as the server sends them
        // (capability catalog: streaming body reader).
        let mut table = lock(&self.handles);
        let id = table.next;
        table.next += 1;
        table.entries.insert(
            id,
            HandleEntry::Response {
                status,
                headers: response_headers,
                body: ResponseBody::Live(Box::new(response.into_body())),
                owner: 0,
            },
        );
        Ok(id)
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
