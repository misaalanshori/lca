//! The OCI distribution protocol (FR-DIST-1): the bearer-token dance, the
//! redirect-following fetch, the bounded body collector, and the archive fetch.
//!
//! Anonymous pulls only (the risk table's decision). Every bound here is shipped,
//! not test-only: the public seam takes the constants production passes, so a row
//! that exercises a cap exercises what ships (gh #308/#355).

use super::Error;
use super::http::{HttpsClient, http_client, through_proxy};

/// Which artifact a request is asking for, when the caller knows: this is what
/// turns a bare registry status into a sentence a user can act on.
///
/// `oci.rs` deliberately knows the *status*, not the meaning: a `404` on a
/// manifest means "this line is not published yet", while the same `404` on a
/// blob means the registry is inconsistent and the artifact cannot be
/// assembled. Only the caller - `resolve_oci`, which knows the name, the tag,
/// and which document it asked for - can assign that meaning (gh #615).
#[derive(Debug, Clone, Copy)]
pub(super) struct Artifact<'a> {
    /// The image path the request carried (`misaalanshori/lca/openai-compatible`).
    pub image: &'a str,
    /// The tag the reference named (`abi-0.7`, `unstable`, `b9653a3e`).
    pub tag: &'a str,
}

impl Artifact<'_> {
    /// The extension name (`openai-compatible`): the last path segment of the
    /// image, because the copy has to name what the user typed rather than the
    /// registry path behind it.
    fn name(&self) -> &str {
        self.image.rsplit('/').next().unwrap_or(self.image)
    }

    /// The absence sentence for this artifact. Also emitted to the debug log,
    /// where the raw statuses live (the tree's rule: internals go to
    /// `LCA_LOG`, the user gets what to do next).
    fn missing(&self, detail: &str) -> Error {
        lca_debug::emit(
            lca_debug::Domain::Registry,
            "resolve.absent",
            &format!("{}:{} {detail}", self.image, self.tag),
        );
        Error::MissingArtifact {
            name: self.name().to_string(),
            tag: self.tag.to_string(),
        }
    }

    /// The refusal sentence: the registry saw a credential story it did not
    /// accept, which is a different fix from "this line is not published".
    fn refused(&self, detail: &str) -> Error {
        lca_debug::emit(
            lca_debug::Domain::Registry,
            "resolve.refused",
            &format!("{}:{} {detail}", self.image, self.tag),
        );
        Error::PullRefused {
            name: self.name().to_string(),
            tag: self.tag.to_string(),
        }
    }
}

/// The most one OCI document may retain, and how long one fetch may take
/// (gh #308). A manifest or config is kilobytes; a layer archive is bounded
/// separately by [`crate::MAX_ARCHIVE_BYTES`]. The cap is enforced *while
/// reading*, because the digest is verified only after the bytes land - an
/// unbounded collect is a pre-verification memory hazard.
pub const OCI_MAX_BYTES: usize = 32 * 1024 * 1024;

/// How long one OCI request may wait for its **response head** (gh #631):
/// connect, request line, status, and headers, per hop. 60 s is gh #629 §1's
/// `DEFAULT_HEADER_TIMEOUT` number - a registry that has not answered a request
/// line in a minute is not going to, and the install is holding a terminal.
pub const OCI_HEAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// How long one **body** transfer may take once its head has arrived (gh #631):
/// 300 s, the number gh #629 §1 gives a body read. A layer is megabytes and a
/// slow download is not a dead peer, so this is deliberately not the head's
/// clock - one end-to-end number either cuts off a large transfer or waits five
/// minutes on a dead socket.
pub const OCI_BODY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// The two clocks one fetch runs on (gh #631).
///
/// One value rather than two parameters because the production path and the
/// tests' seam must pass the *same* pair: a row that shortens the head clock is
/// exercising the code that ships, only faster.
#[derive(Debug, Clone, Copy)]
pub struct Deadlines {
    /// One request's head, including each redirect hop.
    pub head: std::time::Duration,
    /// One body transfer, after its head arrived.
    pub body: std::time::Duration,
}

impl Deadlines {
    /// Both clocks at one number: the shape a caller that used to pass a single
    /// end-to-end budget passes now.
    pub fn uniform(after: std::time::Duration) -> Self {
        Self {
            head: after,
            body: after,
        }
    }
}

/// The numbers production runs on.
pub const OCI_DEADLINES: Deadlines = Deadlines {
    head: OCI_HEAD_TIMEOUT,
    body: OCI_BODY_TIMEOUT,
};

/// How long one archive download may take (gh #308, restated by gh #631 as the
/// body clock). An extension archive is up to [`crate::MAX_ARCHIVE_BYTES`], so
/// it gets [`OCI_BODY_TIMEOUT`] and its head gets [`OCI_HEAD_TIMEOUT`].
pub const ARCHIVE_TIMEOUT: std::time::Duration = OCI_BODY_TIMEOUT;

/// How many redirects one fetch chain may follow (gh #308). The pre-fix code
/// used 5 on the initial attempt and none on the retry; one budget now covers
/// both, and 5 is what a registry -> CDN -> object-store chain needs.
pub const OCI_MAX_REDIRECTS: u32 = 5;

/// Resolve a reference through the OCI dance with the shipped bounds.
///
/// The public seam for tests and any future caller: the inner `fetch_oci` is this
/// function taking the client and the mutable token cache, so an exercised
/// bound is the shipped bound (the `plain_get` shape, gh #355).
pub async fn fetch_oci_public(
    url: &str,
    accept: &str,
    image: &str,
) -> Result<(Vec<u8>, hyper::HeaderMap), Error> {
    fetch_oci_within_capped(url, accept, image, OCI_DEADLINES, OCI_MAX_BYTES).await
}

/// [`fetch_oci_public`] with one deadline for every phase (the tests' seam).
pub async fn fetch_oci_within(
    url: &str,
    accept: &str,
    image: &str,
    timeout: std::time::Duration,
    max_bytes: usize,
) -> Result<(Vec<u8>, hyper::HeaderMap), Error> {
    fetch_oci_within_capped(url, accept, image, Deadlines::uniform(timeout), max_bytes).await
}

/// [`fetch_oci_public`] with explicit deadlines and cap (the tests' seam).
///
/// One code path: the production entry point passes the shipped constants, so a
/// row that exercises a clock or the cap exercises what ships.
pub async fn fetch_oci_within_capped(
    url: &str,
    accept: &str,
    image: &str,
    deadlines: Deadlines,
    max_bytes: usize,
) -> Result<(Vec<u8>, hyper::HeaderMap), Error> {
    let client = http_client()?;
    let mut token = Bearer::default();
    // A bounds row measures the transport (`fetch_oci_within*`), so it asks with
    // no artifact identity: the generic statuses are what it asserts, and the
    // absence copy is `resolve_oci`'s to own.
    fetch_oci_once(
        &client, url, accept, image, &mut token, deadlines, max_bytes, None,
    )
    .await
}

/// One request's **head**, bounded (gh #631).
///
/// The label names the phase, because "the registry did not answer" and "the
/// token endpoint did not answer" call for different checks - and an unbounded
/// head is what let a stalled registry hang an install forever.
async fn bounded_head(
    client: &HttpsClient,
    mut request: hyper::Request<http_body_util::Full<hyper::body::Bytes>>,
    label: &str,
    url: &str,
    after: std::time::Duration,
) -> Result<hyper::Response<hyper::body::Incoming>, Error> {
    through_proxy(&mut request)?;
    match tokio::time::timeout(after, client.request(request)).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(err)) => Err(Error::Fetch(format!("{url}: {err}"))),
        Err(_) => Err(Error::Fetch(format!(
            "{url}: no {label} within {after:?} - check the network, or the registry may be down"
        ))),
    }
}

/// `scheme://authority` of a URL, lowercased and with a default port dropped.
///
/// `None` when there is no authority to read, and every caller treats `None` as
/// "a different origin": an origin that cannot be parsed must never be trusted
/// with a credential (gh #631).
fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "https" => ":443",
        "http" => ":80",
        _ => "",
    };
    let authority = authority.to_ascii_lowercase();
    let authority = authority.strip_suffix(default_port).unwrap_or(&authority);
    Some(format!("{scheme}://{authority}"))
}

/// Resolve a `Location` against the URL that produced it (gh #631).
///
/// The OCI path only ever saw a `/v2/...` URL, so the old code found the origin
/// with `find("/v2/")`; a release `.zip` URL has no `/v2/`, the index came back
/// `0`, and the relative form resolved to a bare path that is not a URL at all.
/// A `//host/...` location stays on this origin on purpose: the wrong-host case
/// is a `404`, never a silent hop to another host.
fn resolve_location(base: &str, location: &str) -> Option<String> {
    if location.starts_with("https://") || location.starts_with("http://") {
        return Some(location.to_string());
    }
    if location.starts_with('/') {
        return Some(format!("{}{location}", origin_of(base)?));
    }
    // Relative to the request's own directory (RFC 3986's simple case, which is
    // what a host serving `.../latest` -> `v0.6.0/ext.zip` does).
    let path = base.split(['?', '#']).next()?;
    let directory_end = path.rfind('/')?;
    Some(format!("{}{location}", &path[..=directory_end]))
}

/// Percent-encode one query value (gh #631).
///
/// The token endpoint's `service` comes from an untrusted `401` challenge and the
/// `scope` carries the requested image name, and both are concatenated into a
/// URL. `#` would truncate the query, `&`/`=` would invent parameters, and a
/// space is not even legal there - so everything outside RFC 3986's unreserved
/// set is escaped. `:` and `/` stay readable because every real scope
/// (`repository:org/name:pull`) uses them and they are legal in a query.
fn query_encode(value: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b':' | b'/') {
            out.push(char::from(byte));
        } else {
            // Writing to a `String` cannot fail.
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Registries whose token endpoint legitimately lives on another host.
///
/// Docker Hub is the one real case: the registry is `registry-1.docker.io` and
/// the token endpoint is `auth.docker.io`. ghcr.io, quay.io and every local
/// registry keep the realm on their own origin, so this list stays this short
/// on purpose (gh #631).
const AUTH_REALM_ALLOWLIST: &[(&str, &str)] = &[
    ("registry-1.docker.io", "auth.docker.io"),
    ("index.docker.io", "auth.docker.io"),
    ("docker.io", "auth.docker.io"),
];

/// The realm a `401` challenge names, if this client will send it anything
/// (gh #631).
///
/// The token endpoint receives a pull token, so the challenge decides which host
/// gets one. The rule is: the registry's own origin, or a pinned
/// [`AUTH_REALM_ALLOWLIST`] pair over https. Anything else is refused by name
/// **before** a request is made - a hostile registry must not be able to name a
/// host and collect the token the real one issued.
fn trusted_realm(registry_url: &str, realm: &str) -> Result<String, Error> {
    let registry = origin_of(registry_url).ok_or_else(|| {
        Error::Fetch(format!(
            "{registry_url}: cannot tell which host this request went to, so its 401 challenge \
             cannot be trusted"
        ))
    })?;
    let realm_origin = origin_of(realm).ok_or_else(|| Error::UntrustedRealm {
        registry: registry.clone(),
        realm: realm.to_string(),
    })?;
    // Comparing full origins - scheme included - is what refuses a downgrade:
    // a token issued for `https://h` must never travel to `http://h`.
    if realm_origin == registry {
        return Ok(realm_origin);
    }
    let registry_host = registry.strip_prefix("https://").unwrap_or(&registry);
    let realm_host = realm_origin
        .strip_prefix("https://")
        .unwrap_or(&realm_origin);
    let allowlisted = registry.starts_with("https://")
        && realm_origin.starts_with("https://")
        && AUTH_REALM_ALLOWLIST.iter().any(|(registry_pin, auth_pin)| {
            *registry_pin == registry_host && *auth_pin == realm_host
        });
    if allowlisted {
        return Ok(realm_origin);
    }
    Err(Error::UntrustedRealm {
        registry,
        realm: realm_origin,
    })
}

/// One GET with the given headers, following redirects up to
/// [`OCI_MAX_REDIRECTS`].
///
/// **This is the one redirect loop** (gh #308 defect 1): the initial attempt
/// and the post-401 retry both go through it, so they cannot disagree about
/// the budget or about what a redirect does to the bearer. A redirect to a
/// *different origin* is the normal ghcr shape (a blob URL on the CDN), and the
/// bearer is dropped there: the signed URL does not need it and forwarding a
/// repository token past its origin is the leak gh #349 was about. The
/// comparison is over `origin_of`, scheme included, so an `https` -> `http`
/// downgrade counts as a different origin too (gh #631).
async fn get_following_redirects(
    client: &HttpsClient,
    url: &str,
    accept: &str,
    headers: &hyper::HeaderMap,
    deadlines: Deadlines,
) -> Result<hyper::Response<hyper::body::Incoming>, Error> {
    let mut target = url.to_string();
    let mut current = headers.clone();
    let mut hops = 0u32;
    loop {
        let mut request = hyper::Request::builder()
            .method("GET")
            .uri(&target)
            .header(hyper::header::ACCEPT, accept);
        for (name, value) in &current {
            request = request.header(name, value);
        }
        let request = request
            .body(http_body_util::Full::new(hyper::body::Bytes::new()))
            .map_err(|err| Error::Fetch(err.to_string()))?;
        // Per hop, not per chain: a registry that answers the first hop and
        // stalls the second is a stalled registry.
        let response =
            bounded_head(client, request, "response head", &target, deadlines.head).await?;
        if !response.status().is_redirection() {
            return Ok(response);
        }
        if hops >= OCI_MAX_REDIRECTS {
            return Err(Error::Fetch(format!(
                "{url}: followed {OCI_MAX_REDIRECTS} redirects without reaching the artifact - the registry is redirecting in a loop"
            )));
        }
        hops += 1;
        let location = response
            .headers()
            .get(hyper::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| Error::Fetch(format!("{target}: redirect with no location")))?
            .to_string();
        let next = resolve_location(&target, &location).ok_or_else(|| {
            Error::Fetch(format!(
                "{target}: redirect to `{location}` cannot be resolved"
            ))
        })?;
        if origin_of(&next) != origin_of(&target) {
            current.remove(hyper::header::AUTHORIZATION);
        }
        target = next;
    }
}

/// A bearer token and the realm that issued it (gh #631).
///
/// The realm is part of the value because a token is only ever presented back to
/// the host that issued it. The pre-fix code kept a bare `Option<String>` and
/// re-presented it to whatever realm the next challenge named.
#[derive(Default)]
pub(super) struct Bearer {
    /// `scheme://authority` of the token endpoint that issued [`Self::token`].
    realm: String,
    /// The token itself; empty means none has been issued.
    token: String,
}

impl Bearer {
    fn issued(&self) -> bool {
        !self.token.is_empty()
    }

    /// Whether this bearer may be presented to `realm`'s endpoint.
    fn valid_for(&self, realm: &str) -> bool {
        self.issued() && self.realm == realm
    }
}

/// The OCI token dance: registries answer an unauthenticated request
/// with `WWW-Authenticate: Bearer realm=...,service=...`, the client
/// fetches a (possibly anonymous) bearer token from that realm, and
/// retries once. ghcr.io requires this even for public pulls; the local
/// mock registries in the tests answer without it, which is why this
/// rides along instead of a token being mandatory.
pub(super) async fn fetch_oci(
    client: &HttpsClient,
    url: &str,
    accept: &str,
    image: &str,
    token: &mut Bearer,
    artifact: Option<Artifact<'_>>,
) -> Result<(Vec<u8>, hyper::HeaderMap), Error> {
    fetch_oci_once(
        client,
        url,
        accept,
        image,
        token,
        OCI_DEADLINES,
        OCI_MAX_BYTES,
        artifact,
    )
    .await
}

/// [`fetch_oci`] with explicit bounds; the caller owns the deadline.
#[allow(clippy::too_many_arguments)] // the seam's own bounds plus the identity
async fn fetch_oci_once(
    client: &HttpsClient,
    url: &str,
    accept: &str,
    image: &str,
    token: &mut Bearer,
    deadlines: Deadlines,
    max_bytes: usize,
    artifact: Option<Artifact<'_>>,
) -> Result<(Vec<u8>, hyper::HeaderMap), Error> {
    let authorization = |bearer: &Bearer| -> Result<hyper::HeaderMap, Error> {
        let mut headers = hyper::HeaderMap::new();
        if bearer.issued() {
            let header = hyper::header::HeaderValue::from_str(&format!("Bearer {}", bearer.token))
                .map_err(|_| {
                    Error::Fetch("registry returned an invalid authorization token".to_string())
                })?;
            headers.insert(hyper::header::AUTHORIZATION, header);
        }
        Ok(headers)
    };

    // The initial attempt: same loop, same budget as the retry below.
    let response =
        get_following_redirects(client, url, accept, &authorization(token)?, deadlines).await?;
    if response.status() != hyper::StatusCode::UNAUTHORIZED {
        if !response.status().is_success() {
            let status = response.status();
            return Err(match artifact {
                // A manifest answered `404`/`403`: the tag is not served. A
                // `403` with no challenge is "readable by someone else", which
                // is the refusal sentence, not the absence one.
                Some(artifact) if status == hyper::StatusCode::NOT_FOUND => {
                    artifact.missing(&format!("manifest HTTP {status}"))
                }
                Some(artifact) if status == hyper::StatusCode::FORBIDDEN => {
                    artifact.refused(&format!("manifest HTTP {status}, no challenge"))
                }
                _ => Error::Fetch(format!("{url}: HTTP {status}")),
            });
        }
        let headers = response.headers().clone();
        let body = collect_body_bounded(response, max_bytes, url, deadlines.body).await?;
        return Ok((body, headers));
    }

    // Challenge -> token -> one retry, the spec's dance.
    let challenge = response
        .headers()
        .get(hyper::header::WWW_AUTHENTICATE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    // The header starts with its auth scheme (`Bearer realm=...`); the
    // parameters begin after it.
    let parameters = challenge
        .strip_prefix("Bearer ")
        .unwrap_or(challenge.as_str());
    let field = |name: &str| {
        parameters.split(',').find_map(|part| {
            let part = part.trim();
            part.strip_prefix(&format!("{name}="))
                .map(|value| value.trim().trim_matches('"').to_string())
        })
    };
    let realm = field("realm")
        .ok_or_else(|| Error::Fetch(format!("{url}: HTTP401 with no usable challenge")))?;
    // The realm decides which host receives a pull token, so it is checked
    // before any request is made (gh #631). A compromised registry naming
    // `http://evil.example/` used to be handed the token issued by the real one.
    let realm_origin = trusted_realm(url, &realm)?;
    let service = field("service").unwrap_or_default();
    let scope = format!("repository:{image}:pull");
    // Gh #631: both values are pasted into a URL. A `#` in a challenge's service
    // would end the query and silently drop our scope; an `&` would add a
    // parameter nobody asked for. Encoded, each stays the one value it is.
    let token_url = format!(
        "{realm}{}service={}&scope={}",
        if realm.contains('?') { "&" } else { "?" },
        query_encode(&service),
        query_encode(&scope),
    );
    let mut token_request = hyper::Request::builder().method("GET").uri(&token_url);
    // A cached bearer is presented only to the realm that issued it: the token
    // is scoped to a realm, not to "whatever the next challenge says" (gh #631).
    if token.valid_for(&realm_origin) {
        let header = hyper::header::HeaderValue::from_str(&format!("Bearer {}", token.token))
            .map_err(|_| {
                Error::Fetch("registry returned an invalid authorization token".to_string())
            })?;
        token_request = token_request.header(hyper::header::AUTHORIZATION, header);
    }
    let token_request = token_request
        .body(http_body_util::Full::new(hyper::body::Bytes::new()))
        .map_err(|err| Error::Fetch(err.to_string()))?;
    let token_response = bounded_head(
        client,
        token_request,
        "answer from the token endpoint",
        &token_url,
        deadlines.head,
    )
    .await?;
    if !token_response.status().is_success() {
        // The anonymous token was refused for this pull scope. ghcr does this
        // for a package or tag it does not serve (the dance is how it says
        // "absent"), so a manifest request lands on the absence sentence. A
        // real credential problem reaches here too, which is why the sentence
        // names the pull scope and the channel escape rather than claiming the
        // tag never existed (gh #615).
        return Err(match artifact {
            Some(artifact) => artifact.missing(&format!(
                "anonymous token refused: {}",
                token_response.status()
            )),
            None => Error::Fetch(format!(
                "{url}: HTTP401 and the token endpoint answered {}",
                token_response.status()
            )),
        });
    }
    let body = collect_body_bounded(token_response, max_bytes, &token_url, deadlines.body).await?;
    let json: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|err| Error::Fetch(format!("token endpoint is not JSON: {err}")))?;
    // gh #308 defect 2: the distribution spec permits `access_token` where
    // ghcr answers `token`. Reading only `token` left the retry
    // unauthenticated on any registry that answers the spec's other field.
    let issued = json
        .get("token")
        .and_then(|value| value.as_str())
        .or_else(|| json.get("access_token").and_then(|value| value.as_str()));
    let Some(issued) = issued else {
        // Not a silent unauthenticated retry: quote what the endpoint
        // actually answered, which is the only way to tell "you need a
        // different scope" from "this challenge is malformed".
        let answer: String = String::from_utf8_lossy(&body).chars().take(200).collect();
        return Err(Error::Fetch(format!(
            "{url}: HTTP401 and the token endpoint answered no `token` and no `access_token` field - it said: {answer}"
        )));
    };
    token.realm = realm_origin;
    token.token = issued.to_string();

    // The retry: the SAME loop, so a 307 to the CDN (the normal ghcr blob
    // shape) is followed rather than reported as `HTTP 307 after
    // authorization` (gh #308 defect 1).
    let retry =
        get_following_redirects(client, url, accept, &authorization(token)?, deadlines).await?;
    if !retry.status().is_success() {
        let status = retry.status();
        // A token was issued and the document still 404s: the registry accepts
        // this host and the *tag* is absent - ghcr's shape for an unpublished
        // tag, and the one a 0.7-line install meets today (measured, not
        // assumed: challenge -> token -> 404). A 401/403 here is the other
        // story - the pull was authorized and then denied.
        return Err(match artifact {
            Some(artifact) if status == hyper::StatusCode::NOT_FOUND => {
                artifact.missing(&format!("manifest HTTP {status} after a token"))
            }
            Some(artifact)
                if status == hyper::StatusCode::UNAUTHORIZED
                    || status == hyper::StatusCode::FORBIDDEN =>
            {
                artifact.refused(&format!("manifest HTTP {status} after a token"))
            }
            _ => Error::Fetch(format!("{url}: HTTP {status} after authorization")),
        });
    }
    let headers = retry.headers().clone();
    let body = collect_body_bounded(retry, max_bytes, url, deadlines.body).await?;
    Ok((body, headers))
}

/// Read a response body to bytes, refusing one over `max_bytes` **while
/// reading** (gh #308 defect 3): the digest is verified only after the bytes
/// land, so an unbounded collect is a pre-verification memory hazard.
///
/// The body is its own clock (gh #631, `Deadlines::body`): a read that never
/// finishes fails inside it instead of hanging the install.
async fn collect_body_bounded(
    response: hyper::Response<hyper::body::Incoming>,
    max_bytes: usize,
    url: &str,
    timeout: std::time::Duration,
) -> Result<Vec<u8>, Error> {
    use http_body_util::BodyExt as _;
    let target = url;
    // A declared length over the cap is refused before reading a byte.
    if let Some(length) = response
        .headers()
        .get(hyper::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.parse::<u64>().ok())
        && length > max_bytes as u64
    {
        return Err(Error::Fetch(format!(
            "{target}: the response declares {length} bytes, over the {max_bytes} byte limit for this fetch - the registry is serving something other than the artifact"
        )));
    }
    let mut body = response.into_body();
    let mut collected: Vec<u8> = Vec::new();
    let read = async {
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|err| Error::Fetch(format!("{target}: {err}")))?;
            let Some(chunk) = frame.data_ref() else {
                continue; // trailers and the like carry no payload
            };
            if collected.len() + chunk.len() > max_bytes {
                return Err(Error::Fetch(format!(
                    "{target}: the response passed the {max_bytes} byte limit for this fetch - the registry is serving something other than the artifact"
                )));
            }
            collected.extend_from_slice(chunk);
        }
        Ok(collected)
    };
    match tokio::time::timeout(timeout, read).await {
        Ok(outcome) => outcome,
        Err(_) => Err(Error::Fetch(format!(
            "{target}: the body did not arrive within {timeout:?} - the host stalled mid-transfer"
        ))),
    }
}

pub(super) async fn fetch_bytes(
    client: &HttpsClient,
    url: &str,
    accept: &str,
) -> Result<(Vec<u8>, hyper::HeaderMap), Error> {
    // A release asset answers 302 to its CDN, a blob answers 307 to the
    // registry's store - both plain GETs with no credential to drop. Same
    // loop and budget as the OCI path since gh #308: two redirect policies in
    // one file is how the post-401 retry ended up with none.
    let empty = hyper::HeaderMap::new();
    // The archive's own pair of clocks (gh #631): the same head number as an OCI
    // request, and the archive body number.
    let deadlines = Deadlines {
        head: OCI_HEAD_TIMEOUT,
        body: ARCHIVE_TIMEOUT,
    };
    let response = get_following_redirects(client, url, accept, &empty, deadlines).await?;
    let status = response.status();
    let headers = response.headers().clone();
    if !status.is_success() {
        return Err(Error::Fetch(format!("{url}: HTTP {status}")));
    }
    // Gh #350: bound what one download may retain, and do it while reading
    // (gh #308). The member ceilings in `read_archive` bound the *expanded*
    // size; this bounds the bytes that arrive before any of that runs.
    let body = collect_body_bounded(
        response,
        crate::MAX_ARCHIVE_BYTES as usize,
        url,
        deadlines.body,
    )
    .await?;
    Ok((body, headers))
}

#[cfg(test)]
mod realm_and_location_tests {
    use super::*;

    // Verifies: gh #631 - a `service` from an untrusted challenge and a `scope`
    // carrying the image name are single query values. `#` truncating the query
    // (dropping our scope) and `&` inventing a parameter are the two failures.
    #[test]
    fn token_query_values_are_encoded_as_single_parameters() {
        assert_eq!(query_encode("ghcr.io"), "ghcr.io");
        assert_eq!(
            query_encode("repository:misaalanshori/lca:tool:pull"),
            "repository:misaalanshori/lca:tool:pull",
            "the scope grammar stays readable"
        );
        assert_eq!(query_encode("a#b"), "a%23b", "`#` cannot end the query");
        assert_eq!(
            query_encode("a&b=c"),
            "a%26b%3Dc",
            "`&`/`=` stay in the value"
        );
        assert_eq!(query_encode("a b"), "a%20b", "a space is not legal there");
        assert_eq!(query_encode("é"), "%C3%A9", "non-ASCII is the UTF-8 bytes");
    }

    /// Verifies: gh #631 - a realm on the registry's own origin is what every
    /// registry the project pulls from uses, and it is always accepted (the
    /// loopback registries the tests drive are the same shape).
    #[test]
    fn the_registrys_own_origin_is_an_acceptable_realm() {
        assert_eq!(
            trusted_realm(
                "https://ghcr.io/v2/x/y/manifests/v1",
                "https://ghcr.io/token"
            )
            .expect("same origin"),
            "https://ghcr.io"
        );
        // A default port is the same origin as no port.
        assert_eq!(
            trusted_realm("https://ghcr.io:443/v2/x/y", "https://ghcr.io/token")
                .expect("443 is the default for https"),
            "https://ghcr.io"
        );
        // And for `http`, which is the scheme a loopback registry uses: a
        // registry addressed with the default port spelled out is the same
        // origin as one addressed without it. Without this the `http` arm of
        // the default-port table is unexercised (`cargo mutants` found it:
        // the arm's removal survived the suite), and a `:80` spelling would
        // make its own realm look foreign.
        assert_eq!(
            trusted_realm(
                "http://registry.internal:80/v2/x/y",
                "http://registry.internal/token"
            )
            .expect("80 is the default for http"),
            "http://registry.internal"
        );
        assert_eq!(
            trusted_realm(
                "http://127.0.0.1:5000/v2/x/y",
                "http://127.0.0.1:5000/token"
            )
            .expect("loopback registries are http and same-origin"),
            "http://127.0.0.1:5000"
        );
    }

    /// Verifies: gh #631 - Docker Hub is the one real registry whose token
    /// endpoint is another host, so it is the one pinned pair; nothing else
    /// crosses an origin on the strength of a header.
    #[test]
    fn only_the_pinned_auth_hosts_are_acceptable_off_origin() {
        assert_eq!(
            trusted_realm(
                "https://registry-1.docker.io/v2/library/alpine/manifests/latest",
                "https://auth.docker.io/token"
            )
            .expect("Docker Hub's realm is auth.docker.io"),
            "https://auth.docker.io"
        );
        // The pin is a pair: that auth host for any other registry is refused,
        // and any other auth host for Docker Hub is refused.
        assert!(matches!(
            trusted_realm("https://ghcr.io/v2/x/y", "https://auth.docker.io/token"),
            Err(Error::UntrustedRealm { .. })
        ));
        assert!(matches!(
            trusted_realm(
                "https://registry-1.docker.io/v2/x/y",
                "https://evil.example/token"
            ),
            Err(Error::UntrustedRealm { .. })
        ));
    }

    /// Verifies: gh #631 - a challenge pointing anywhere else is refused by
    /// name, including a scheme downgrade on the registry's own host.
    #[test]
    fn a_foreign_or_downgraded_realm_is_refused_by_name() {
        for realm in [
            "http://evil.example/token",
            "https://evil.example/token",
            "http://127.0.0.1:9999/token", // same host, different port
            "http://ghcr.io/token",        // same host, https -> http
            "not-a-url",
        ] {
            let err = trusted_realm("https://ghcr.io/v2/x/y", realm)
                .expect_err("that challenge must not receive a token");
            let text = err.to_string();
            assert!(
                matches!(err, Error::UntrustedRealm { .. }),
                "{realm}: a named refusal, not a transport error: {text}"
            );
            assert!(
                text.contains("refusing to send a pull token"),
                "{realm}: says what it will not do: {text}"
            );
        }
    }

    /// Verifies: gh #631 - a relative `Location` resolves against the request
    /// URL, including on a `.zip` URL that carries no `/v2/` segment (the shape
    /// that used to resolve to a bare path).
    #[test]
    fn a_relative_location_resolves_against_the_request() {
        let base = "https://example.invalid/releases/latest";
        assert_eq!(
            resolve_location(base, "/files/ext.zip").as_deref(),
            Some("https://example.invalid/files/ext.zip")
        );
        assert_eq!(
            resolve_location(base, "ext.zip").as_deref(),
            Some("https://example.invalid/releases/ext.zip")
        );
        assert_eq!(
            resolve_location(base, "https://cdn.example/x.zip").as_deref(),
            Some("https://cdn.example/x.zip")
        );
        // A query string is not part of the base's directory.
        assert_eq!(
            resolve_location("https://h/a/b?x=1", "c.zip").as_deref(),
            Some("https://h/a/c.zip")
        );
    }
}
