//! The net capability's admission decision and exchange (gh #686).
//!
//! Split out of `mod.rs` for gate 11's ceiling. `judge` is what the grants say
//! about one URL (no prompt, no record); `admit` runs the decision, one consent
//! question, the second decision and the refusal record; `exchange` applies the
//! head timeout, cancellation and handle table around the transport trait.

use std::net::IpAddr;

use lca_permissions::{NetPattern, is_local_address, normalize_ip};
use lca_protocol::CapabilityError;

use crate::transport::{AddressPolicy, OutboundRequest, TransportError};

use super::*;

/// What the grants say about one URL. No prompt, no record.
enum Verdict {
    /// Allowed; the checked addresses ride the request so the transport pins
    /// them before connecting.
    Go(Vec<IpAddr>),
    /// Refused, and attaching this host would change that.
    Askable {
        host: String,
        port: u16,
        capability: &'static str,
        refusal: CapabilityError,
    },
    /// Refused for good.
    No {
        capability: &'static str,
        refusal: CapabilityError,
    },
    /// The name did not resolve, or `preflight` refused (as `Invalid`).
    /// Returned as it is and never recorded, as before.
    Failed(CapabilityError),
}

impl Capabilities {
    /// What the grants say about one URL: no prompt, no record.
    fn judge(
        &self,
        uri: &http::Uri,
        flow: Option<FlowId>,
        approved: Option<&NetPattern>,
    ) -> Verdict {
        let scheme = uri.scheme_str().unwrap_or("").to_string();
        let Some(host) = uri.host() else {
            return Verdict::No {
                capability: "net",
                refusal: CapabilityError::Invalid("url has no host".into()),
            };
        };
        let host = host.to_ascii_lowercase();
        let port = match uri.port_u16() {
            Some(port) => port,
            None if scheme == "https" => 443,
            None if scheme == "http" => 80,
            None => {
                return Verdict::No {
                    capability: "net",
                    refusal: CapabilityError::Invalid("url scheme needs an explicit port".into()),
                };
            }
        };
        // Gh #733: an unusable proxy stops the request before any DNS check or
        // consent question. `Invalid` is not retried by providers.
        if let Err(text) = self.transport.preflight(uri) {
            return Verdict::Failed(CapabilityError::Invalid(text));
        }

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
            let local_named = is_local_name(&host);
            let adhoc_local = is_adhoc && local_named;
            if scheme != "https" && !adhoc_local {
                return Verdict::No {
                    capability: "net",
                    refusal: CapabilityError::Permission(format!(
                        "`net` grants HTTPS only (refused {scheme} to {host})"
                    )),
                };
            }
            if !adhoc_local && !pattern.matches(&host, port) {
                // The hostname matched but the port did not: FR-PERM-5's
                // deny-and-record for a mismatched target.
                return Verdict::No {
                    capability: "net",
                    refusal: CapabilityError::Permission(format!(
                        "port {port} on {host} is not granted by `{host}`"
                    )),
                };
            }
            if adhoc_local {
                return Verdict::Go(Vec::new());
            }
            // An ad hoc grant naming a literal local address consented to that
            // address (FR-PERM-16); a hostname grant gets the rebinding check
            // (FR-PERM-13), recorded distinctly.
            return match self.transport.address_policy() {
                AddressPolicy::Pinned => {
                    let addrs = match self.resolve_addrs(&host, port) {
                        Ok(addrs) => addrs,
                        Err(err) => return Verdict::Failed(err),
                    };
                    if addrs.iter().any(|addr| is_local_address(*addr)) {
                        return Verdict::No {
                            capability: "net",
                            refusal: CapabilityError::Permission(format!(
                                "rebinding: {host} resolves to a local address"
                            )),
                        };
                    }
                    Verdict::Go(addrs)
                }
                AddressPolicy::HostnameOnly => match super::hostname::check(&host) {
                    Ok(addrs) => Verdict::Go(addrs),
                    Err(reason) => Verdict::No {
                        capability: "net",
                        refusal: CapabilityError::Permission(reason),
                    },
                },
            };
        }

        // Tier2: local network.
        if scheme != "http" && scheme != "https" {
            return Verdict::No {
                capability: "net-local",
                refusal: CapabilityError::Permission("net-local grants HTTP or HTTPS only".into()),
            };
        }
        // Declared-but-unmatched targets are ordinary denials (FR-PERM-5);
        // the recorded capability is whichever family this sandbox declared,
        // so an IP literal with only `net` granted is a `net` denial, not a
        // phantom `net-local` one. Only "no grant family at all" reached the
        // top's NotGranted.
        let capability = if self.grants.net_local.is_empty() {
            "net"
        } else {
            "net-local"
        };
        if self.grants.net_local.iter().any(|p| p.matches_name(&host)) {
            return Verdict::Go(Vec::new());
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
                return Verdict::Go(vec![ip]);
            }
            return Verdict::Askable {
                host,
                port,
                capability,
                refusal: CapabilityError::Permission(format!(
                    "{ip} matches no granted local range"
                )),
            };
        }
        if !self.grants.net_local.is_empty() {
            // A name that will not resolve inside the local space is a plain
            // denial, not an I/O failure (FR-PERM-5).
            match self.transport.address_policy() {
                AddressPolicy::Pinned => {
                    let addrs = self.resolve_addrs(&host, port).unwrap_or_default();
                    if addrs.is_empty() {
                        return Verdict::No {
                            capability,
                            refusal: CapabilityError::Permission(format!(
                                "cannot resolve {host} to a granted local address"
                            )),
                        };
                    }
                    if addrs
                        .iter()
                        .all(|addr| self.grants.net_local.iter().any(|p| p.matches_ip(*addr)))
                    {
                        return Verdict::Go(addrs);
                    }
                    return Verdict::No {
                        capability,
                        refusal: CapabilityError::Permission(format!(
                            "{host} resolves outside the granted local ranges"
                        )),
                    };
                }
                AddressPolicy::HostnameOnly => {
                    return Verdict::No {
                        capability,
                        refusal: CapabilityError::Permission(format!(
                            "this build cannot check which address `{host}` has; grant the name itself under net-local"
                        )),
                    };
                }
            }
        }
        let refusal =
            CapabilityError::Permission(format!("{host}:{port} matches no granted pattern"));
        Verdict::Askable {
            host,
            port,
            capability,
            refusal,
        }
    }

    /// judge → ask once if allowed → judge again with the approved pattern →
    /// record a refusal → build the request.
    #[allow(clippy::too_many_arguments)] // one dispatch seam: the approved pattern rides the retry (gh #717).
    pub(super) fn admit(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        ask: Ask<'_>,
        flow: Option<FlowId>,
        approved: Option<&NetPattern>,
    ) -> Result<OutboundRequest, CapabilityError> {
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
        let uri: http::Uri = url.parse().map_err(|err| {
            self.refused(
                "net",
                url,
                CapabilityError::Invalid(format!("bad url: {err}")),
            )
        })?;
        // Gh #777: a deny rule wins over every allow path (saved host, session
        // host, public sites, yolo), before consent is ever considered. A
        // provider's own sign-in flow keeps its hosts.
        if flow.is_none()
            && let Some(host) = uri.host().map(str::to_ascii_lowercase)
            && let Some(port) = uri.port_u16().or(match uri.scheme_str() {
                Some("https") => Some(443),
                Some("http") => Some(80),
                _ => None,
            })
            && self.host_denied(&host, port, is_local_name(&host))
        {
            let capability = if self.grants.net.is_empty() && !self.grants.net_local.is_empty() {
                "net-local"
            } else {
                "net"
            };
            return Err(self.refused(
                capability,
                url,
                CapabilityError::Permission(format!("{host} is denied by a rule")),
            ));
        }
        let verdict = self.judge(&uri, flow, approved);
        let verdict = match verdict {
            Verdict::Askable {
                host,
                port,
                capability,
                refusal,
            } if ask.may_ask => match self.consent_to_host(&host, port, ask) {
                Some(approved_pattern) => self.judge(&uri, flow, Some(&approved_pattern)),
                None => return Err(self.refused(capability, url, refusal)),
            },
            other => other,
        };
        match verdict {
            Verdict::Go(checked) => {
                log_http_request(method, url, headers, body);
                self.build_outbound(method, uri, headers, body, checked)
            }
            Verdict::No {
                capability,
                refusal,
            }
            | Verdict::Askable {
                capability,
                refusal,
                ..
            } => Err(self.refused(capability, url, refusal)),
            Verdict::Failed(err) => Err(err),
        }
    }

    /// Method/header validation and request building stay after the decision,
    /// so a refused host is still reported before a bad header. They return
    /// `Invalid` and record nothing, as before.
    fn build_outbound(
        &self,
        method: &str,
        uri: http::Uri,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        checked_addresses: Vec<IpAddr>,
    ) -> Result<OutboundRequest, CapabilityError> {
        let http_method = http::Method::from_bytes(method.as_bytes())
            .map_err(|err| CapabilityError::Invalid(format!("bad method {method}: {err}")))?;
        let mut map = http::HeaderMap::new();
        let mut has_user_agent = false;
        for (key, value) in headers {
            if key.eq_ignore_ascii_case("user-agent") {
                has_user_agent = true;
            }
            let name = http::header::HeaderName::from_bytes(key.as_bytes())
                .map_err(|err| CapabilityError::Invalid(format!("bad header name {key}: {err}")))?;
            let value = http::header::HeaderValue::from_bytes(value.as_bytes()).map_err(|err| {
                CapabilityError::Invalid(format!("bad header value for {key}: {err}"))
            })?;
            map.try_append(name, value)
                .map_err(|err| CapabilityError::Invalid(format!("bad request: {err}")))?;
        }
        // V2 (ADR-0031): one generic User-Agent at the net gate when the
        // caller sets none. Traffic hygiene, not provider semantics, so it
        // lives here rather than in each extension.
        if !has_user_agent {
            let value = http::header::HeaderValue::from_str(&default_user_agent())
                .map_err(|err| CapabilityError::Invalid(format!("bad request: {err}")))?;
            map.try_insert(http::header::USER_AGENT, value)
                .map_err(|err| CapabilityError::Invalid(format!("bad request: {err}")))?;
        }
        Ok(OutboundRequest {
            method: http_method,
            url: uri,
            headers: map,
            body: body.unwrap_or(&[]).to_vec(),
            checked_addresses,
        })
    }

    /// Head timeout, cancellation, handle table.
    pub(super) async fn exchange(
        &self,
        request: OutboundRequest,
        stop: Option<&crate::CancelFlag>,
    ) -> Result<u32, CapabilityError> {
        let started = std::time::Instant::now();
        let deadline = self.http_header_timeout();
        let host = request.url.host().unwrap_or("").to_ascii_lowercase();
        let outcome = self
            .or_cancelled(stop, within(deadline, self.transport.start(request)))
            .await?;
        let response = match outcome {
            Some(Ok(response)) => response,
            Some(Err(err)) => return Err(transport_error(err, &host)),
            None => {
                let mut message = format!("no response headers within {}s", deadline.as_secs());
                if self.transport.address_policy() == AddressPolicy::HostnameOnly {
                    message.push_str(", or too many requests to this host are open");
                }
                return Err(CapabilityError::Timeout(message));
            }
        };
        let status = response.status;
        let response_headers = response
            .headers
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
        // here, the reader pulls chunks as the server sends them
        // (capability catalog: streaming body reader).
        let mut table = lock(&self.handles);
        let id = table.allocate()?;
        table.entries.insert(
            id,
            HandleEntry::Response {
                status,
                headers: response_headers,
                body: ResponseBody::Live(response.body),
                owner: 0,
            },
        );
        Ok(id)
    }

    /// [`Self::admit`] then [`Self::exchange`], driven synchronously.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        ask: Ask<'_>,
        flow: Option<FlowId>,
        approved: Option<&NetPattern>,
    ) -> Result<u32, CapabilityError> {
        let stop = ask.stop;
        let request = self.admit(method, url, headers, body, ask, flow, approved)?;
        Self::drive(self.exchange(request, stop))
    }

    /// The awaited form of [`Self::net_request`] (gh #686): the same grants,
    /// consent policy and exchange, never asking. A caller that may ask runs
    /// the awaited consent first and passes the approved pattern here.
    #[allow(clippy::too_many_arguments)]
    pub async fn net_request_async(
        &self,
        flow: Option<FlowId>,
        approved: Option<&NetPattern>,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        let request = self.admit(method, url, headers, body, Ask::DENY, flow, approved)?;
        self.exchange(request, None).await
    }
}

/// Map a transport error to the capability error copy (gh #686).
pub(super) fn transport_error(err: TransportError, host: &str) -> CapabilityError {
    match err {
        TransportError::Connect(text) => CapabilityError::Io(format!("request failed: {text}")),
        TransportError::Body(text) => CapabilityError::Io(format!("reading the response: {text}")),
        TransportError::OpaqueRedirect => CapabilityError::Io(format!(
            "{host} redirected, and a page cannot see where to. Use the final address"
        )),
        TransportError::Unavailable => CapabilityError::Io(
            "this build has no network: the page did not provide one".to_string(),
        ),
    }
}

/// The sentence a mid-body stream failure is kept as for the next read.
pub(super) fn body_error_message(err: TransportError) -> String {
    match err {
        TransportError::Body(text) => format!("reading the response: {text}"),
        other => transport_error(other, "").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::CapabilityGrants;
    use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
    use std::sync::{Arc, Mutex};

    struct NeverAsk;
    impl PermissionPrompt for NeverAsk {
        fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
            Decision::Denied
        }
        fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
            false
        }
    }

    // Verifies: gh #686 - both awaited forms are Send, so they can be awaited
    // on an executor that requires Send futures.
    #[test]
    fn both_awaited_forms_are_send() {
        let root = lca_testkit::scratch_path("lca-admit-send");
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        let caps = Capabilities::new(
            "probe",
            CapabilityGrants::default(),
            ScopeRoots {
                workspace: root.join("workspace"),
                private: root.join("private"),
                home_config: root.join("config"),
                temp: root.join("tmp"),
                state_dir: root.join("data"),
            },
            Arc::new(Mutex::new(NeverAsk)),
            Arc::new(Mutex::new(
                GrantStore::open(&root.join("grants.json")).expect("store"),
            )),
            root.join("workspace"),
            None,
        );
        fn assert_send<T: Send>(_: T) {}
        assert_send(caps.net_request_async(
            None,
            None,
            "GET",
            "https://example.invalid/",
            &[],
            None,
        ));
        assert_send(caps.net_read_body_async(0, 64));
    }
}
