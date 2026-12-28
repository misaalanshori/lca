//! Moonshot Kimi models via the Kimi Code subscription (gh #187):
//! the RFC 8628 device flow, the token triple with its retrying
//! refresh, chat completions on the shared OpenAI wire kit. pi's
//! `packages/ai/src/auth/oauth/kimi-coding.ts` is the port source.

use lca_protocol::{CompletionRequest, OauthCap, ProviderCap, StreamEvent, Usage};
use lca_subscription::{
    AttemptFailure, Credentials, IdentityFailure, RefreshClaim, device_code_url, poll_device_code,
    post_form_accept, purge_if_unchanged, refresh_once, refresh_rejection_ends_the_login,
    request_device_code,
};
use lca_wire_openai::StreamFailure;

/// pi's public client id (ships in every copy, like pi's own).
pub const CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";
/// pi's default OAuth host (`oauth_host` overrides).
pub const OAUTH_HOST_DEFAULT: &str = "https://auth.kimi.com";
/// The inference base default (`api_base` overrides).
pub const API_BASE_DEFAULT: &str = "https://api.kimi.com/coding/v1";
/// The chat path default.
pub const CHAT_PATH: &str = "/chat/completions";
/// pi's refresh retries on rate limits and 5xx.
const REFRESH_MAX_RETRIES: u32 = 3;

/// The grants the manifest declares (the identity host, the API host,
/// this provider's own credential namespace — no loopback flow, so no
/// `oauth` section).
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used)] // the extension's own literal manifest patterns are valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        net: vec![
            lca_permissions::parse_net_pattern("auth.kimi.com").expect("auth.kimi.com parses"),
            lca_permissions::parse_net_pattern("api.kimi.com").expect("api.kimi.com parses"),
        ],
        credentials: true,
        ..Default::default()
    }
}

pub(crate) fn stored(cap: &dyn ProviderCap, key: &str) -> String {
    cap.credentials_get(key).unwrap_or_default()
}

pub(crate) fn endpoint(cap: &dyn ProviderCap, key: &str, default: &str) -> String {
    let value = stored(cap, key);
    if value.is_empty() {
        default.to_string()
    } else {
        value
    }
}

/// The manifest next to this source, so tests pin the file the
/// installer reads to the grants the native form carries.
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The OAuth host: pi honors `KIMI_CODE_OAUTH_HOST`/`KIMI_OAUTH_HOST`;
/// the stored override plays that role here (native env reads stay
/// out of the sandbox).
fn oauth_host(cap: &dyn ProviderCap) -> String {
    endpoint(cap, "oauth_host", OAUTH_HOST_DEFAULT)
        .trim_end_matches('/')
        .to_string()
}

/// The login options: none — Kimi signs in through its identity flow
/// directly (the TUI routes a provider with no options to it, and a
/// check never launches a flow from an empty set).
pub fn login_options() -> Vec<lca_protocol::LoginOption> {
    Vec::new()
}

/// `login`: pi's `loginKimiCoding` — the device authorization, the
/// complete page with its code, the poll to the token triple.
pub fn run_login(
    cap: &dyn ProviderCap,
    oauth: &dyn OauthCap,
) -> Result<lca_protocol::IdentityOutcome, IdentityFailure> {
    let host = oauth_host(cap);
    let auth_url = format!("{host}/api/oauth/device_authorization");
    let authorization = request_device_code(cap, &auth_url, CLIENT_ID, None)?;
    let _ = oauth.oauth_open(&device_code_url(&authorization));
    let token_url = format!("{host}/api/oauth/token");
    let pairs = [
        ("client_id", CLIENT_ID),
        ("device_code", authorization.device_code.as_str()),
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
    ];
    let json = poll_device_code(cap, &authorization, &token_url, &pairs)?;
    store_tokens(cap, &json, "poll", None)?;
    Ok(lca_protocol::IdentityOutcome::Ok)
}

/// `logout`: clear the namespace (refresh tokens die server-side on
/// their own schedule; the site revokes).
pub fn run_logout(cap: &dyn ProviderCap) -> lca_protocol::IdentityOutcome {
    Credentials::clear(cap);
    lca_protocol::IdentityOutcome::Ok
}

/// Persist one token reply (pi's `parseTokenResponse`) as one record (gh #633
/// §1): the access token and an expiry are required, the refresh token is
/// **inherited** when the reply omits it.
///
/// RFC 6749 §6 says a refresh reply MAY carry a new refresh token and, when it
/// does, the old one is spent. It also says the old one stays valid when no new
/// one is issued - which is the case this function used to treat as a failure.
/// That failure was "kimi logs itself out": the code retried the *spent* token
/// three times, collected `400 invalid_grant`, and purged the login.
fn store_tokens(
    cap: &dyn ProviderCap,
    json: &serde_json::Value,
    operation: &str,
    previous: Option<&Credentials>,
) -> Result<Credentials, IdentityFailure> {
    let access = json
        .get("access_token")
        .and_then(|value| value.as_str())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            IdentityFailure(format!(
                "kimi Code token {operation} response missing fields"
            ))
        })?;
    let rotated = json
        .get("refresh_token")
        .and_then(|value| value.as_str())
        .filter(|token| !token.is_empty())
        .map(str::to_string);
    let refresh = rotated.or_else(|| previous.and_then(|stored| stored.refresh.clone()));
    let Some(refresh) = refresh else {
        return Err(IdentityFailure(format!(
            "kimi Code token {operation} response missing fields"
        )));
    };
    let expires_in = json
        .get("expires_in")
        .and_then(|value| value.as_u64())
        .filter(|expires| *expires > 0)
        .ok_or_else(|| {
            IdentityFailure(format!(
                "kimi Code token {operation} response missing fields"
            ))
        })?;
    let next = Credentials {
        kind: lca_subscription::CredentialKind::OAuth,
        access: access.to_string(),
        refresh: Some(refresh),
        expires_at: now_epoch() + expires_in,
    };
    next.store(cap)
        .map_err(|err| IdentityFailure(err.to_string()))?;
    Ok(next)
}

/// The refresh (pi's `refreshToken`): 429/5xx retry with backoff, a
/// 401/403/`invalid_grant` kills the credential with the re-login
/// error, anything else fails loudly and keeps the login.
fn refresh_tokens(
    cap: &dyn ProviderCap,
    stored: &Credentials,
    claim: &RefreshClaim<'_>,
) -> Result<String, IdentityFailure> {
    let Some(refresh) = stored.refresh.clone() else {
        return Err(IdentityFailure(
            "the stored kimi login is expired and has no refresh token; run /login kimi-coding"
                .to_string(),
        ));
    };
    let url = format!("{}/api/oauth/token", oauth_host(cap));
    let mut last_error = String::new();
    for attempt in 0..=REFRESH_MAX_RETRIES {
        claim.renew();
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_secs(1 << (attempt - 1)));
        }
        let pairs = [
            ("client_id", CLIENT_ID),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
        ];
        // The refresh endpoint speaks form, like the device endpoints.
        let (status, text) = match post_form_accept(cap, &url, &pairs, "application/json") {
            Ok(reply) => reply,
            Err(err) => {
                last_error = err.0;
                continue;
            }
        };
        let json: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        if (200..300).contains(&status) {
            // Gh #633: a reply without a rotated refresh token keeps the one
            // that is still valid, rather than failing into the retry loop.
            return match store_tokens(cap, &json, "refresh", Some(stored)) {
                Ok(next) => Ok(next.access),
                Err(err) => Err(err),
            };
        }
        // Gh #633 §1: one verdict for every refreshable provider. A 401/403 or
        // RFC 6749's `400 invalid_grant` ends the login; a transient failure
        // (this one retries 429/5xx above, then reports) does not.
        if refresh_rejection_ends_the_login(status, &text) {
            if let Some(access) = purge_if_unchanged(cap, &refresh)? {
                return Ok(access);
            }
            return Err(IdentityFailure(
                "kimi Code token refresh unauthorized; run /login kimi-coding".to_string(),
            ));
        }
        if (status == 429 || status >= 500) && attempt < REFRESH_MAX_RETRIES {
            last_error = format!("kimi Code token refresh failed with status {status}");
            continue;
        }
        return Err(IdentityFailure(format!(
            "kimi Code token refresh failed with status {status}"
        )));
    }
    Err(IdentityFailure(if last_error.is_empty() {
        "kimi Code token refresh failed".to_string()
    } else {
        last_error
    }))
}

fn no_login() -> IdentityFailure {
    IdentityFailure("no kimi-coding login yet; run /login kimi-coding".to_string())
}

/// One refresh per credential at a time (gh #633 §1, gh #650): the second
/// concurrent caller for the same login awaits the first's result instead of
/// replaying a consumed token, while two different logins in one process never
/// share a flight.
fn refresh_flight(cap: &dyn ProviderCap, force: bool) -> Result<String, IdentityFailure> {
    let current = Credentials::load(cap).ok_or_else(no_login)?;
    refresh_once(cap, "kimi-coding", &current, force, |stored, claim| {
        refresh_tokens(cap, stored, claim)
    })
}

/// The access token, refreshed first when it is within the skew window of its
/// expiry and a refresh token exists.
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

/// Seconds since the Unix epoch.
fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// `usage`: the credential-validity probe — a live token is `Ok` with
/// empty counts (no quota endpoint exists).
pub fn run_usage(cap: &dyn ProviderCap) -> Result<Usage, IdentityFailure> {
    access_token(cap)?;
    Ok(Usage {
        input: 0,
        output: 0,
        cache_read: 0,
        cache_write: 0,
        cache_write_1h: 0,
        cost: 0.0,
        cost_input: 0.0,
        cost_cache_read: 0.0,
        cost_cache_write: 0.0,
        extras: Default::default(),
    })
}

/// The wire parts of one call (URL, headers, body): the native driver
/// and the WASM guest share it, so the two deliveries send
/// byte-identical requests.
pub type RequestParts = (String, Vec<(String, String)>, Vec<u8>);

/// Build one chat call: the token bearer over the Kimi coding base.
pub fn build_request(
    cap: &dyn ProviderCap,
    request: &CompletionRequest,
    token: &str,
) -> Result<RequestParts, StreamFailure> {
    let key = token;
    let model = if request.model.is_empty() {
        return Err(StreamFailure {
            message: "this provider has no model selected; run /model to pick one".to_string(),
            class: "invalid",
            retryable: false,
        });
    } else {
        request.model.clone()
    };
    let mut body = serde_json::json!({
        "model": model,
        "messages": lca_wire_openai::to_wire(&request.messages),
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if let Some(budget) = request
        .extras
        .get("max-tokens")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|budget| *budget > 0)
    {
        body["max_tokens"] = serde_json::json!(budget);
    }
    let tools = lca_wire_openai::tools_wire(&request.tools);
    if !tools.is_empty() {
        body["tools"] = serde_json::Value::Array(tools);
    }
    let body_bytes = serde_json::to_vec(&body).map_err(|err| StreamFailure {
        message: format!("cannot build request: {err}"),
        class: "invalid",
        retryable: false,
    })?;
    let base = endpoint(cap, "api_base", API_BASE_DEFAULT);
    let url = format!("{}{CHAT_PATH}", base.trim_end_matches('/'));
    Ok((
        url,
        vec![
            ("content-type".to_string(), "application/json".to_string()),
            ("authorization".to_string(), format!("Bearer {key}")),
        ],
        body_bytes,
    ))
}

/// One streamed completion over capabilities. `emit` returning `false`
/// stops the read (FR-CONC-3).
/// Open one stream over capabilities (gh #633 slice 3): **the one function both
/// delivery modes call.** The native path drains it through
/// [`run_provider_stream`]; the WASM guest stores it in its `completion-stream`
/// resource, so the 401 rule below is the same code in both.
pub fn open_stream<'a>(
    cap: &'a dyn ProviderCap,
    request: &CompletionRequest,
) -> Result<lca_subscription::ChatDriver<'a>, StreamFailure> {
    let token = access_token(cap).map_err(StreamFailure::from)?;
    // Gh #633 §2: the one 401 rule. A rejected bearer buys one refresh and one
    // retry; a second refusal asks the user to sign in again and keeps the
    // login. The rule lives in `lca-subscription`, not in this provider.
    lca_subscription::with_401_retry(
        "kimi-coding",
        Some(&token),
        |bearer| {
            // A request that cannot be built is not a server answer: report it
            // without a status, so the rule does not mistake it for a 401.
            let (url, headers, body_bytes) =
                build_request(cap, request, bearer.unwrap_or_default())
                    .map_err(AttemptFailure::transport)?;
            let refs: Vec<(&str, &str)> = headers
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            lca_subscription::ChatDriver::open(cap, &url, &refs, &body_bytes)
        },
        || force_refresh(cap),
    )
}

/// One streamed completion over capabilities: authenticate, build the chat body on
/// the shared kit, send it, and map the SSE frames. `emit` returning `false` stops
/// the read (FR-CONC-3).
pub fn run_provider_stream(
    cap: &dyn ProviderCap,
    request: &CompletionRequest,
    emit: &mut dyn FnMut(StreamEvent) -> bool,
) -> Result<(), StreamFailure> {
    let mut driver = open_stream(cap, request)?;
    while let Some(event) = driver.next_event() {
        if !emit(event?) {
            break;
        }
    }
    Ok(())
}

/// The static table (the issue's rows): the vendor publishes no
/// windows for these ids, so both read unknown (0 — never compacts)
/// until livedata says otherwise.
pub fn list_models(_cap: &dyn ProviderCap) -> Vec<lca_protocol::ModelInfo> {
    vec![
        lca_protocol::ModelInfo {
            id: "kimi-k2-coding".to_string(),
            name: "Kimi K2 Coding".to_string(),
            context_window: 0,
            max_tokens: 0,
            extras: Default::default(),
        },
        lca_protocol::ModelInfo {
            id: "kimi-latest".to_string(),
            name: "Kimi Latest".to_string(),
            context_window: 0,
            max_tokens: 0,
            extras: Default::default(),
        },
    ]
}

/// The outcome alias identity returns on the success path.
pub type IdentityOutcomeAlias = lca_protocol::IdentityOutcome;

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
pub use native::KimiCoding;

#[cfg(target_arch = "wasm32")]
mod wasm_mode;
