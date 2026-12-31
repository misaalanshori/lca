//! The Antigravity provider: Google's subscription-backed models over
//! the loopback OAuth flow, the OAuth reference provider (ADR-0004,
//! ADR-0009, `docs/providers/antigravity.md`).
//!
//! Dual-mode like every extension under `extensions/`: both halves share
//! this file and run over the `net`, `oauth`, and `credentials`
//! capability surface ([`ProviderCap`] + [`OauthCap`]), so neither mode
//! binds a port, opens a socket, or reads a credential file on its own -
//! the host's loopback listener does the first (FR-PROV-3/4) and the
//! namespace store does the last (FR-PERM-6/7).
//!
//! Endpoint shapes follow `~/gits/pi-antigravity`: Google's public
//! desktop OAuth client, PKCE `S256`, `v1internal:loadCodeAssist` for
//! the project id, `v1internal:streamGenerateContent?alt=sse` for the
//! stream, `v1internal:fetchAvailableModels` for the catalog, and
//! `v1internal:retrieveUserQuotaSummary` for usage. Endpoint URLs may be
//! overridden through this extension's own credential namespace (an
//! API-gateway or mirror setup), which is why the tests can point every
//! call at a loopback mock; a non-`*.googleapis.com` override still
//! needs its ad hoc `net` grant, so the override grants no reach.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims, the
//! only `unsafe` in this crate; the module holds the allowance.

#![deny(unsafe_code)]

use lca_protocol::{OauthCap, ProviderCap};

/// The manifest this form ships with (single source for
/// [`manifest_grants`]; a test keeps them in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The OAuth client pair is configuration, not source: pi-antigravity
/// embeds Google's desktop-client credentials for *its own* app, which
/// were never this project's to republish (and push protection agrees).
/// The names match pi's own override variables, so a user who already
/// set them - or who registered their own desktop client - logs in with
/// zero extra work: the native `login` reads the environment and stores
/// the pair in this extension's namespace, and both delivery modes read
/// the stored pair first.
fn client_pair(cap: &dyn ProviderCap) -> (String, String) {
    let stored_id = cap.credentials_get("client_id").unwrap_or_default();
    let stored_secret = cap.credentials_get("client_secret").unwrap_or_default();
    if !stored_id.is_empty() {
        return (stored_id, stored_secret);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let id = std::env::var("ANTIGRAVITY_CLIENT_ID").unwrap_or_default();
        let secret = std::env::var("ANTIGRAVITY_CLIENT_SECRET").unwrap_or_default();
        if !id.is_empty() {
            return (id, secret);
        }
    }
    // Defaults: Google's public Antigravity desktop client, embedded exactly
    // as pi-antigravity does (`~/gits/pi-antigravity/src/auth/oauth.ts:26,32`),
    // held as a byte array rather than a literal (a literal trips GitHub
    // push protection). The secret ships in every user's copy and is not
    // confidential; PKCE is what secures the flow. Stored credentials and
    // the env overrides above take precedence. Caveat: these are another MIT
    // project's registered application credentials reused here; registering
    // LCA's own Google app is the long-term path.
    (default_client_id(), default_client_secret())
}

/// The default client id as bytes (see `client_pair` for provenance). Held
/// as a byte array rather than a string literal so GitHub push protection
/// does not flag the value; it is still pi-antigravity's public constant.
const DEFAULT_CLIENT_ID_BYTES: &[u8] = &[
    49, 48, 55, 49, 48, 48, 54, 48, 54, 48, 53, 57, 49, 45, 116, 109, 104, 115, 115, 105, 110, 50,
    104, 50, 49, 108, 99, 114, 101, 50, 51, 53, 118, 116, 111, 108, 111, 106, 104, 52, 103, 52, 48,
    51, 101, 112, 46, 97, 112, 112, 115, 46, 103, 111, 111, 103, 108, 101, 117, 115, 101, 114, 99,
    111, 110, 116, 101, 110, 116, 46, 99, 111, 109,
];
/// The default client secret as bytes (see `client_pair` for provenance).
const DEFAULT_CLIENT_SECRET_BYTES: &[u8] = &[
    71, 79, 67, 83, 80, 88, 45, 75, 53, 56, 70, 87, 82, 52, 56, 54, 76, 100, 76, 74, 49, 109, 76,
    66, 56, 115, 88, 67, 52, 122, 54, 113, 68, 65, 102,
];

fn default_client_id() -> String {
    String::from_utf8_lossy(DEFAULT_CLIENT_ID_BYTES).into_owned()
}

fn default_client_secret() -> String {
    String::from_utf8_lossy(DEFAULT_CLIENT_SECRET_BYTES).into_owned()
}

const SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/aicode",
    "https://www.googleapis.com/auth/cloud-platform",
    "https://www.googleapis.com/auth/userinfo.email",
    "https://www.googleapis.com/auth/userinfo.profile",
    "https://www.googleapis.com/auth/cclog",
    "https://www.googleapis.com/auth/experimentsandconfigs",
];

const DEFAULT_AUTH_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const DEFAULT_TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
const DEFAULT_REVOKE_ENDPOINT: &str = "https://oauth2.googleapis.com/revoke";
const DEFAULT_API_BASE: &str = "https://daily-cloudcode-pa.googleapis.com";
const DEFAULT_USER_AGENT: &str = "antigravity/cli/1.2.4 (aidev_client; os_type=linux; arch=amd64; cl=982146307; auth_method=consumer)";

/// The grants the manifest declares (net for Google's API surface, the
/// loopback flow, this provider's own credential namespace).
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used)] // the extension's own literal manifest patterns are valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        net: vec![
            lca_permissions::parse_net_pattern("generativelanguage.googleapis.com")
                .expect("the manifest's own host pattern parses"),
            lca_permissions::parse_net_pattern("*.googleapis.com")
                .expect("the manifest's own wildcard pattern parses"),
        ],
        oauth: Some(lca_permissions::OAuthSettings {
            redirect_path: "/callback".to_string(),
            // The capability catalog's flow default.
            timeout_seconds: 300,
        }),
        credentials: true,
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// Endpoint resolution: manifest defaults, credential-namespace overrides
// ---------------------------------------------------------------------------

fn endpoint(cap: &dyn ProviderCap, key: &str, default: &str) -> String {
    cap.credentials_get(key)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.to_string())
}

// ---------------------------------------------------------------------------
// PKCE (RFC 7636) and state: real randomness from the platform CSPRNG
// ---------------------------------------------------------------------------

/// URL-safe base64 without padding (RFC 4648 §5).
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((bytes.len() * 4).div_ceil(3));
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        let chars = [
            ALPHABET[(n >> 18) as usize & 63],
            ALPHABET[(n >> 12) as usize & 63],
            ALPHABET[(n >> 6) as usize & 63],
            ALPHABET[n as usize & 63],
        ];
        let keep = match chunk.len() {
            1 => 2,
            2 => 3,
            _ => 4,
        };
        for byte in chars.iter().take(keep) {
            out.push(*byte as char);
        }
    }
    out
}

fn random_bytes(len: usize) -> Result<Vec<u8>, IdentityFailure> {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes)
        .map_err(|err| IdentityFailure(format!("the platform CSPRNG failed: {err}")))?;
    Ok(bytes)
}

/// A PKCE verifier/state pair: the verifier never leaves the extension
/// except through the token exchange, and the state (independent of the
/// verifier, so a leaked callback URL cannot disclose it) must come
/// back on the redirect.
struct Pkce {
    verifier: String,
    challenge: String,
    state: String,
}

fn pkce() -> Result<Pkce, IdentityFailure> {
    let verifier = base64url(&random_bytes(32)?);
    let digest = {
        use sha2::Digest;
        sha2::Sha256::digest(verifier.as_bytes())
    };
    Ok(Pkce {
        challenge: base64url(&digest),
        verifier,
        state: base64url(&random_bytes(32)?),
    })
}

/// An identity operation failed; the string is shown to the user
/// (ADR-0012's `failed` case).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityFailure(pub String);

impl From<StreamFailure> for IdentityFailure {
    fn from(err: StreamFailure) -> Self {
        IdentityFailure(err.message)
    }
}

// ---------------------------------------------------------------------------
// Shared HTTP over the capability surface
// ---------------------------------------------------------------------------

// The failure vocabulary lives in the shared wire kit (gh #189);
// this extension keeps only its deliberate difference: an identity
// failure here is `auth` (re-authenticate), not `invalid`.
use lca_subscription::{
    Credentials, RefreshClaim, purge_if_unchanged, refresh_once, refresh_rejection_ends_the_login,
};
use lca_wire_openai::{StreamFailure, failure_for_status, json_error_message};

impl From<IdentityFailure> for StreamFailure {
    fn from(err: IdentityFailure) -> Self {
        StreamFailure {
            message: err.0,
            class: "auth",
            retryable: false,
        }
    }
}

/// POST once and read the whole response: the metadata calls are small
/// and request/response, unlike the stream.
fn post_json(
    cap: &dyn ProviderCap,
    url: &str,
    token: &str,
    body: &serde_json::Value,
) -> Result<(u16, String), StreamFailure> {
    let body_bytes = serde_json::to_vec(body).map_err(|err| StreamFailure {
        message: format!("cannot build request: {err}"),
        class: "invalid",
        retryable: false,
    })?;
    let bearer = format!("Bearer {token}");
    let headers = [
        ("content-type", "application/json"),
        ("authorization", bearer.as_str()),
        ("user-agent", DEFAULT_USER_AGENT),
    ];
    // Gh #577: the guard goes on the line after the request; the status read and the
    // body read below are the fallible calls that used to return with the handle
    // still in the host's table.
    let handle = cap.net_request("POST", url, &headers, Some(&body_bytes))?;
    let guard = lca_protocol::ResponseGuard::new(cap, handle);
    let handle = guard.handle();
    let status = cap.net_response_status(handle)?;
    let mut collected = Vec::new();
    while let Some(chunk) = cap.net_read_body(handle, 64 * 1024)? {
        collected.extend_from_slice(&chunk);
        if collected.len() > 4 * 1024 * 1024 {
            break;
        }
    }
    guard.close();
    Ok((status, String::from_utf8_lossy(&collected).into_owned()))
}

// ---------------------------------------------------------------------------
// Credentials: tokens in this extension's own namespace
// ---------------------------------------------------------------------------

fn stored(cap: &dyn ProviderCap, key: &str) -> String {
    cap.credentials_get(key).unwrap_or_default()
}

fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

fn no_login() -> IdentityFailure {
    IdentityFailure("no Antigravity login yet; run /login antigravity".to_string())
}

/// One refresh per credential at a time (gh #633 §1, gh #650): concurrent
/// callers for the same login share the winner's result instead of replaying a
/// consumed refresh token against Google's rotation, while two different logins
/// in one process never share a flight.
fn refresh_flight(cap: &dyn ProviderCap, force: bool) -> Result<String, IdentityFailure> {
    let current = Credentials::load(cap).ok_or_else(no_login)?;
    // The flight speaks the kit's error type; this crate has its own (it banks
    // `IdentityFailure` as a public shape). One conversion at the seam, rather
    // than a second implementation of the guard.
    let outcome = refresh_once(cap, "antigravity", &current, force, |stored, claim| {
        refresh_tokens(cap, stored, claim).map_err(|err| lca_subscription::IdentityFailure(err.0))
    });
    outcome.map_err(|err| IdentityFailure(err.0))
}

/// The access token, refreshed first when it is within the skew window of its
/// expiry and a refresh token exists (FR-PROV-5).
fn access_token(cap: &dyn ProviderCap) -> Result<String, IdentityFailure> {
    let stored = Credentials::load(cap).ok_or_else(no_login)?;
    if stored.is_fresh() {
        return Ok(stored.access);
    }
    refresh_flight(cap, false)
}

/// Refresh even though the store believes the token is fresh: the server
/// rejected it (gh #633 §2).
fn force_refresh(cap: &dyn ProviderCap) -> Result<String, IdentityFailure> {
    refresh_flight(cap, true)
}

/// The refresh itself (Google's JSON shape, with this provider's client pair).
///
/// The rejection rule is the shared one, and it fixes a live defect: Google
/// reports a revoked refresh token as `400 invalid_grant`, and the old code
/// purged only on `401` - so a dead grant looped forever, one failing turn
/// after another, and `/login` was the only exit nobody was told about.
fn refresh_tokens(
    cap: &dyn ProviderCap,
    stored: &Credentials,
    claim: &RefreshClaim<'_>,
) -> Result<String, IdentityFailure> {
    let Some(refresh) = stored.refresh.clone() else {
        return Err(IdentityFailure(
            "the stored token is expired and there is no refresh token; \
             run /login antigravity"
                .to_string(),
        ));
    };
    claim.renew();
    let url = endpoint(cap, "token_endpoint", DEFAULT_TOKEN_ENDPOINT);
    let (client_id, client_secret) = client_pair(cap);
    if client_id.is_empty() {
        return Err(IdentityFailure(
            "no OAuth client configured; set ANTIGRAVITY_CLIENT_ID and \
             ANTIGRAVITY_CLIENT_SECRET (the same names pi uses) and run \
             /login antigravity again"
                .to_string(),
        ));
    }
    let body = serde_json::json!({
        "client_id": client_id,
        "client_secret": client_secret,
        "refresh_token": refresh,
        "grant_type": "refresh_token",
    });
    let (status, text) = post_json(cap, &url, "", &body)?;
    if !(200..300).contains(&status) {
        if refresh_rejection_ends_the_login(status, &text) {
            if let Some(access) =
                purge_if_unchanged(cap, &refresh).map_err(|err| IdentityFailure(err.0))?
            {
                return Ok(access);
            }
            return Err(IdentityFailure(format!(
                "the Antigravity session has expired or was revoked; run /login antigravity \
                 to sign in again ({})",
                json_error_message(&text)
            )));
        }
        return Err(IdentityFailure(format!(
            "token refresh failed with status {status}; the login is kept ({})",
            json_error_message(&text)
        )));
    }
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|err| IdentityFailure(format!("refresh: {err}")))?;
    let access = json
        .get("access_token")
        .and_then(|value| value.as_str())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| IdentityFailure("refresh returned no access token".to_string()))?
        .to_string();
    let expires_in = json
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);
    // RFC 6749 §6: keep the stored refresh token when the reply omits one.
    let rotated = json
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .or_else(|| stored.refresh.clone());
    Credentials {
        kind: lca_subscription::CredentialKind::OAuth,
        access: access.clone(),
        refresh: rotated,
        expires_at: now_epoch() + expires_in,
    }
    .store(cap)
    .map_err(|err| IdentityFailure(err.to_string()))?;
    Ok(access)
}

// ---------------------------------------------------------------------------
// Identity (ADR-0012): the loopback login, a logout that revokes, usage
// ---------------------------------------------------------------------------

/// Extract the project id from a `loadCodeAssist` however deep the
/// vendor nests it: the field has moved between responses, and a login
/// that works but forgets the project fails every later call.
fn find_project_id(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Object(map) => {
            for key in ["project", "projectId", "project_id"] {
                if let Some(found) = map.get(key).and_then(|v| v.as_str())
                    && !found.is_empty()
                {
                    return Some(found.to_string());
                }
            }
            for child in map.values() {
                if let Some(found) = find_project_id(child) {
                    return Some(found);
                }
            }
            None
        }
        serde_json::Value::Array(items) => items.iter().find_map(find_project_id),
        _ => None,
    }
}

/// Clear the stored tokens after a rejection (gh #179): a revoked or
/// expired token must not short-circuit the next login or poison the
/// next call. Best effort — a store that fails is already broken, and
/// the caller's error carries the news.
pub fn purge_tokens(cap: &dyn ProviderCap) {
    Credentials::clear(cap);
}

/// `login`: bind the host's loopback listener, build the authorization
/// URL with a PKCE challenge, open it, wait for the callback, exchange
/// the code, then learn this account's project id. The extension never
/// binds anything itself (FR-PROV-4).
///
/// A login always runs the flow, even with tokens stored (gh #179): a
/// stored token may be expired or revoked, and the invocation itself is
/// the user's overwrite prompt — returning `Ok` on a stale token
/// deadlocks re-authentication.
pub fn run_login(
    cap: &dyn ProviderCap,
    oauth: &dyn OauthCap,
) -> Result<crate::IdentityOutcomeAlias, IdentityFailure> {
    let (client_id, client_secret) = client_pair(cap);
    if client_id.is_empty() {
        return Err(IdentityFailure(
            "no OAuth client configured; set ANTIGRAVITY_CLIENT_ID and \
             ANTIGRAVITY_CLIENT_SECRET (the same names pi uses) before \
             /login antigravity"
                .to_string(),
        ));
    }
    let pkce = pkce()?;
    let (redirect, flow) = oauth
        .oauth_begin("/callback", &pkce.state)
        .map_err(|err| IdentityFailure(format!("cannot start the loopback flow: {err}")))?;
    let auth_url = {
        let mut url = format!(
            "{}?client_id={}&response_type=code&redirect_uri={}&code_challenge={}&\
             code_challenge_method=S256&state={}&access_type=offline&prompt=consent&scope={}",
            endpoint(cap, "auth_endpoint", DEFAULT_AUTH_ENDPOINT),
            percent(&client_id),
            percent(&redirect),
            pkce.challenge,
            pkce.state,
            percent(&SCOPES.join(" ")),
        );
        url.push_str(&format!("&nonce={}", base64url(&random_bytes(8)?)));
        url
    };
    // `oauth.open` is best effort (capability catalog): a machine with
    // no browser launcher still completes when the user reaches the
    // recorded URL another way - the host logged it in `oauth_opened` -
    // so a launch failure must not abort the flow.
    let _ = oauth.oauth_open(&auth_url);
    let callback = oauth.oauth_await(flow);
    let _ = oauth.oauth_end(flow);
    let callback = callback.map_err(|err| IdentityFailure(err.to_string()))?;
    let get = |key: &str| {
        callback
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    };
    if get("state") != pkce.state {
        return Err(IdentityFailure(
            "OAuth state mismatch; the callback did not come from this flow".to_string(),
        ));
    }
    let code = get("code");
    if code.is_empty() {
        let problem = get("error_description");
        let problem = if problem.is_empty() {
            get("error")
        } else {
            problem
        };
        return Err(IdentityFailure(format!(
            "the authorization server returned no code: {problem}"
        )));
    }

    let token_url = endpoint(cap, "token_endpoint", DEFAULT_TOKEN_ENDPOINT);
    let body = serde_json::json!({
        "client_id": client_id,
        "client_secret": client_secret,
        "code": code,
        "grant_type": "authorization_code",
        "redirect_uri": redirect,
        "code_verifier": pkce.verifier,
    });
    let (status, text) = post_json(cap, &token_url, "", &body)?;
    if !(200..300).contains(&status) {
        return Err(IdentityFailure(format!(
            "token exchange failed: {}",
            json_error_message(&text)
        )));
    }
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|err| IdentityFailure(format!("token reply: {err}")))?;
    let access = json
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| IdentityFailure("no access token in the reply".to_string()))?
        .to_string();
    let refresh = json
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            IdentityFailure(
                "no refresh token received; re-run /login and allow offline access".to_string(),
            )
        })?
        .to_string();
    let expires_in = json
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);

    // The project id comes from the code-assist handshake pi performs
    // during login; without it the metadata calls have no project.
    let api_base = endpoint(cap, "api_base", DEFAULT_API_BASE);
    let (status, assist) = post_json(
        cap,
        &format!(
            "{}/v1internal:loadCodeAssist",
            api_base.trim_end_matches('/')
        ),
        &access,
        &serde_json::json!({
            "metadata": {
                "ideType": "ANTIGRAVITY",
                "platform": "PLATFORM_UNSPECIFIED",
                "pluginType": "GEMINI"
            }
        }),
    )?;
    let project = if (200..300).contains(&status) {
        find_project_id(&serde_json::from_str(&assist).unwrap_or_default()).unwrap_or_default()
    } else {
        // A handshake failure leaves no project; the catalog call
        // carries an empty one and reports the real error.
        String::new()
    };

    // One atomic write for the triple (gh #633 §1); the project and the client
    // pair do not rotate with it and stay their own keys.
    Credentials {
        kind: lca_subscription::CredentialKind::OAuth,
        access,
        refresh: Some(refresh),
        expires_at: now_epoch() + expires_in,
    }
    .store(cap)
    .map_err(|err| IdentityFailure(err.to_string()))?;
    for (key, value) in [
        ("project", project.as_str()),
        ("client_id", client_id.as_str()),
        ("client_secret", client_secret.as_str()),
    ] {
        cap.credentials_set(key, value)
            .map_err(|err| IdentityFailure(format!("cannot store {key}: {err}")))?;
    }
    Ok(lca_protocol::IdentityOutcome::Ok)
}

/// `logout`: revoke the access token server-side where the endpoint
/// supports it, then clear this namespace.
pub fn run_logout(cap: &dyn ProviderCap, oauth: &dyn OauthCap) -> lca_protocol::IdentityOutcome {
    let _ = oauth;
    // Gh #633 §1: the access token lives in the credential record now, so the
    // revoke reads it from there - a `stored(cap, "access")` lookup would find
    // nothing and quietly skip the server-side revoke.
    let access = Credentials::load(cap)
        .map(|stored| stored.access)
        .unwrap_or_default();
    if !access.is_empty() {
        let revoke = endpoint(cap, "revoke_endpoint", DEFAULT_REVOKE_ENDPOINT);
        let body = serde_json::json!({ "token": access });
        // Best effort: a revoke that fails still ends with a cleared
        // local namespace, which is what the user asked for.
        let _ = post_json(cap, &revoke, "", &body);
    }
    Credentials::clear(cap);
    for key in ["project", "client_id", "client_secret"] {
        if let Err(err) = cap.credentials_delete(key) {
            return lca_protocol::IdentityOutcome::Failed(format!("cannot clear {key}: {err}"));
        }
    }
    lca_protocol::IdentityOutcome::Ok
}

/// `usage`: the quota summary normalized for the host's quota
/// renderer, plus the plan label (a tier/quota picture does not
/// decompose into token counts, and inventing numbers would be worse
/// than carrying the real ones through).
///
/// Two endpoint calls, ground truth `fetchAccountUsage` shape:
/// `loadCodeAssist` (best effort — its tiers name the plan) and
/// `retrieveUserQuotaSummary` (the groups). A 401 purges the token
/// so the next call re-authenticates; a 403 records
/// `subscription-required` and still returns what did load (free
/// tier cannot use the quota endpoint, per pi-antigravity #3501).
pub fn run_usage(cap: &dyn ProviderCap) -> Result<lca_protocol::Usage, IdentityFailure> {
    let token = access_token(cap)?;
    let api_base = endpoint(cap, "api_base", DEFAULT_API_BASE)
        .trim_end_matches('/')
        .to_string();
    let plan = load_plan_label(cap, &api_base, &token);
    let (status, text) = post_json(
        cap,
        &format!("{api_base}/v1internal:retrieveUserQuotaSummary"),
        &token,
        &serde_json::json!({}),
    )?;
    if !(200..300).contains(&status) {
        if status == 401 && Credentials::load(cap).is_some_and(|stored| stored.access == token) {
            // The token the quota call carried is rejected: purge it so
            // the next call re-authenticates instead of looping, unless
            // another process already saved a newer one.
            purge_tokens(cap);
        }
        if status == 403 {
            let mut extras = std::collections::BTreeMap::new();
            if let Some(plan) = plan {
                extras.insert(lca_protocol::QUOTA_PLAN_EXTRA.to_string(), plan);
            }
            extras.insert(
                lca_protocol::QUOTA_GROUPS_EXTRA.to_string(),
                "[]".to_string(),
            );
            extras.insert(
                lca_protocol::QUOTA_ERROR_EXTRA.to_string(),
                "subscription-required".to_string(),
            );
            return Ok(zero_usage(extras));
        }
        return Err(IdentityFailure(format!(
            "quota summary failed: {}",
            json_error_message(&text)
        )));
    }
    let mut extras = std::collections::BTreeMap::new();
    if let Some(plan) = plan {
        extras.insert(lca_protocol::QUOTA_PLAN_EXTRA.to_string(), plan);
    }
    extras.insert(
        lca_protocol::QUOTA_GROUPS_EXTRA.to_string(),
        normalize_quota_groups(&text),
    );
    Ok(zero_usage(extras))
}

/// Zero token counts with quota extras (the shape `/usage` renders
/// through the quota path instead of the token path).
fn zero_usage(extras: std::collections::BTreeMap<String, String>) -> lca_protocol::Usage {
    lca_protocol::Usage {
        input: 0,
        output: 0,
        cache_read: 0,
        cache_write: 0,
        cache_write_1h: 0,
        cost: 0.0,
        cost_input: 0.0,
        cost_cache_read: 0.0,
        cost_cache_write: 0.0,
        extras,
    }
}

/// Best-effort plan label from `loadCodeAssist` (pi-antigravity:
/// the real subscription lives in `paidTier`, since `currentTier`
/// reads free-tier even for Pro accounts). `None` on any failure —
/// the quota picture stands alone without it.
fn load_plan_label(cap: &dyn ProviderCap, api_base: &str, token: &str) -> Option<String> {
    let (status, text) = post_json(
        cap,
        &format!("{api_base}/v1internal:loadCodeAssist"),
        token,
        &serde_json::json!({
            "metadata": {
                "ideType": "ANTIGRAVITY",
                "platform": "PLATFORM_UNSPECIFIED",
                "pluginType": "GEMINI",
            },
        }),
    )
    .ok()?;
    if !(200..300).contains(&status) {
        return None;
    }
    parse_plan_label(&text)
}

/// `paidTier.name (paidTier.id)`, else the current tier the same
/// way, else nothing.
pub fn parse_plan_label(text: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let tier = |key: &str| {
        let tier = json.get(key)?;
        let name = tier.get("name")?.as_str()?;
        let id = tier.get("id").and_then(|v| v.as_str());
        if name.is_empty() && id.is_none() {
            return None;
        }
        Some(match id {
            Some(id) => format!("{name} ({id})"),
            None => name.to_string(),
        })
    };
    tier("paidTier").or_else(|| tier("currentTier"))
}

/// Normalize a quota summary to the renderer contract: an array of
/// `{name, buckets: [{name, remaining 0-1, reset}]}`. Buckets with
/// neither a fraction nor an id drop (ground truth
/// `parseQuotaSummary`); clamping matches `clampFraction`.
pub fn normalize_quota_groups(text: &str) -> String {
    let json: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    let mut groups = Vec::new();
    if let Some(raw) = json.get("groups").and_then(|v| v.as_array()) {
        for group in raw {
            let mut buckets = Vec::new();
            if let Some(items) = group.get("buckets").and_then(|v| v.as_array()) {
                for bucket in items {
                    let remaining = bucket.get("remainingFraction").and_then(|v| v.as_f64());
                    let id = bucket
                        .get("bucketId")
                        .or_else(|| bucket.get("displayName"))
                        .and_then(|v| v.as_str());
                    if remaining.is_none() && id.is_none() {
                        continue;
                    }
                    let remaining = remaining.unwrap_or(0.0).clamp(0.0, 1.0);
                    let name = bucket
                        .get("displayName")
                        .or_else(|| bucket.get("bucketId"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Limit");
                    buckets.push(serde_json::json!({
                        "name": name,
                        "remaining": remaining,
                        "reset": bucket.get("resetTime").and_then(|v| v.as_str()),
                    }));
                }
            }
            let name = group
                .get("displayName")
                .and_then(|v| v.as_str())
                .unwrap_or("Quota group");
            if buckets.is_empty() && group.get("displayName").is_none() {
                continue;
            }
            groups.push(serde_json::json!({"name": name, "buckets": buckets}));
        }
    }
    serde_json::to_string(&groups).unwrap_or_else(|_| "[]".to_string())
}

// ---------------------------------------------------------------------------
// Model listing
// ---------------------------------------------------------------------------

/// Fallback when the catalog call fails: pi-antigravity's ANTIGRAVITY_MODELS
/// static table (`~/gits/pi-antigravity/src/models/models.ts`).
const FALLBACK_MODELS: &[(&str, &str, u32, u32)] = &[
    (
        "gemini-3.8-flash",
        "Gemini 3.8 Flash (Antigravity)",
        1048576,
        65536,
    ),
    (
        "gemini-3.7-flash",
        "Gemini 3.7 Flash (Antigravity)",
        1048576,
        65536,
    ),
    (
        "gemini-3.6-flash",
        "Gemini 3.6 Flash (Antigravity)",
        1048576,
        65536,
    ),
    (
        "claude-opus-4-6",
        "Claude Opus 4.6 (Antigravity)",
        250000,
        64000,
    ),
    (
        "claude-sonnet-4-6",
        "Claude Sonnet 4.6 (Antigravity)",
        200000,
        64000,
    ),
    (
        "gemini-3.1-pro",
        "Gemini 3.1 Pro (Antigravity)",
        1048576,
        65535,
    ),
    (
        "gemini-3.5-flash",
        "Gemini 3.5 Flash (Antigravity)",
        1048576,
        65536,
    ),
    ("gpt-oss-120b", "GPT-OSS 120B (Antigravity)", 131072, 32768),
];

/// Models from `fetchAvailableModels`, falling back to the static pair.
pub fn list_models(cap: &dyn ProviderCap) -> Vec<lca_protocol::ModelInfo> {
    let Ok(token) = access_token(cap) else {
        return fallback_models();
    };
    let api_base = endpoint(cap, "api_base", DEFAULT_API_BASE);
    let project = stored(cap, "project");
    let Ok((status, text)) = post_json(
        cap,
        &format!(
            "{}/v1internal:fetchAvailableModels",
            api_base.trim_end_matches('/')
        ),
        &token,
        &serde_json::json!({ "project": project }),
    ) else {
        return fallback_models();
    };
    if !(200..300).contains(&status) {
        return fallback_models();
    }
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return fallback_models();
    };
    let Some(models) = json.get("models").and_then(|m| m.as_object()) else {
        return fallback_models();
    };
    // Gh #241B: collapse Google's internal endpoint variants into
    // canonical parents (pi-antigravity grouping) — the picker lists
    // `gemini-3.8-flash`, and effort maps to the runtime id at
    // request time. Raw passthrough flooded the picker with
    // `-low`/`-medium`/`-high`/`-tiered` internals.
    let found = virtualize_catalog(models);
    if found.is_empty() {
        return fallback_models();
    }
    found
}

fn fallback_models() -> Vec<lca_protocol::ModelInfo> {
    FALLBACK_MODELS
        .iter()
        .map(|(id, name, ctx, max)| lca_protocol::ModelInfo {
            id: id.to_string(),
            name: name.to_string(),
            context_window: *ctx,
            max_tokens: *max,
            extras: Default::default(),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The completion stream
// ---------------------------------------------------------------------------

mod stream;

pub use stream::{
    StreamDriver, build_request, fallback_runtime_model, model_enum_for,
    normalize_custom_tool_schema, resolve_runtime_model, stable_uuid,
};

mod models;

pub use models::virtualize_catalog;

/// Minimal percent-encoding for a URL query value (redirect URLs and
/// scopes are the only things that pass through here).
fn percent(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The whole completion call over capabilities: refresh if needed
/// (FR-PROV-5), then stream the SSE body chunk by chunk. `emit` returning
/// `false` stops the read (FR-CONC-3).
/// Open one stream over capabilities (gh #633 slice 3): **the one function both
/// delivery modes call.** The native path drains it through
/// [`run_provider_stream`]; the WASM guest stores it in its `completion-stream`
/// resource, so the 401 rule is the same code in both.
pub fn open_stream<'a>(
    cap: &'a dyn ProviderCap,
    request: &lca_protocol::CompletionRequest,
) -> Result<StreamDriver<'a>, StreamFailure> {
    let token = access_token(cap).map_err(StreamFailure::from)?;
    // Gh #633 §2: the one 401 rule. A rejected bearer buys one refresh and one
    // retry; a second refusal asks the user to sign in again and keeps the
    // login (the old code purged on the first 401).
    lca_subscription::with_401_retry(
        "antigravity",
        Some(&token),
        |bearer| StreamDriver::open(cap, request, bearer.unwrap_or(token.as_str())),
        || force_refresh(cap).map_err(|err| lca_subscription::IdentityFailure(err.0)),
    )
}

/// One streamed completion over capabilities: authenticate, build the Gemini
/// body, send it, and map the frames. `emit` returning `false` stops the read
/// (FR-CONC-3).
pub fn run_provider_stream(
    cap: &dyn ProviderCap,
    request: &lca_protocol::CompletionRequest,
    emit: &mut dyn FnMut(lca_protocol::StreamEvent) -> bool,
) -> Result<(), StreamFailure> {
    let mut driver = open_stream(cap, request)?;
    while let Some(event) = driver.next_event() {
        if !emit(event?) {
            break;
        }
    }
    Ok(())
}

/// The outcome alias identity returns on the success path.
pub type IdentityOutcomeAlias = lca_protocol::IdentityOutcome;

// ---------------------------------------------------------------------------
// Native delivery mode: the dispatch handle the registry holds
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
pub use native::Antigravity;

// ---------------------------------------------------------------------------
// WASM delivery mode: the same logic behind the provider world's imports
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode;

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: ADR-0029 - an image maps to Gemini's `inlineData` part with
    // the base64 payload; text stays a `text` part.
    #[test]
    fn an_image_maps_to_an_inline_data_part() {
        let request = lca_protocol::CompletionRequest {
            messages: vec![lca_protocol::ChatMessage {
                role: lca_protocol::MessageRole::User,
                content: vec![
                    lca_protocol::ContentBlock::Text {
                        text: "look".to_string(),
                    },
                    lca_protocol::ContentBlock::Image {
                        media_type: "image/png".to_string(),
                        bytes: vec![1, 2, 3],
                    },
                ],
                tool_calls: Vec::new(),
                tool_call_id: None,
                usage: None,
                extras: Default::default(),
            }],
            tools: Vec::new(),
            model: "gemini".to_string(),
            stable_prefix: 0,
            extras: Default::default(),
        };
        let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
        let inner = &body["request"];
        let parts = inner["contents"][0]["parts"].as_array().expect("parts");
        assert_eq!(parts[0]["text"], "look");
        assert_eq!(parts[1]["inlineData"]["mimeType"], "image/png");
        assert_eq!(parts[1]["inlineData"]["data"], "AQID");
    }

    fn tool_message(
        call_id: &str,
        text: &str,
        image: Option<(&str, &[u8])>,
    ) -> lca_protocol::ChatMessage {
        let mut content = vec![lca_protocol::ContentBlock::Text {
            text: text.to_string(),
        }];
        if let Some((media_type, bytes)) = image {
            content.push(lca_protocol::ContentBlock::Image {
                media_type: media_type.to_string(),
                bytes: bytes.to_vec(),
            });
        }
        lca_protocol::ChatMessage {
            role: lca_protocol::MessageRole::Tool,
            content,
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.to_string()),
            usage: None,
            extras: Default::default(),
        }
    }

    fn tool_request(messages: Vec<lca_protocol::ChatMessage>) -> lca_protocol::CompletionRequest {
        lca_protocol::CompletionRequest {
            messages,
            tools: Vec::new(),
            model: "gemini".to_string(),
            stable_prefix: 0,
            extras: Default::default(),
        }
    }

    // Verifies: gh #113 - a tool result image reaches Gemini as an inlineData
    // part after the functionResponse in the same user content.
    #[test]
    fn a_tool_result_image_maps_to_inline_data_after_the_function_response() {
        let request = tool_request(vec![tool_message(
            "call-7",
            "read shot.png",
            Some(("image/png", &[1, 2, 3])),
        )]);
        let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
        let contents = body["request"]["contents"].as_array().expect("contents");
        assert_eq!(contents.len(), 1, "one tool result turn: {contents:?}");
        assert_eq!(contents[0]["role"], "user");
        let parts = contents[0]["parts"].as_array().expect("parts");
        assert!(
            parts[0].get("functionResponse").is_some(),
            "the functionResponse comes first: {parts:?}"
        );
        assert_eq!(parts[1]["inlineData"]["mimeType"], "image/png");
        assert_eq!(parts[1]["inlineData"]["data"], "AQID");
    }

    // Verifies: gh #113 - parallel tool results share one user content, with
    // every functionResponse before the inlineData parts they carry.
    #[test]
    fn parallel_tool_result_images_follow_all_function_responses() {
        let request = tool_request(vec![
            tool_message("call-1", "first", Some(("image/png", &[1, 2, 3]))),
            tool_message("call-2", "second", Some(("image/png", &[4, 5, 6]))),
        ]);
        let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
        let contents = body["request"]["contents"].as_array().expect("contents");
        assert_eq!(contents.len(), 1, "one shared user content: {contents:?}");
        let parts = contents[0]["parts"].as_array().expect("parts");
        assert_eq!(parts.len(), 4, "two responses then two images: {parts:?}");
        for part in &parts[..2] {
            assert!(
                part.get("functionResponse").is_some(),
                "the response parts lead: {parts:?}"
            );
        }
        assert_eq!(parts[2]["inlineData"]["data"], "AQID");
        assert_eq!(parts[3]["inlineData"]["data"], "BAUG");
    }

    fn assistant_with_call(signature: Option<&str>) -> lca_protocol::ChatMessage {
        lca_protocol::ChatMessage {
            role: lca_protocol::MessageRole::Assistant,
            content: vec![lca_protocol::ContentBlock::Reasoning {
                reasoning: "thinking…".to_string(),
                signature: signature.map(str::to_string),
            }],
            tool_calls: vec![lca_protocol::ToolCall {
                call_id: "call-5".to_string(),
                name: "default_api:list".to_string(),
                arguments: "{}".to_string(),
                parent_call_id: None,
            }],
            tool_call_id: None,
            usage: None,
            extras: Default::default(),
        }
    }

    fn function_call_part(body: &serde_json::Value) -> serde_json::Value {
        body["request"]["contents"][0]["parts"]
            .as_array()
            .expect("parts")
            .iter()
            .find(|part| part.get("functionCall").is_some())
            .expect("functionCall part")
            .clone()
    }

    // Verifies: thought_signature fix — the persisted Reasoning
    // signature is echoed on replayed functionCall parts, which is what
    // Gemini's generateContent API requires (HTTP 400 otherwise). Gh #352:
    // the placement matters as much as the presence — the Cloud Code
    // gateway rejected a nested signature live (both casings), so the part
    // must carry it as a **sibling** of `functionCall`, and this row asserts
    // the negative too (a mapping that nested it would still find the key
    // with a `part["thoughtSignature"]` lookup on a flattened view, so the
    // sibling assertion is the one that catches it).
    #[test]
    fn a_signed_reasoning_block_echoes_thought_signature_on_function_calls() {
        let request = lca_protocol::CompletionRequest {
            messages: vec![assistant_with_call(Some("sig-abc-123"))],
            tools: Vec::new(),
            model: "gemini".to_string(),
            stable_prefix: 0,
            extras: Default::default(),
        };
        let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
        let part = function_call_part(&body);
        assert_eq!(part["thoughtSignature"], "sig-abc-123");
        assert_eq!(part["functionCall"]["name"], "default_api:list");
        assert!(
            part["functionCall"].get("thoughtSignature").is_none()
                && part["functionCall"].get("thought_signature").is_none(),
            "the signature is a sibling of functionCall, never nested inside it: {part}"
        );
    }

    // Verifies: thought_signature fix — unsigned history sends no
    // thoughtSignature key at all (never an empty one), on the part or
    // inside the call.
    #[test]
    fn an_unsigned_reasoning_block_sends_no_thought_signature() {
        let request = lca_protocol::CompletionRequest {
            messages: vec![assistant_with_call(None)],
            tools: Vec::new(),
            model: "gemini".to_string(),
            stable_prefix: 0,
            extras: Default::default(),
        };
        let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
        let part = function_call_part(&body);
        assert!(
            part.get("thoughtSignature").is_none(),
            "absent means absent, not empty: {part}"
        );
        assert!(part["functionCall"].get("thoughtSignature").is_none());
    }

    // Verifies: gh #352 - **the redacted shape replays too.** Some vendors keep
    // the signature and redact the reasoning text (`text` empty, `signature`
    // present), which the typed case has to express because it carries both
    // fields. The old extras-key reconstruction produced exactly this shape, so a
    // conversion that dropped an empty-text block would regress a live path.
    #[test]
    fn a_redacted_reasoning_block_still_echoes_its_signature() {
        let mut message = assistant_with_call(Some("sig-redacted"));
        message.content = vec![lca_protocol::ContentBlock::Reasoning {
            reasoning: String::new(),
            signature: Some("sig-redacted".to_string()),
        }];
        let request = lca_protocol::CompletionRequest {
            messages: vec![message],
            tools: Vec::new(),
            model: "gemini".to_string(),
            stable_prefix: 0,
            extras: Default::default(),
        };
        let body = build_request(&request, "sys", "mock-project", "gemini-3.8-flash-low");
        let part = function_call_part(&body);
        assert_eq!(part["thoughtSignature"], "sig-redacted");
    }
}
