//! The OAuth flow for remote MCP servers (gh #53 phase 2; split out at gh #418
//! Phase D so discovery, sign-in, exchange, and refresh keep their own file, as
//! pi's `packages/mcp/src/oauth/` does).
//!
//! Everything here runs through the capability engine, and every request is
//! **flow-scoped**: a host discovered from metadata is reachable while the flow
//! runs and gone when it ends (gh #418 Phase D, gh #290).
//!
//! The items stay re-exported from [`crate::remote`], so callers see no change.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::remote::percent_encode;
use crate::remote::{
    AttemptOutcome, DEFAULT_TOKEN_LIFETIME_SECS, TokenStore, get_document, now_ms, pkce_pair,
    post_attempt, with_timeout,
};
use lca_protocol::oauth::{Claimed, RefreshClaim, TokenFailure, await_replacement, claim_refresh};

use crate::{HttpServerConfig, StoredToken, merge_scopes};

/// The authorization server behind one MCP server (RFC 8414's
/// document, however it was found).
struct IdpMeta {
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    /// The metadata's issuer and whether it promises the `iss` callback
    /// parameter (gh #767).
    issuer: Option<String>,
    iss_supported: bool,
}

/// The hosts this discovery must reach, and where they came from.
impl IdpMeta {
    /// Every host the flow will talk to: the authorization endpoint, the
    /// token endpoint, and the registration endpoint when it exists.
    fn hosts(&self) -> Vec<String> {
        let mut hosts = Vec::new();
        for url in [
            Some(&self.authorization_endpoint),
            Some(&self.token_endpoint),
            self.registration_endpoint.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(host) = flow_grant_for(url)
                && !hosts.contains(&host)
            {
                hosts.push(host);
            }
        }
        hosts
    }

    /// The sign-in copy naming any host outside the MCP server's own, so the
    /// user sees where the credential goes (gh #418 Phase D's consent
    /// property). Empty when the authorization server is the MCP server
    /// itself.
    pub(crate) fn via_report(&self, server: &HttpServerConfig, hosts: &[String]) -> String {
        let own = flow_grant_for(&server.url);
        let outside: Vec<&String> = hosts
            .iter()
            .filter(|host| Some(*host) != own.as_ref())
            .collect();
        if outside.is_empty() {
            return String::new();
        }
        let named: Vec<String> = outside.iter().map(|host| (*host).clone()).collect();
        format!(
            "via {}: authorization host {}",
            server.name,
            named.join(", ")
        )
    }
}

impl IdpMeta {
    fn from_document(document: &serde_json::Value) -> Result<IdpMeta, String> {
        let string = |key: &str| {
            document
                .get(key)
                .and_then(|value| value.as_str())
                .map(str::to_string)
        };
        let authorization_endpoint = string("authorization_endpoint")
            .ok_or_else(|| "the metadata names no authorization endpoint".to_string())?;
        let token_endpoint = string("token_endpoint")
            .ok_or_else(|| "the metadata names no token endpoint".to_string())?;
        let registration_endpoint = string("registration_endpoint");
        let issuer = string("issuer");
        let iss_supported = document
            .get("authorization_response_iss_parameter_supported")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        // gh #418 Phase D: validate every endpoint the flow will use, before
        // it uses any of them.
        checked_endpoint(&authorization_endpoint, "the authorization endpoint")?;
        checked_endpoint(&token_endpoint, "the token endpoint")?;
        if let Some(endpoint) = &registration_endpoint {
            checked_endpoint(endpoint, "the registration endpoint")?;
        }
        Ok(IdpMeta {
            authorization_endpoint,
            token_endpoint,
            registration_endpoint,
            issuer,
            iss_supported,
        })
    }
}

/// One URL split into its scheme and host, or an explanation of why the
/// endpoint is not acceptable.
///
/// gh #418 Phase D's validation, in one place both directions of discovery
/// go through: a bearer token may only travel to `https://`, or to plain
/// `http://` on loopback (RFC 8252, and how a local IdP is reached on a
/// developer machine). Everything else - a public `http://` host, a
/// `file:`/`data:` URL, a scheme we do not speak - is refused here, before
/// any request leaves.
pub(crate) fn checked_endpoint(url: &str, what: &str) -> Result<(String, String), String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| format!("{what} is not an absolute URL: {url:?}"))?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err(format!(
            "{what} uses the unsupported scheme {scheme:?}: {url:?} (OAuth endpoints are https, or http on loopback)"
        ));
    }
    let authority = rest.split('/').next().unwrap_or("");
    // Strip userinfo, then the port: the host is what a grant is keyed by.
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        // An IPv6 literal keeps its brackets: `[::1]:8080` -> `[::1]`.
        host_port
            .split_once(']')
            .map(|(inside, _)| format!("{inside}]"))
            .unwrap_or_else(|| host_port.to_string())
    } else {
        host_port.split(':').next().unwrap_or(host_port).to_string()
    };
    if host.is_empty() {
        return Err(format!("{what} names no host: {url:?}"));
    }
    if scheme == "http" && !is_loopback_host(&host) {
        return Err(format!(
            "{what} must use https (refused {url:?}: http is only allowed on loopback)"
        ));
    }
    Ok((scheme, host))
}

/// Whether a host is loopback by name or literal. `*.localhost` resolves to
/// loopback on every platform we ship.
fn is_loopback_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare.ends_with(".localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// `host:port` of a URL, the shape a flow-scoped grant needs.
///
/// A `NetPattern` without a port means 443 (`matches`), so a loopback IdP on
/// an ephemeral port would be granted nothing by a bare host. Configuring
/// the port is the precise grant, and these are hosts the user's own
/// metadata named.
fn flow_grant_for(url: &str) -> Option<String> {
    let (scheme, host) = checked_endpoint(url, "an OAuth endpoint").ok()?;
    let authority = url.split_once("://")?.1.split('/').next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    // An IPv6 literal keeps its brackets and its own colons.
    let port = if host_port.starts_with('[') {
        host_port
            .split_once("]:")
            .and_then(|(_, port)| port.parse::<u16>().ok())
    } else {
        host_port
            .split_once(':')
            .and_then(|(_, port)| port.parse().ok())
    };
    let port = port.unwrap_or(if scheme == "https" { 443 } else { 80 });
    Some(format!("{host}:{port}"))
}

/// The origin (`scheme://host[:port]`) of a URL, userinfo stripped.
///
/// gh #467: the first version split the whole URL on `/` with `splitn(4, '/')`
/// and rejected the **second** piece. For `http://h:1/mcp` that piece is the
/// empty string *between the two slashes of `//`* - empty for every well-formed
/// URL - so the guard fired on exactly the input it was written for and
/// `origin_of` could never succeed. It survived because it is the last resort
/// in [`discover`] and nothing tested the branch that reaches it.
///
/// So this parses instead of pattern-matching: scheme, then authority, then
/// cut the authority at the path/query/fragment. `checked_endpoint` already
/// knows how to read an authority (userinfo, an IPv6 literal's brackets, the
/// port), and an origin that disagrees with it about "which host is this"
/// would be a second, quietly different answer to the same question.
///
/// The scheme is lowercased because a grant lookup is an exact string compare:
/// `HTTP://h` must not reach a host check as a different scheme.
fn origin_of(url: &str) -> Result<String, String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| format!("cannot take the origin of {url:?}: it has no scheme"))?;
    let scheme = scheme.to_ascii_lowercase();
    // The authority ends at the path, the query, or the fragment - whichever
    // comes first. `split('/')` alone would keep `example.com?q=1` whole.
    let authority = rest.find(['/', '?', '#']).map_or(rest, |cut| &rest[..cut]);
    // `checked_endpoint` validates the shape (a scheme we speak, plain http only
    // on loopback) and reads the host past any userinfo; `rsplit('@')` is where
    // the credential is dropped.
    let (_, host) = checked_endpoint(url, "the MCP origin")?;
    if authority.is_empty() || host.is_empty() {
        return Err(format!(
            "cannot take the origin of {url:?}: it names no host"
        ));
    }
    // Keep the port: an IdP on an ephemeral loopback port is exactly the case
    // this fallback serves, and `flow_grant_for` keys its grant by host *and*
    // port for the same reason.
    let authority_no_user = authority.rsplit('@').next().unwrap_or(authority);
    Ok(format!("{scheme}://{authority_no_user}"))
}

/// How many hosts **one sign-in** may admit (gh #290 design point 5).
///
/// A metadata document is attacker-influenced input: it comes from the server
/// you are signing into. Without a bound it can name a thousand authorization
/// servers and the flow would admit every one of them for its duration, which
/// turns "grant the IdP" into "grant whatever the server felt like listing".
///
/// Eight is chosen to be comfortably more than any real deployment needs - an
/// authorization endpoint, a token endpoint, a registration endpoint and a
/// metadata document can legitimately be four *distinct* hosts - while being
/// small enough that a listing spree is visible in a `via` report rather than
/// merely bounded. Exceeding it is a refusal, not a truncation: a silently
/// shortened host list would fail later, at a request whose denial names no
/// reason.
pub const MAX_FLOW_HOSTS: usize = 8;

/// The host a URL names, for the loopback rule: the loopback of the **MCP
/// server** and of the **OAuth endpoint** are different questions.
///
/// gh #290 design point 6: a loopback authorization server is legitimate when
/// the MCP server is itself loopback - that is a developer's local IdP, and
/// RFC 8252 blesses it (it is also exactly the case `discover`'s origin
/// fallback serves). The same endpoint named by a **remote** server's metadata
/// is an attempt to make the machine talk to itself, which is `net-local`'s
/// domain and needs its own consent. So the comparison is between two hosts,
/// not a blanket ban: a rule phrased "refuse loopback endpoints" would break
/// every local development flow.
fn loopback_of(url: &str) -> bool {
    checked_endpoint(url, "a URL under the loopback rule")
        .ok()
        .is_some_and(|(_, host)| is_loopback_host(&host))
}

/// Refuse a discovered endpoint when a **remote** MCP server named it and it
/// resolves to this machine (gh #290 design point 6).
///
/// Returns the explanation, so both call sites (the metadata document and the
/// RFC 8414 issuer) word the refusal the same way.
fn refuse_remote_loopback(server: &HttpServerConfig, endpoint: &str, what: &str) -> Option<String> {
    if loopback_of(&server.url) || !loopback_of(endpoint) {
        return None;
    }
    Some(format!(
        "{what} is a loopback address ({endpoint}), named by a server that is not local: \
         a remote server may not direct this machine to itself"
    ))
}

/// Find the authorization server: the configured metadata document
/// wins (pi's `authServerMetadataUrl`), else the challenge's
/// `resource_metadata` (RFC 9728), else the MCP origin as its own
/// issuer.
fn discover(
    caps: Arc<lca_tools::Capabilities>,
    flow: lca_tools::FlowId,
    server: &HttpServerConfig,
    challenge: &BTreeMap<String, String>,
) -> Result<IdpMeta, String> {
    if let Some(url) = server
        .oauth
        .as_ref()
        .and_then(|oauth| oauth.auth_server_metadata_url.clone())
    {
        return IdpMeta::from_document(&get_document(caps, flow, server.timeout(), &url)?);
    }
    if let Some(metadata_url) = challenge.get("resource_metadata") {
        // The metadata URL itself is the first thing the server chose, so it
        // gets the loopback rule before a request goes to it (gh #290).
        if let Some(refusal) =
            refuse_remote_loopback(server, metadata_url, "the resource metadata URL")
        {
            return Err(refusal);
        }
        let document = get_document(caps.clone(), flow, server.timeout(), metadata_url)?;
        let issuer = document
            .get("authorization_servers")
            .and_then(|servers| servers.as_array())
            .and_then(|servers| servers.first())
            .and_then(|first| first.as_str())
            .ok_or_else(|| "the resource metadata names no authorization server".to_string())?;
        // `authorization_servers` is attacker-influenced input, so the issuer
        // is refused when it is a wildcard (a flow-scoped grant on
        // `*.example.com` would let one sign-in reach every subdomain) or a
        // loopback address named by a remote server, and it is validated as a
        // URL before `.well-known` is appended to it (gh #290 design point 5).
        if issuer.contains('*') {
            return Err(format!(
                "the resource metadata names a wildcard authorization server ({issuer}); \
                 a sign-in may only be sent to a host the document states exactly"
            ));
        }
        checked_endpoint(issuer, "the authorization server")?;
        if let Some(refusal) = refuse_remote_loopback(server, issuer, "the authorization server") {
            return Err(refusal);
        }
        let url = format!(
            "{}/.well-known/oauth-authorization-server",
            issuer.trim_end_matches('/')
        );
        return IdpMeta::from_document(&get_document(caps, flow, server.timeout(), &url)?);
    }
    let url = format!(
        "{}/.well-known/oauth-authorization-server",
        origin_of(&server.url)?
    );
    IdpMeta::from_document(&get_document(caps, flow, server.timeout(), &url)?)
}

/// Register this client (RFC 7591): the name the server sees, the
/// loopback redirect, and the requested scopes.
fn register_client(
    caps: Arc<lca_tools::Capabilities>,
    flow: lca_tools::FlowId,
    server: &HttpServerConfig,
    meta: &IdpMeta,
    redirect_uri: &str,
    scope: Option<&str>,
) -> Result<(String, Option<String>), String> {
    let endpoint = meta.registration_endpoint.clone().ok_or_else(|| {
        "the server supports no dynamic registration; configure a client id (phase 3)".to_string()
    })?;
    let client_name = server
        .oauth
        .as_ref()
        .and_then(|oauth| oauth.client_name.clone())
        .unwrap_or_else(|| "lca".to_string());
    let mut registration = serde_json::json!({
        "client_name": client_name,
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "application_type": "native",
    });
    if let Some(scope) = scope {
        registration["scope"] = scope.into();
    }
    let body = serde_json::to_vec(&registration)
        .map_err(|err| format!("cannot encode the registration: {err}"))?;
    let caps_moved = caps.clone();
    let endpoint_moved = endpoint.clone();
    let attempt = with_timeout(server.timeout(), "the client registration", move || {
        let headers = vec![("Content-Type".to_string(), "application/json".to_string())];
        match post_attempt(
            &caps_moved,
            Some(flow),
            &endpoint_moved,
            &headers,
            &body,
            None,
            None,
        ) {
            AttemptOutcome::Exchanged(attempt) => Ok(attempt),
            AttemptOutcome::Retryable(detail) | AttemptOutcome::Denied(detail) => Err(detail),
        }
    })?;
    if attempt.status != 200 && attempt.status != 201 {
        return Err(format!(
            "registration answered {}: {}",
            attempt.status,
            String::from_utf8_lossy(&attempt.body)
        ));
    }
    let answer: serde_json::Value = serde_json::from_slice(&attempt.body)
        .map_err(|err| format!("bad registration JSON: {err}"))?;
    let client_id = answer
        .get("client_id")
        .and_then(|id| id.as_str())
        .ok_or_else(|| "registration answered no client id".to_string())?
        .to_string();
    let client_secret = answer
        .get("client_secret")
        .and_then(|secret| secret.as_str())
        .map(str::to_string);
    Ok((client_id, client_secret))
}

/// The cancel side of one interactive sign-in (gh #632).
///
/// The sign-in runs on its own thread and only learns its flow id after
/// `oauth_begin`, so a cancel can arrive before the id exists. This is the small
/// handshake that makes both orders work: the worker **publishes** the id and
/// learns whether a cancel beat it, and a cancel reads the id if it is there.
///
/// What it is *not*: a way to cancel "whatever is running". The manager cancels
/// the id this handshake names, so `Esc` on one server's sign-in cannot stop
/// another's (the engine-wide latch it used to set also stopped a turn).
#[derive(Debug, Default)]
pub struct SignInCancel {
    flow: std::sync::Mutex<Option<lca_tools::FlowId>>,
    requested: std::sync::atomic::AtomicBool,
}

impl SignInCancel {
    /// Publish the flow this sign-in started; `true` means a cancel arrived
    /// first, so the worker cancels itself.
    pub fn publish(&self, flow: lca_tools::FlowId) -> bool {
        *self
            .flow
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(flow);
        self.is_requested()
    }

    /// Ask for a cancel. `Some(Some(id))` is a flow to cancel now; `Some(None)`
    /// means the flow has not started - the worker will see the flag when it
    /// publishes; `None` means nobody asked.
    pub fn request(&self) -> Option<Option<lca_tools::FlowId>> {
        if self
            .requested
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return None;
        }
        Some(
            *self
                .flow
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        )
    }

    /// Whether a cancel has been asked for.
    pub fn is_requested(&self) -> bool {
        self.requested.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The interactive sign-in (the anthropic browser flow's shape):
/// register (or reuse the configured client), open the authorize URL,
/// wait for the pasted or looped-back code, exchange, store. The
/// requested scopes are the configured ones plus any stored grant
/// (step-up merges, never replaces).
pub fn sign_in(
    caps: Arc<lca_tools::Capabilities>,
    server: &HttpServerConfig,
) -> Result<(), String> {
    sign_in_cancellable(caps, server, None)
}

/// [`sign_in`] with a cancel handshake (gh #632): the manager's `Esc` cancels the
/// flow this sign-in owns, and nothing else.
pub fn sign_in_cancellable(
    caps: Arc<lca_tools::Capabilities>,
    server: &HttpServerConfig,
    cancel: Option<&SignInCancel>,
) -> Result<(), String> {
    if cancel.is_some_and(SignInCancel::is_requested) {
        return Err("the sign-in was cancelled".to_string());
    }
    let store = TokenStore::new(caps.clone(), server);
    let stored = store.load()?;
    // gh #418 Phase D: the challenge the 401 captured - including
    // `resource_metadata`, which is the only pointer to an authorization
    // server on another host. It used to be passed as an empty map, so the
    // RFC 9728 branch could never run during sign-in.
    let challenge = store.pending_challenge()?.unwrap_or_default();
    let scope = merge_scopes(&[
        server
            .oauth
            .as_ref()
            .and_then(|oauth| oauth.scope.as_deref()),
        stored.as_ref().and_then(|token| token.scope.as_deref()),
        challenge.get("scope").map(String::as_str),
    ]);
    // A server that answered 401 names what it needs; without a
    // challenge the configured (plus stored) scopes are the request.
    // Gh #629 §2: the flow registers its CSRF `state` with the host, so the
    // listener can refuse a callback that is not this flow's. The pair is
    // therefore minted before the flow exists.
    let (verifier, code_challenge) = pkce_pair().map_err(|err| format!("PKCE failed: {err}"))?;
    // Independent of the verifier: the state is visible in the address, the
    // verifier must not be.
    let state = crate::remote::random_state()
        .map_err(|err| format!("cannot mint the sign-in state: {err}"))?;
    let (redirect_uri, flow) = caps
        .oauth_begin("/callback", &state)
        .map_err(|err| format!("cannot start the loopback flow: {err}"))?;
    // Gh #632: publish the id, and honour a cancel that beat it here.
    if let Some(cancel) = cancel
        && cancel.publish(flow)
    {
        let _ = caps.oauth_cancel(flow);
    }
    let outcome = sign_in_flow(
        caps.clone(),
        server,
        challenge,
        scope,
        redirect_uri,
        flow,
        verifier,
        code_challenge,
        state,
    );
    // Gh #632: this flow's own hosts are released with the flow, on every path.
    // It used to be a process-wide clear, so a sign-in finishing here dropped
    // whatever another server's refresh had attached.
    let _ = caps.oauth_end(flow);
    // And the **persisted challenge is consumed here, on every path** (gh #290's
    // lifecycle). `exchange` already clears it after a successful token
    // exchange, so a clean sign-in was never the problem; a sign-in that fails
    // before the exchange - a refusal, a bad endpoint, an unreachable host -
    // used to leave the pointer behind, and the next attempt would read it
    // without the server having said anything.
    //
    // That is the failure that matters rather than a tidiness one: the whole
    // point of `resource_metadata` is that the server is telling you *now* where
    // its authorization server is. A pointer it sent once and has since stopped
    // sending is a standing instruction from whoever sent the first 401, and
    // following it silently is how this fix would become a security finding.
    //
    // Best-effort: the sign-in's own outcome is what the caller acts on, and a
    // store that cannot delete is a separate problem. The scope-only half goes
    // too - a step-up scope from a failed attempt is no more current than the
    // pointer beside it.
    let _ = store.clear_pending();
    outcome
}

/// The body of [`sign_in`] once the loopback flow is bound, split out so the
/// flow-scoped host set is always cleared exactly once.
#[allow(clippy::too_many_arguments)] // one flow's whole context; a struct here would be a struct for one call site.
fn sign_in_flow(
    caps: Arc<lca_tools::Capabilities>,
    server: &HttpServerConfig,
    challenge: BTreeMap<String, String>,
    scope: Option<String>,
    redirect_uri: String,
    flow: u32,
    verifier: String,
    code_challenge: String,
    state: String,
) -> Result<(), String> {
    // Discovery itself has to reach a host the static grants do not name (the
    // configured metadata document, or the one the 401 challenge pointed at),
    // so those go in first. The static grant list names the MCP server alone;
    // the hosts here are admitted for this flow only (gh #418 Phase D).
    let mut flow_hosts = Vec::new();
    let mut seeded = Vec::new();
    if let Some(url) = server
        .oauth
        .as_ref()
        .and_then(|oauth| oauth.auth_server_metadata_url.as_deref())
    {
        seeded.push(url);
    }
    if let Some(url) = challenge.get("resource_metadata") {
        seeded.push(url.as_str());
    }
    for url in seeded {
        // The URL is validated by `get_document` before the request; here we
        // only need its host, and a malformed one simply contributes none.
        if let Some(host) = flow_grant_for(url)
            && !flow_hosts.contains(&host)
        {
            flow_hosts.push(host);
        }
    }
    caps.oauth_flow_attach(flow, flow_hosts.clone())
        .map_err(|err| format!("cannot admit the discovery hosts: {err}"))?;
    let meta = discover(caps.clone(), flow, server, &challenge)?;
    for host in meta.hosts() {
        if !flow_hosts.contains(&host) {
            flow_hosts.push(host);
        }
    }
    caps.oauth_flow_attach(flow, meta.hosts())
        .map_err(|err| format!("cannot admit the OAuth hosts: {err}"))?;
    // Name the discovered host(s) that are not the MCP server's own, so the
    // sign-in report says where the credential is about to go.
    let store = TokenStore::new(caps.clone(), server);
    let via = meta.via_report(server, &flow_hosts);
    if let Err(err) = store.set_discovery_note(&via) {
        // A note is informative; never fail the flow over it.
        let _ = err;
    }

    let (client_id, client_secret) = match server
        .oauth
        .as_ref()
        .and_then(|oauth| oauth.client_id.clone())
    {
        Some(configured) => {
            // gh #418 Phase F: a secret `lca mcp add` stored lives in the
            // credential namespace, not in `mcp.json`; the config file wins
            // when it carries one (a hand-edited file is an explicit choice).
            let from_config = server
                .oauth
                .as_ref()
                .and_then(|oauth| oauth.client_secret.clone());
            let secret = match from_config {
                Some(secret) => Some(secret),
                None => TokenStore::new(caps.clone(), server).client_secret()?,
            };
            (configured, secret)
        }
        None => register_client(
            caps.clone(),
            flow,
            server,
            &meta,
            &redirect_uri,
            scope.as_deref(),
        )?,
    };
    let encode = percent_encode;
    let mut url = format!(
        "{}?response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}",
        meta.authorization_endpoint,
        encode(&client_id),
        encode(&redirect_uri),
        encode(&code_challenge),
        encode(&state),
    );
    if let Some(scope) = &scope {
        url.push_str(&format!("&scope={}", encode(scope)));
    }
    // Opening the page is **best effort**, and a machine that cannot do it must
    // not lose the sign-in: the URL is already on screen (`oauth_opened`), and
    // the paste field exists for exactly this case - a headless box reached over
    // SSH, where no browser binary exists at all. This used to return the error
    // and end the flow, so the documented paste fallback was dead on the one kind
    // of machine it is for. The wait below still ends by callback, paste, cancel
    // or timeout, and the screen says where to paste.
    let _ = caps.oauth_open(&url);
    let callback = caps.oauth_await(flow);
    // Gh #632: the flow is **not** ended here any more. Its discovered hosts are
    // the flow's own now, and the token exchange below still needs them - ending
    // the flow right after the callback released the very hosts the exchange
    // posts to, so a sign-in whose IdP lived on another host failed at the last
    // step. `sign_in` ends the flow on every path, after the exchange.
    let callback = callback.map_err(|err| err.to_string())?;
    let get = |key: &str| {
        callback
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    };
    if get("state") != state {
        return Err("OAuth state mismatch; the callback did not come from this flow".to_string());
    }
    // gh #767: check the authorization server's identity before using the code.
    let iss = get("iss");
    if !iss.is_empty() {
        match meta.issuer.as_deref() {
            Some(expected) if iss == expected => {}
            Some(expected) => {
                return Err(format!(
                    "the sign-in answer came from {iss}, not from {expected}; it was not used"
                ));
            }
            None => {
                return Err(format!(
                    "the sign-in answer came from {iss}, not from a named server; it was not used"
                ));
            }
        }
    } else if meta.iss_supported {
        return Err(
            "the authorization server did not say who it is; the sign-in answer was not used"
                .to_string(),
        );
    }
    let code = get("code");
    if code.is_empty() {
        return Err("the authorization server returned no code".to_string());
    }
    exchange(
        caps.clone(),
        flow,
        server,
        &meta,
        &store,
        CodeExchange {
            client_id: &client_id,
            client_secret: client_secret.as_deref(),
            code: &code,
            redirect_uri: &redirect_uri,
            verifier: &verifier,
            scope: scope.as_deref(),
        },
    )
}

/// Exchange a code (or a refresh token) at the token endpoint; the
/// `grant` closure shapes the form body per grant type.
fn token_post(
    caps: Arc<lca_tools::Capabilities>,
    flow: lca_tools::FlowId,
    server: &HttpServerConfig,
    token_url: &str,
    pairs: &[(&str, &str)],
) -> Result<serde_json::Value, TokenFailure> {
    let encoded = pairs
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let token_url = token_url.to_string();
    let attempt = with_timeout(server.timeout(), "the token exchange", move || {
        let headers = vec![(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )];
        match post_attempt(
            &caps,
            Some(flow),
            &token_url,
            &headers,
            encoded.as_bytes(),
            None,
            None,
        ) {
            AttemptOutcome::Exchanged(attempt) => Ok(attempt),
            AttemptOutcome::Retryable(detail) | AttemptOutcome::Denied(detail) => Err(detail),
        }
    })
    .map_err(TokenFailure::Unreachable)?;
    if !(200..300).contains(&attempt.status) {
        let body = String::from_utf8_lossy(&attempt.body);
        return Err(TokenFailure::refused(attempt.status, &body));
    }
    serde_json::from_slice(&attempt.body)
        .map_err(|err| TokenFailure::Malformed(format!("bad token JSON: {err}")))
}

/// Store an issuance (code or refresh grant) against its client.
fn store_issuance(
    store: &TokenStore,
    answer: &serde_json::Value,
    client_id: &str,
    client_secret: Option<&str>,
    token_url: &str,
    fallback_scope: Option<&str>,
    fallback_refresh: Option<&str>,
) -> Result<(), String> {
    let access_token = answer
        .get("access_token")
        .and_then(|token| token.as_str())
        .ok_or_else(|| "the token endpoint issued no access token".to_string())?
        .to_string();
    let lifetime = answer
        .get("expires_in")
        .and_then(|secs| secs.as_u64())
        .unwrap_or(DEFAULT_TOKEN_LIFETIME_SECS);
    store.save(&StoredToken {
        access_token,
        refresh_token: answer
            .get("refresh_token")
            .and_then(|token| token.as_str())
            .filter(|token| !token.is_empty())
            .or(fallback_refresh)
            .map(str::to_string),
        expires_at_ms: Some(now_ms() + lifetime * 1000),
        client_id: client_id.to_string(),
        client_secret: client_secret.map(str::to_string),
        scope: answer
            .get("scope")
            .and_then(|scope| scope.as_str())
            .map(str::to_string)
            .or_else(|| fallback_scope.map(str::to_string)),
        token_url: token_url.to_string(),
    })
}

/// The six code-exchange strings one OAuth round trip carries (gh #556).
///
/// They were six consecutive `&str`/`Option<&str>` arguments under
/// `#[allow(clippy::too_many_arguments)]`, three of them secrets whose
/// transposition would have compiled and sent the wrong value to the token
/// endpoint. Named fields make each one say what it is.
struct CodeExchange<'a> {
    /// The OAuth client id the gateway issued.
    client_id: &'a str,
    /// The client secret, when the gateway needs one.
    client_secret: Option<&'a str>,
    /// The authorization code the redirect carried.
    code: &'a str,
    /// The redirect URI the authorize request named.
    redirect_uri: &'a str,
    /// The PKCE verifier for this exchange.
    verifier: &'a str,
    /// The requested scope, when the gateway wants it restated.
    scope: Option<&'a str>,
}

/// The code exchange at the end of [`sign_in`]: form-POST the code with its
/// verifier, then store what the token endpoint returns.
fn exchange(
    caps: Arc<lca_tools::Capabilities>,
    flow: lca_tools::FlowId,
    server: &HttpServerConfig,
    meta: &IdpMeta,
    store: &TokenStore,
    exchange: CodeExchange<'_>,
) -> Result<(), String> {
    let mut pairs = vec![
        ("grant_type", "authorization_code"),
        ("code", exchange.code),
        ("redirect_uri", exchange.redirect_uri),
        ("client_id", exchange.client_id),
        ("code_verifier", exchange.verifier),
    ];
    let secret;
    if let Some(secret_value) = exchange.client_secret {
        secret = secret_value.to_string();
        pairs.push(("client_secret", secret.as_str()));
    }
    let answer = token_post(caps, flow, server, &meta.token_endpoint, &pairs)
        .map_err(|failure| failure.to_string())?;
    store_issuance(
        store,
        &answer,
        exchange.client_id,
        exchange.client_secret,
        &meta.token_endpoint,
        exchange.scope,
        None,
    )?;
    // The grant now covers the stepped-up scopes: forget the pending
    // memory (a best-effort delete; absence is the common case).
    let _ = store.clear_pending();
    Ok(())
}

/// Use the refresh token to mint a new access token. `Ok(true)` means
/// the store holds fresh tokens; `Ok(false)` means there is nothing
/// to refresh with. An `invalid_grant` purges the dead tokens (the
/// grant died server-side; keeping it would loop).
pub fn refresh(
    caps: Arc<lca_tools::Capabilities>,
    server: &HttpServerConfig,
) -> Result<bool, String> {
    refresh_within(caps, server, server.timeout())
}

/// Renew within `wait`; the request and the save run on one worker thread, so
/// an answer that arrives after the wait is still saved (gh #723).
pub(crate) fn refresh_within(
    caps: Arc<lca_tools::Capabilities>,
    server: &HttpServerConfig,
    wait: std::time::Duration,
) -> Result<bool, String> {
    let store = TokenStore::new(caps.clone(), server);
    let server = server.clone();
    with_timeout(wait, "the token exchange", move || {
        refresh_claimed(caps, &server, &store)
    })
}

/// Load the token, take the cross-process claim, then exchange and save under
/// it (gh #722).
fn refresh_claimed(
    caps: Arc<lca_tools::Capabilities>,
    server: &HttpServerConfig,
    store: &TokenStore,
) -> Result<bool, String> {
    let Some(stored) = store.load()? else {
        return Ok(false);
    };
    if stored.refresh_token.is_none() {
        return Ok(false);
    }
    let key = store.claim_key();
    let mut landed = || -> Option<bool> {
        match store.load() {
            Ok(Some(current)) => {
                if current.refresh_token != stored.refresh_token
                    || current.access_token != stored.access_token
                {
                    Some(true)
                } else {
                    None
                }
            }
            _ => None,
        }
    };
    let wait_caps = caps.clone();
    let mut wait = |span| crate::remote::sleep_unless_cancelled(&wait_caps, None, span);
    let cap_ref: &dyn lca_protocol::ProviderCap = caps.as_ref();
    match claim_refresh(cap_ref, &key, &mut landed, &mut wait)? {
        Claimed::Landed(fresh) => Ok(fresh),
        Claimed::Mine(claim) => {
            // Another process could have saved between the settle check and
            // here; use the newest record rather than replaying a spent token.
            let Some(current) = store.load()? else {
                return Ok(false);
            };
            if current.refresh_token != stored.refresh_token
                || current.access_token != stored.access_token
            {
                return Ok(true);
            }
            let Some(refresh_token) = current.refresh_token.clone() else {
                return Ok(false);
            };
            refresh_work(caps.clone(), server, store, current, &refresh_token, &claim)
        }
    }
}

/// One refresh exchange and its save, under the held claim.
fn refresh_work(
    caps: Arc<lca_tools::Capabilities>,
    server: &HttpServerConfig,
    store: &TokenStore,
    stored: StoredToken,
    refresh_token: &str,
    claim: &RefreshClaim<'_>,
) -> Result<bool, String> {
    claim.renew();
    let mut pairs = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", stored.client_id.as_str()),
    ];
    let secret;
    if let Some(secret_value) = stored.client_secret.clone() {
        secret = secret_value;
        pairs.push(("client_secret", secret.as_str()));
    }
    // gh #418 Phase D: the token endpoint may live on the authorization
    // server's host, not the MCP server's. The stored token URL is where the
    // last sign-in legitimately went, so it is admitted for the duration of
    // **this refresh** and released right after - and, since gh #632, that is a
    // scope of its own: the process-wide set it used to attach into and clear
    // out of was shared with every other server, so a refresh could clear a
    // sign-in's hosts mid-exchange and fail another server's login.
    let scope = caps.oauth_host_scope();
    if let Some(host) = flow_grant_for(&stored.token_url) {
        scope
            .attach([host])
            .map_err(|err| format!("cannot admit the token endpoint's host: {err}"))?;
    }
    let outcome = token_post(caps.clone(), scope.id(), server, &stored.token_url, &pairs);
    drop(scope);
    match outcome {
        Ok(answer) => {
            store_issuance(
                store,
                &answer,
                &stored.client_id,
                stored.client_secret.as_deref(),
                &stored.token_url,
                stored.scope.as_deref(),
                Some(refresh_token),
            )?;
            Ok(true)
        }
        Err(failure) if failure.ends_the_login() => {
            // Another process may have renewed the login meanwhile; look for
            // its result before clearing (gh #722).
            let mut replaced = || -> Option<Option<bool>> {
                match store.load() {
                    Ok(None) => Some(None),
                    Ok(Some(current))
                        if current.refresh_token.as_deref() != Some(refresh_token)
                            || current.access_token != stored.access_token =>
                    {
                        Some(Some(true))
                    }
                    _ => None,
                }
            };
            let wait_caps = caps.clone();
            let mut wait = |span| crate::remote::sleep_unless_cancelled(&wait_caps, None, span);
            match await_replacement(&mut replaced, &mut wait)? {
                Some(Some(fresh)) => Ok(fresh),
                Some(None) => Ok(false),
                None => {
                    let _ = store.clear();
                    Ok(false)
                }
            }
        }
        Err(failure) => Err(failure.to_string()),
    }
}

/// The sign-in copy for `hosts`: `via <server>: authorization host <host>`,
/// empty when every host is the MCP server's own.
///
/// Exposed so the manager (and a test) can render the same sentence the
/// sign-in screen uses without reaching into `IdpMeta` (gh #418 Phase D).
pub fn via_copy(server: &HttpServerConfig, hosts: &[String]) -> String {
    IdpMeta {
        authorization_endpoint: hosts.first().cloned().unwrap_or_default(),
        token_endpoint: String::new(),
        registration_endpoint: None,
        issuer: None,
        iss_supported: false,
    }
    .via_report(server, hosts)
}

#[cfg(test)]
mod origin_tests {
    //! gh #467: `origin_of` must parse a real URL.
    //!
    //! These rows are unit-level on purpose: the defect survived because
    //! nothing asserted that a *well-formed* URL succeeds. The branch-level
    //! rows (that `discover` actually falls back) live in
    //! `tests/oauth.rs::discovery_falls_back_to_the_servers_own_origin`,
    //! because that is where the fallback is reachable at all.
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

    use super::origin_of;

    // Verifies: gh #467 - the row whose absence let a function that cannot
    // succeed survive. Every one of these used to return an error.
    #[test]
    fn an_origin_is_the_scheme_and_authority_of_a_real_url() {
        for (url, expected) in [
            ("http://127.0.0.1:49388/mcp", "http://127.0.0.1:49388"),
            ("http://127.0.0.1:49388", "http://127.0.0.1:49388"),
            ("https://example.com", "https://example.com"),
            ("https://example.com/", "https://example.com"),
            (
                "https://example.com:8443/a/b?q=1#frag",
                "https://example.com:8443",
            ),
            ("https://example.com?q=1", "https://example.com"),
            ("https://example.com#frag", "https://example.com"),
        ] {
            assert_eq!(
                origin_of(url).unwrap_or_else(|err| panic!("{url:?} has an origin: {err}")),
                expected,
                "the origin of {url:?}"
            );
        }
    }

    // Verifies: gh #467 design point 1 - userinfo is stripped. A credential
    // must never reach a string that gets compared against a host grant or
    // written into a discovery note.
    #[test]
    fn credentials_never_survive_into_the_origin() {
        for (url, expected) in [
            ("https://user:pw@example.com/mcp", "https://example.com"),
            (
                "https://token@example.com:9000/x",
                "https://example.com:9000",
            ),
            ("http://a:b@127.0.0.1:8080", "http://127.0.0.1:8080"),
        ] {
            let origin = origin_of(url).unwrap_or_else(|err| panic!("{url:?}: {err}"));
            assert_eq!(origin, expected, "the origin of {url:?}");
            assert!(
                !origin.contains('@'),
                "no userinfo survives: {origin:?} from {url:?}"
            );
            assert!(!origin.contains("pw"), "and not the value: {origin:?}");
        }
    }

    // Verifies: gh #467 design point 1 - an IPv6 literal keeps its brackets,
    // and the colons inside it are not a port. `checked_endpoint` learned this
    // the hard way; an origin string that split on ':' would mangle every v6
    // host into `http://[::1`.
    #[test]
    fn an_ipv6_literal_keeps_its_brackets_and_its_port() {
        for (url, expected) in [
            ("http://[::1]:8080/mcp", "http://[::1]:8080"),
            ("http://[::1]/mcp", "http://[::1]"),
            ("https://[2001:db8::1]:443/x", "https://[2001:db8::1]:443"),
        ] {
            assert_eq!(
                origin_of(url).unwrap_or_else(|err| panic!("{url:?}: {err}")),
                expected,
                "the origin of {url:?}"
            );
        }
    }

    // Verifies: gh #467 - a scheme-less string is refused, and the message
    // names the input. This is the *real* input error the old guard was
    // pretending to be.
    #[test]
    fn a_url_with_no_scheme_is_refused_and_named() {
        for url in ["example.com/mcp", "/mcp", "127.0.0.1:8080"] {
            let err = origin_of(url).expect_err("a scheme-less string has no origin");
            assert!(
                err.contains(url),
                "the refusal names the input {url:?}: {err}"
            );
        }
    }

    // Verifies: gh #467 - an empty authority is refused rather than becoming
    // `http://`, which would be a URL that resolves to nothing and a grant
    // that matches nothing - a silent failure dressed as success.
    #[test]
    fn an_empty_authority_is_refused() {
        for url in ["http:///mcp", "https://", "http://"] {
            let err = origin_of(url).expect_err("no authority, no origin");
            assert!(
                err.contains(url),
                "the refusal names the input {url:?}: {err}"
            );
        }
    }

    // Verifies: gh #467 - the scheme keeps its case-insensitive identity but a
    // grant lookup is exact, so a mixed-case scheme normalises rather than
    // reaching a comparison as `HTTP://`. `checked_endpoint` lowercases for the
    // same reason.
    #[test]
    fn a_mixed_case_scheme_normalises() {
        assert_eq!(
            origin_of("HTTPS://Example.com/x").expect("an origin"),
            "https://Example.com"
        );
    }
}
