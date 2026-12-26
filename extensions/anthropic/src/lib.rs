//! Anthropic Claude via the Messages API (gh #183): API-key and
//! Claude Pro/Max subscription login, `POST /v1/messages` streaming on
//! the shared wire kit, a static model table. The OAuth shapes (browser
//! loopback + copy-code paste, JSON token exchange) are pi's
//! `packages/ai/src/auth/oauth/anthropic.ts`; the request shapes are
//! pi's `anthropic-messages.ts` where they map. The flow lives here,
//! not in the subscription kit: the JSON exchange, the missing account
//! lookup, and the copy-code redirect fit neither `run_login` nor the
//! form-speaking gateways (the Antigravity precedent for non-standard
//! OAuth). Shared primitives (`pkce_pair`, `post_json`) come from the kit.

use lca_protocol::{
    CompletionRequest, ContentBlock, IdentityOutcome, LoginAnswer, LoginOption, MessageRole,
    OauthCap, ProviderCap, ResponseGuard, StreamEvent, Usage,
};
use lca_subscription::{
    AttemptFailure, Credentials, IdentityFailure, percent_encode, pkce_pair, post_json,
    refresh_rejection_ends_the_login, single_flight, with_401_retry,
};

/// pi's public OAuth client id (its source carries it base64-encoded;
/// decoded here once: it is a public client, not a secret, and ships
/// in every copy like pi's own — the Antigravity precedent).
pub const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
/// pi's `AUTHORIZE_URL`.
pub const AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
/// pi's `TOKEN_URL` (the token exchange lives on `platform`, not `claude.ai`).
pub const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
/// pi's `COPY_CODE_REDIRECT_URI`: the page that shows the pasted code.
pub const COPY_CODE_REDIRECT_URI: &str = "https://platform.claude.com/oauth/code/callback";
/// pi's `SCOPES` verbatim.
pub const SCOPE: &str = "org:create_api_key user:profile user:inference \
    user:sessions:claude_code user:mcp_servers user:file_upload";
/// The inference base default (`api_base` overrides).
pub const API_BASE_DEFAULT: &str = "https://api.anthropic.com";
/// The Messages path default.
pub const MESSAGES_PATH: &str = "/v1/messages";
/// The API version header every request carries (the issue's shape).
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// The adaptive-thinking prefix-binding beta (gh #732): sends the
/// `drop_block` rule that lets a compaction rewrite history without a 400.
pub const THINKING_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";
/// pi's OAuth-identity betas: a subscription token must prove it is
/// Claude Code talking, or the gateway refuses the call.
pub const OAUTH_BETAS: &str = "claude-code-20250219,oauth-2025-04-20";

/// The login choices (`/login anthropic` offers all three; headless
/// `lca auth login` runs the browser flow, pi's default).
pub const CHOICE_API_KEY: &str = "api-key";
/// The browser loopback flow.
pub const CHOICE_SUBSCRIPTION: &str = "subscription";
/// The headless copy-code flow (paste what the platform page shows).
pub const CHOICE_COPY_CODE: &str = "subscription-copy-code";

/// The kit's failure shape, re-exported so both drivers name one
/// type (the consistency gate forbids a second `StreamFailure`).
pub use lca_wire_anthropic::StreamFailure;

/// An identity failure as a stream failure (the orphan rule keeps
/// the `From` impl out of reach: both types are foreign here).
fn identity_failure(err: IdentityFailure) -> StreamFailure {
    StreamFailure {
        message: err.0,
        class: "invalid",
        retryable: false,
    }
}

/// The grants the manifest declares (the inference host, both OAuth
/// hosts, the loopback flow, this provider's own credential namespace).
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used)] // the extension's own literal manifest patterns are valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        net: vec![
            lca_permissions::parse_net_pattern("api.anthropic.com")
                .expect("api.anthropic.com parses"),
            lca_permissions::parse_net_pattern("claude.ai").expect("claude.ai parses"),
            lca_permissions::parse_net_pattern("platform.claude.com")
                .expect("platform.claude.com parses"),
        ],
        oauth: Some(lca_permissions::OAuthSettings {
            redirect_path: "/callback".to_string(),
            timeout_seconds: 300,
        }),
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

/// The login options: an API key, or the Claude subscription through
/// the browser or the copy-code paste (pi offers the same choice).
pub fn login_options() -> Vec<LoginOption> {
    login_options_built(None)
}

/// [`login_options`] with provenance from the live credential store (gh #398
/// gap 4): used by the provider world's dispatch, where the capability handle
/// is available.
pub fn login_options_for(cap: &dyn ProviderCap) -> Vec<LoginOption> {
    login_options_built(Some(cap))
}

fn login_options_built(cap: Option<&dyn ProviderCap>) -> Vec<LoginOption> {
    // Gh #398 gap 4: the effective credential kind follows `access_token`'s
    // own order: a stored API-key record, then the native environment key,
    // then an OAuth record, then the legacy bare key.
    let record = cap.and_then(Credentials::load);
    let (kind, env_var) = if record.as_ref().is_some_and(Credentials::is_api_key) {
        (Some("api-key"), None)
    } else {
        #[cfg(not(target_arch = "wasm32"))]
        let native_env = std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty());
        #[cfg(target_arch = "wasm32")]
        let native_env: Option<String> = None;
        if let Some(_key) = native_env {
            (Some("api-key"), Some("ANTHROPIC_API_KEY"))
        } else if record.is_some() {
            (Some("oauth"), None)
        } else if cap.is_some_and(|cap| !stored(cap, "api_key").trim().is_empty()) {
            (Some("api-key"), None)
        } else {
            (None, None)
        }
    };
    let with_state = |mut option: LoginOption| {
        if kind == Some(option.kind.as_str()) {
            option = match env_var {
                Some(var) => option.with_credential_env(var),
                None => option.with_credential_configured(),
            };
        } else {
            option = option.with_credential_not_configured();
        }
        option
    };
    vec![
        with_state(LoginOption {
            id: CHOICE_API_KEY.to_string(),
            name: "API key".to_string(),
            kind: "api-key".to_string(),
            host: "api.anthropic.com".to_string(),
            fields: vec!["api-key".to_string()],
            extras: Default::default(),
        }),
        with_state(LoginOption {
            id: CHOICE_SUBSCRIPTION.to_string(),
            name: "Claude subscription (browser)".to_string(),
            kind: "oauth".to_string(),
            host: "claude.ai".to_string(),
            fields: Vec::new(),
            extras: Default::default(),
        }),
        with_state(LoginOption {
            id: CHOICE_COPY_CODE.to_string(),
            name: "Claude subscription (copy code)".to_string(),
            kind: "oauth".to_string(),
            host: "platform.claude.com".to_string(),
            fields: Vec::new(),
            extras: Default::default(),
        }),
    ]
}

/// Consume one login answer: store the API key, or run the chosen
/// subscription flow (the Waiting modal shows the authorization URL
/// and the paste fallback delivers the callback, like every OAuth
/// provider).
pub fn login_submit(
    cap: &dyn ProviderCap,
    oauth: &dyn OauthCap,
    answer: &LoginAnswer,
) -> Result<Vec<(String, String)>, String> {
    match answer.choice.as_str() {
        CHOICE_API_KEY => {
            let key = answer.value("api-key").unwrap_or("").trim().to_string();
            if key.is_empty() {
                return Err("no API key entered".to_string());
            }
            // Gh #633 §2: the key is a **record of its own kind**, in the same
            // one-credential slot an OAuth login writes. Storing it beside the
            // record was the shadowing defect: whichever key `access_token`
            // happened to check first won, so an API-key login could shadow a
            // later subscription login (and the reverse left a stale record
            // behind that `run_usage` still believed in).
            Credentials::api_key(key)
                .store(cap)
                .map_err(|err| format!("cannot store the key: {err}"))?;
            // The pre-record slot, if this store still has one: it is now a
            // second answer to "which credential is this".
            let _ = cap.credentials_delete("api_key");
            // Gh #732: a new sign-in gets the account's own model list.
            models::forget_stored(cap);
            Ok(Vec::new())
        }
        CHOICE_COPY_CODE => run_copy_code_login(cap, oauth)
            .map(|()| Vec::new())
            .map_err(|err| err.0),
        CHOICE_SUBSCRIPTION => run_browser_login(cap, oauth)
            .map(|()| Vec::new())
            .map_err(|err| err.0),
        other => Err(format!("unknown anthropic login choice `{other}`")),
    }
}

/// `login`: the browser loopback flow, pi's default method.
pub fn run_login(
    cap: &dyn ProviderCap,
    oauth: &dyn OauthCap,
) -> Result<IdentityOutcome, IdentityFailure> {
    run_browser_login(cap, oauth).map(|()| IdentityOutcome::Ok)
}

/// `logout`: clear the namespace (pi exposes no revoke for Claude
/// subscription tokens; the Codex precedent).
pub fn run_logout(cap: &dyn ProviderCap) -> IdentityOutcome {
    Credentials::clear(cap);
    let _ = cap.credentials_delete("api_key");
    // Gh #732: the cached model list belongs to the account that just left.
    models::forget_stored(cap);
    IdentityOutcome::Ok
}

/// `usage`: the credential-validity probe these gateways get — no
/// quota endpoint exists, so a live token is `Ok` with empty counts
/// and anything else is the re-login error.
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

/// The browser loopback flow (pi's `loginAnthropic`): PKCE, the
/// authorize URL with pi's `code=true` flag, the loopback-or-paste
/// wait, then the JSON exchange.
fn run_browser_login(cap: &dyn ProviderCap, oauth: &dyn OauthCap) -> Result<(), IdentityFailure> {
    let (verifier, challenge) = pkce_pair()?;
    // Anthropic's sign-in expects the verifier here. Do not copy this elsewhere (#761).
    let state = verifier.clone();
    let (redirect, flow) = oauth
        .oauth_begin("/callback", &state)
        .map_err(|err| IdentityFailure(format!("cannot start the loopback flow: {err}")))?;
    let url = authorize_url(
        &endpoint(cap, "auth_endpoint", AUTHORIZE_URL),
        &redirect,
        &challenge,
        &state,
    );
    let _ = oauth.oauth_open(&url);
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
    if get("state") != state {
        return Err(IdentityFailure(
            "OAuth state mismatch; the callback did not come from this flow".to_string(),
        ));
    }
    let code = get("code");
    if code.is_empty() {
        return Err(IdentityFailure(
            "the authorization server returned no code".to_string(),
        ));
    }
    exchange_code(cap, &code, &state, &verifier, &redirect)
}

/// The copy-code flow (pi's `loginAnthropicCopyCode`): the platform
/// page shows `code#state`, the user pastes it, the host delivers the
/// two pairs, and the exchange names the copy-code redirect.
fn run_copy_code_login(cap: &dyn ProviderCap, oauth: &dyn OauthCap) -> Result<(), IdentityFailure> {
    let (verifier, challenge) = pkce_pair()?;
    // Anthropic's sign-in expects the verifier here. Do not copy this elsewhere (#761).
    let state = verifier.clone();
    // No loopback listener would ever fire (the redirect lands on
    // pi's platform page, not here), but the flow handle is the seam
    // the paste fallback delivers through — the browser method's own
    // shape, minus the bind anyone waits on.
    let (_, flow) = oauth
        .oauth_begin("/callback", &state)
        .map_err(|err| IdentityFailure(format!("cannot start the login flow: {err}")))?;
    let url = authorize_url(
        &endpoint(cap, "auth_endpoint", AUTHORIZE_URL),
        COPY_CODE_REDIRECT_URI,
        &challenge,
        &state,
    );
    let _ = oauth.oauth_open(&url);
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
    let pasted_state = get("state");
    if !pasted_state.is_empty() && pasted_state != state {
        return Err(IdentityFailure("OAuth state mismatch".to_string()));
    }
    let code = get("code");
    if code.is_empty() {
        return Err(IdentityFailure(
            "no code pasted; copy what the Anthropic page shows".to_string(),
        ));
    }
    exchange_code(
        cap,
        &code,
        if pasted_state.is_empty() {
            &state
        } else {
            &pasted_state
        },
        &verifier,
        COPY_CODE_REDIRECT_URI,
    )
}

/// One authorize URL (pi's params, in pi's order): `code=true` first,
/// then the standard PKCE set.
fn authorize_url(base: &str, redirect_uri: &str, challenge: &str, state: &str) -> String {
    format!(
        "{}?code=true&client_id={}&response_type=code&redirect_uri={}&scope={}&code_challenge={}&\
         code_challenge_method=S256&state={}",
        base,
        percent_encode(CLIENT_ID),
        percent_encode(redirect_uri),
        percent_encode(SCOPE),
        percent_encode(challenge),
        percent_encode(state),
    )
}

/// The JSON code exchange (pi's `exchangeAuthorizationCode`): form
/// would 400 here — the token endpoint speaks JSON only.
fn exchange_code(
    cap: &dyn ProviderCap,
    code: &str,
    state: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<(), IdentityFailure> {
    let url = endpoint(cap, "token_endpoint", TOKEN_URL);
    let (status, text) = post_json(
        cap,
        &url,
        &serde_json::json!({
            "grant_type": "authorization_code",
            "client_id": CLIENT_ID,
            "code": code,
            "state": state,
            "redirect_uri": redirect_uri,
            "code_verifier": verifier,
        }),
    )?;
    if !(200..300).contains(&status) {
        return Err(IdentityFailure(format!(
            "token exchange failed: {}",
            error_line(&text)
        )));
    }
    store_tokens(cap, &text, None).map(|_| ())
}

/// The JSON refresh (pi's `refreshAnthropicToken`), under the one verdict and
/// the one flight every refreshable provider uses (gh #633 §1/§2).
///
/// The rejection rule is the shared one, and it matters most here: this used to
/// delete the refresh token on **any** non-2xx, so a transient `503` or `429`
/// from the token endpoint logged the user out.
fn refresh_tokens(cap: &dyn ProviderCap, stored: &Credentials) -> Result<String, IdentityFailure> {
    let Some(refresh) = stored.refresh.clone() else {
        return Err(IdentityFailure(
            "the stored login is expired and there is no refresh token; run /login anthropic"
                .to_string(),
        ));
    };
    let url = endpoint(cap, "token_endpoint", TOKEN_URL);
    let (status, text) = post_json(
        cap,
        &url,
        &serde_json::json!({
            "grant_type": "refresh_token",
            "client_id": CLIENT_ID,
            "refresh_token": refresh,
        }),
    )?;
    if !(200..300).contains(&status) {
        if refresh_rejection_ends_the_login(status, &text) {
            Credentials::clear(cap);
            return Err(IdentityFailure(format!(
                "token refresh failed; run /login anthropic ({})",
                error_line(&text)
            )));
        }
        return Err(IdentityFailure(format!(
            "token refresh failed with status {status}; the login is kept ({})",
            error_line(&text)
        )));
    }
    store_tokens(cap, &text, Some(stored))
}

/// Persist one token reply (both exchange and refresh answer the same shape):
/// one record, written once (gh #633 §1). pi keeps no account: the tokens are
/// opaque, so neither do we.
fn store_tokens(
    cap: &dyn ProviderCap,
    text: &str,
    previous: Option<&Credentials>,
) -> Result<String, IdentityFailure> {
    let json: serde_json::Value =
        serde_json::from_str(text).map_err(|err| IdentityFailure(format!("token reply: {err}")))?;
    let access = json
        .get("access_token")
        .and_then(|value| value.as_str())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| IdentityFailure("no access token in the reply".to_string()))?
        .to_string();
    // RFC 6749 §6: a refresh reply may omit the refresh token, and then the
    // stored one is still the only valid one. A login reply must carry one.
    let refresh = json
        .get("refresh_token")
        .and_then(|value| value.as_str())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .or_else(|| previous.and_then(|stored| stored.refresh.clone()));
    let Some(refresh) = refresh else {
        return Err(IdentityFailure(
            "no refresh token in the reply; re-run login and allow offline access".to_string(),
        ));
    };
    let expires_in = json
        .get("expires_in")
        .and_then(|value| value.as_u64())
        .unwrap_or(3600);
    let next = Credentials {
        kind: lca_subscription::CredentialKind::OAuth,
        access: access.clone(),
        refresh: Some(refresh),
        expires_at: now_epoch() + expires_in,
    };
    next.store(cap)
        .map_err(|err| IdentityFailure(err.to_string()))?;
    // A stored API key used to shadow the subscription forever: `/login` after
    // an API-key login appeared to do nothing, because `access_token` reads the
    // key first. Landing a subscription login retires the key (gh #633).
    let _ = cap.credentials_delete("api_key");
    // Gh #732: fresh sign-in, fresh account model list. A refresh keeps it.
    if previous.is_none() {
        models::forget_stored(cap);
    }
    Ok(access)
}

/// The remedy sentence for a refused **API key** (gh #633 §2).
///
/// A key cannot be refreshed, so a `401` is the whole story: it is wrong or
/// revoked. It used to surface as the provider's own `HTTP 401` with no way
/// forward - and with a stale subscription record sitting beside it that
/// `access_token` never consulted, `/login` was the fix nobody named. The record
/// is one credential now, so the sentence can be exact. The environment variable
/// is named too, because it wins over a stored login and would otherwise make
/// `/login` look broken.
fn key_refused(failure: StreamFailure) -> StreamFailure {
    if failure.class != "auth" {
        return failure;
    }
    StreamFailure {
        message: format!(
            "{} The Anthropic API key was refused: run /login anthropic to store a new key or \
             sign in with your subscription. If ANTHROPIC_API_KEY is set it is used ahead of a \
             stored login, so check that value too.",
            failure.message
        ),
        class: failure.class,
        retryable: failure.retryable,
    }
}

/// Seconds since the Unix epoch (bounds, labels, expiries).
fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// One error line out of a JSON failure body: Anthropic nests it
/// (`{"type":"error","error":{"message":...}}`), so the nested message
/// wins, then the flat OAuth shapes, then truncated raw text.
fn error_line(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|json| {
            json.get("error")
                .and_then(|error| {
                    error
                        .get("message")
                        .and_then(|message| message.as_str())
                        .or_else(|| error.as_str())
                })
                .or_else(|| {
                    json.get("error_description")
                        .or_else(|| json.get("message"))
                        .and_then(|value| value.as_str())
                })
                .map(str::to_string)
        })
        .unwrap_or_else(|| text.trim().chars().take(200).collect())
}

fn no_login() -> IdentityFailure {
    IdentityFailure("no anthropic login yet; run /login anthropic".to_string())
}

/// One refresh per credential at a time (gh #633 §1, gh #650): concurrent
/// callers for the same login share the winner's result instead of replaying a
/// consumed refresh token, while two different logins in one process never
/// share a flight.
fn refresh_flight(cap: &dyn ProviderCap, force: bool) -> Result<String, IdentityFailure> {
    let current = Credentials::load(cap).ok_or_else(no_login)?;
    single_flight("anthropic", &current, || {
        let stored = Credentials::load(cap).ok_or_else(no_login)?;
        if !force && stored.is_fresh() {
            return Ok(stored.access);
        }
        refresh_tokens(cap, &stored)
    })
}

/// The credential for one call: a stored or environment API key wins (plain
/// billing, no OAuth headers); otherwise the subscription token, refreshed
/// first when it is within a minute of expiry.
///
/// Native only reads the environment — the sandbox must not see the host's (the
/// openai-compatible precedent; the `[capabilities.env]` grant waits on #170).
fn access_token(cap: &dyn ProviderCap) -> Result<(String, bool), IdentityFailure> {
    // Gh #633 §2: **one credential record, and its kind is the answer.** A record
    // that says `api_key` is sent as the bearer and never refreshed; one that says
    // `oauth` goes through the refresh path. This replaced a stored-key read that
    // ran first, which is what let an API key shadow a later subscription login
    // forever (`/login` appeared to do nothing) and left the record to be
    // refreshed under a key's name.
    let record = Credentials::load(cap);
    if let Some(record) = &record
        && record.is_api_key()
    {
        return Ok((record.access.clone(), false));
    }
    // The environment key is this provider's documented order of precedence
    // (native only: the sandbox must not see the host's - the openai-compatible
    // precedent, and the `[capabilities.env]` grant waits on #170).
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(key) = std::env::var("ANTHROPIC_API_KEY")
        && !key.trim().is_empty()
    {
        return Ok((key.trim().to_string(), false));
    }
    if let Some(record) = record {
        return if record.is_fresh() {
            Ok((record.access, true))
        } else {
            refresh_flight(cap, false).map(|token| (token, true))
        };
    }
    // A store written before the record: the bare `api_key` drawer key.
    let key = stored(cap, "api_key");
    if !key.is_empty() {
        return Ok((key, false));
    }
    Err(no_login())
}

/// Refresh even though the store believes the token is fresh: the server
/// rejected it (gh #633 §2).
fn force_refresh(cap: &dyn ProviderCap) -> Result<String, IdentityFailure> {
    refresh_flight(cap, true)
}

/// The request headers: the key (an API key or the subscription access
/// token — pi sends both as `x-api-key`), the version, the OAuth-identity
/// pair on a subscription token, and the adaptive-thinking binding beta when
/// the body uses adaptive thinking (gh #732). Neither old beta is sent.
fn headers(token: &str, oauth: bool, adaptive: bool) -> Vec<(String, String)> {
    let mut betas = Vec::new();
    if oauth {
        betas.push(OAUTH_BETAS);
    }
    if adaptive {
        betas.push(THINKING_BINDING_BETA);
    }
    let mut h = vec![
        ("x-api-key".to_string(), token.to_string()),
        (
            "anthropic-version".to_string(),
            ANTHROPIC_VERSION.to_string(),
        ),
    ];
    if !betas.is_empty() {
        h.push(("anthropic-beta".to_string(), betas.join(",")));
    }
    h.push(("content-type".to_string(), "application/json".to_string()));
    h.push(("accept".to_string(), "text/event-stream".to_string()));
    if oauth {
        h.push(("user-agent".to_string(), "claude-cli/0.2.29".to_string()));
        h.push(("x-app".to_string(), "cli".to_string()));
        h.push((
            "anthropic-dangerous-direct-browser-access".to_string(),
            "true".to_string(),
        ));
    }
    h
}

/// The token budget: the turn's explicit budget first, then the
/// model's table ceiling, then Anthropic's documented legacy default.
/// Messages refuses a call without one, so there is always a number.
fn max_tokens(cap: &dyn ProviderCap, request: &CompletionRequest) -> u32 {
    if let Some(budget) = request
        .extras
        .get("max-tokens")
        .and_then(|value| value.parse::<u64>().ok())
        .and_then(|budget| u32::try_from(budget).ok())
        .filter(|budget| *budget > 0)
    {
        return budget;
    }
    let output = models::model(cap, &request.model).output;
    if output > 0 {
        return output;
    }
    8192
}

/// How the turn's level maps to the model's thinking shape (gh #732): adaptive
/// models get adaptive thinking with effort, budget models keep the old
/// `enabled`/budget form, and `off` disables it where the model allows that.
fn thinking_for<'a>(
    request: &'a CompletionRequest,
    model: &crate::models::Model,
) -> lca_wire_anthropic::Thinking<'a> {
    use lca_wire_anthropic::Thinking;
    if !model.adaptive {
        return Thinking::Budget;
    }
    let level = request.extras.get("reasoning-effort").map(String::as_str);
    match level {
        None => {
            if request.extras.contains_key("max-tokens") {
                Thinking::Adaptive {
                    effort: Some("low"),
                    show: false,
                }
            } else {
                Thinking::Adaptive {
                    effort: None,
                    show: true,
                }
            }
        }
        Some("off") => {
            if model.can_turn_off {
                Thinking::Off
            } else {
                Thinking::Adaptive {
                    effort: Some("low"),
                    show: false,
                }
            }
        }
        Some("minimal" | "low") => Thinking::Adaptive {
            effort: Some("low"),
            show: true,
        },
        Some(level @ ("medium" | "high" | "xhigh" | "max")) => {
            let effort = if model.levels.iter().any(|listed| listed == level) {
                level
            } else {
                "high"
            };
            Thinking::Adaptive {
                effort: Some(effort),
                show: true,
            }
        }
        Some(_) => Thinking::Adaptive {
            effort: Some("high"),
            show: true,
        },
    }
}

/// The wire parts of one call: the URL, the headers, the body, and
/// whether the credential is a subscription token.
pub type RequestParts = (String, Vec<(String, String)>, Vec<u8>, bool);

/// The wire parts of one call: the native driver and the WASM guest
/// share the builder, so the two deliveries send byte-identical
/// requests.
pub fn build_request(
    cap: &dyn ProviderCap,
    request: &CompletionRequest,
    token: &str,
    oauth: bool,
) -> Result<RequestParts, StreamFailure> {
    let token = token.to_string();
    let system: String = request
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::System)
        .flat_map(|message| {
            message.content.iter().filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
        })
        .collect::<Vec<_>>()
        .join("\n");
    if request.model.is_empty() {
        return Err(StreamFailure {
            message: "this provider has no model selected; run /model to pick one".to_string(),
            class: "invalid",
            retryable: false,
        });
    }
    let budget = max_tokens(cap, request);
    let model = models::model(cap, &request.model);
    let thinking = thinking_for(request, &model);
    let body = lca_wire_anthropic::build_messages_body_with(
        request,
        &system,
        &request.model,
        budget,
        true,
        thinking,
    );
    let body_bytes = serde_json::to_vec(&body).map_err(|err| StreamFailure {
        message: format!("cannot build request: {err}"),
        class: "invalid",
        retryable: false,
    })?;
    let base = models::inference_base(cap);
    let url = format!("{}{MESSAGES_PATH}", base.trim_end_matches('/'));
    let headers = headers(
        &token,
        oauth,
        matches!(thinking, lca_wire_anthropic::Thinking::Adaptive { .. }),
    );
    Ok((url, headers, body_bytes, oauth))
}

/// One streamed completion over capabilities: authenticate, build the
/// Messages body (cache breakpoints on, thinking budgets and
/// signatures from P5A riding the kit), send it, and map the SSE
/// frames. `emit` returning `false` stops the read (FR-CONC-3).
/// Open one stream over capabilities (gh #633 slice 3): **the one function both
/// delivery modes call.** The native path drains it through
/// [`run_provider_stream`]; the WASM guest stores it in its `completion-stream`
/// resource, so the 401 rule and the key-refused remap are the same code in both.
pub fn open_stream<'a>(
    cap: &'a dyn ProviderCap,
    request: &CompletionRequest,
) -> Result<MessagesDriver<'a>, StreamFailure> {
    let (token, oauth) = access_token(cap).map_err(identity_failure)?;
    // Gh #633 §2: the one 401 rule. An API key cannot be refreshed, so it
    // passes `None` and a 401 surfaces unchanged; a subscription token gets one
    // refresh and one retry, and a second 401 asks the user to sign in again
    // without deleting the login.
    with_401_retry(
        "anthropic",
        oauth.then_some(token.as_str()),
        |bearer| {
            let token = bearer.unwrap_or(token.as_str());
            let (url, headers, body_bytes, _) =
                build_request(cap, request, token, oauth).map_err(AttemptFailure::transport)?;
            let refs: Vec<(&str, &str)> = headers
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            MessagesDriver::open(cap, &url, &refs, &body_bytes)
        },
        || force_refresh(cap),
    )
    .map_err(|failure| if oauth { failure } else { key_refused(failure) })
}

/// One streamed completion over capabilities: authenticate, build the Messages
/// body, send it, and map the SSE frames. `emit` returning `false` stops the read
/// (FR-CONC-3).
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

/// The SSE driver over capabilities: split the byte stream into
/// `data:` frames, feed each decoded payload to the kit mapper, and
/// surface HTTP failures with the body's own message. The chunk loop
/// is the openai-compatible shape; the feed is the Messages kit.
pub struct MessagesDriver<'a> {
    cap: &'a dyn ProviderCap,
    /// Owns the host handle: `handle()` for reads, closed in `Drop` (gh #577).
    guard: ResponseGuard<'a>,
    stream: lca_wire_anthropic::AnthropicStream,
    /// The one shared SSE parser (gh #624 §2, gh #633 §3): bytes until a
    /// complete frame exists, so a codepoint straddling a chunk boundary cannot
    /// be corrupted and a CRLF or multi-line frame parses like any other.
    parser: lca_protocol::sse::SseParser,
    pending: std::collections::VecDeque<StreamEvent>,
    finished: bool,
    /// Whether any frame carried a `data:` payload: a 200 body with none is not
    /// an empty answer (gh #359).
    saw_frame: bool,
}

impl<'a> MessagesDriver<'a> {
    /// Send the request and check the status. A non-2xx response is
    /// read (bounded) and reported with its own message.
    ///
    /// The failure carries the status (gh #633 §2) so the caller's one 401 rule
    /// can tell a rejected bearer from a bad request without parsing the copy.
    pub fn open(
        cap: &'a dyn ProviderCap,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<MessagesDriver<'a>, AttemptFailure> {
        // Gh #577's follow-up (finding F1): **the guard goes on the line after the
        // fallible call that produced the handle.** Everything between here and the
        // driver construction can return early - the status read, and the error-body
        // read below - and a host handle table entry outliving a failed request is a
        // leak. Measured before this fix: zero closes on either early error.
        let handle = cap.net_request("POST", url, headers, Some(body))?;
        let guard = ResponseGuard::new(cap, handle);
        let handle = guard.handle();
        let status = cap.net_response_status(handle)?;
        if !(200..300).contains(&status) {
            let mut detail = Vec::new();
            while let Some(chunk) = cap.net_read_body(handle, 64 * 1024)? {
                detail.extend_from_slice(&chunk);
                if detail.len() > 1024 * 1024 {
                    break;
                }
            }
            // Gh #278: read the headers BEFORE closing. `net_close_response`
            // drops the response from the host's handle table, so a read
            // afterwards is `NotFound` - which is exactly how the server's
            // `retry-after` used to be lost on a 429/529. Body first, then
            // headers, then close: the body read must precede the close too,
            // and the header read costs nothing extra in between.
            let headers = cap.net_response_headers(handle).ok();
            // The guard closes it here, before the failure is built. `close`
            // consumes the guard, so `Drop` cannot close it a second time.
            guard.close();
            let text = String::from_utf8_lossy(&detail);
            // Gh #52: the host's retry honors the server's delay, which
            // rides the error text (the WIT boundary is string-only):
            // `retry-after: <secs>` or the raw HTTP-date, verbatim.
            let mut message = format!("provider returned HTTP {status}: {}", error_line(&text));
            // Gh #732 §5: a model the endpoint no longer has says what to do;
            // the config is never rewritten behind the user's back.
            let missing_model = status == 404
                && serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|body| {
                        body.get("error")
                            .and_then(|error| error.get("type"))
                            .and_then(|kind| kind.as_str())
                            .map(str::to_string)
                    })
                    .as_deref()
                    == Some("not_found_error");
            if missing_model {
                message = format!(
                    "this model isn't available on this endpoint; run /model to pick another                      ({message})"
                );
            }
            if matches!(status, 429 | 500 | 502 | 503 | 529)
                && let Some(headers) = headers
                && let Some(value) = headers.iter().find_map(|(key, value)| {
                    key.eq_ignore_ascii_case("retry-after")
                        .then(|| value.trim())
                        .filter(|value| !value.is_empty())
                })
            {
                message.push_str(" retry-after: ");
                message.push_str(value);
            }
            return Err(AttemptFailure::answered(
                status,
                StreamFailure {
                    message,
                    class: match status {
                        401 | 403 => "auth",
                        400..=499 => "invalid",
                        _ => "transport",
                    },
                    retryable: matches!(status, 429 | 500 | 502 | 503 | 529),
                },
            ));
        }
        Ok(MessagesDriver {
            cap,
            guard,
            stream: lca_wire_anthropic::AnthropicStream::new(),
            parser: lca_protocol::sse::SseParser::new(),
            pending: std::collections::VecDeque::new(),
            finished: false,
            saw_frame: false,
        })
    }

    /// One complete frame's payload into events.
    ///
    /// Gh #633 §3 is the regression this replaces: the old code split on
    /// `b"\n\n"` only, so a CRLF stream (`\r\n\r\n`) never split, every frame
    /// stayed in the buffer until EOF, the `data:` lines of the whole
    /// completion joined into one string, and `serde_json::from_str` failed
    /// into an `if let Ok` that dropped it - a clean empty reply. The shared
    /// parser frames CRLF, and a payload that will not parse is **reported**
    /// rather than discarded (received bytes are never silent).
    fn handle_frame(&mut self, frame: &lca_protocol::sse::Frame) {
        let payload = frame.data.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        match serde_json::from_str::<serde_json::Value>(payload) {
            Ok(value) => {
                self.saw_frame = true;
                self.pending.extend(self.stream.feed(&value));
            }
            Err(err) => {
                let preview: String = payload.chars().take(120).collect();
                self.pending.push_back(StreamEvent::Error {
                    message: format!(
                        "the provider's stream carried a frame that is not JSON ({err}); \
                         it was not parsed: {preview:?}"
                    ),
                    retryable: false,
                });
            }
        }
    }

    /// End of body: a tail that lost its blank line still parses (gh #359), and
    /// a body that never carried a frame is reported, never read as an empty
    /// answer.
    fn finish_stream(&mut self) {
        match self.parser.finish() {
            lca_protocol::sse::Tail::Empty => {}
            lca_protocol::sse::Tail::Frame(frame) => self.handle_frame(&frame),
            lca_protocol::sse::Tail::Truncated(rest) => {
                if !rest.trim().is_empty() {
                    let preview: String = rest.chars().take(120).collect();
                    self.pending.push_back(StreamEvent::Error {
                        message: format!(
                            "the provider's stream ended mid-frame; the trailing {len} bytes are \
                             incomplete and were not parsed: {preview:?}",
                            len = rest.len()
                        ),
                        retryable: false,
                    });
                }
            }
        }
        if !self.saw_frame {
            self.pending.push_back(StreamEvent::Error {
                message: "the provider's response was not a server-sent event stream".to_string(),
                retryable: false,
            });
        }
    }

    /// The next typed event, reading more of the body when the buffer is
    /// empty; `None` at end of stream.
    pub fn next_event(&mut self) -> Option<Result<StreamEvent, StreamFailure>> {
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Some(Ok(event));
            }
            if self.finished {
                return None;
            }
            match self.cap.net_read_body(self.guard.handle(), 64 * 1024) {
                Ok(Some(chunk)) => {
                    let mut frames: Vec<lca_protocol::sse::Frame> = Vec::new();
                    self.parser.feed(&chunk, &mut |frame| frames.push(frame));
                    for frame in frames {
                        self.handle_frame(&frame);
                    }
                }
                Ok(None) => {
                    self.finished = true;
                    self.finish_stream();
                }
                Err(err) => {
                    self.finished = true;
                    return Some(Err(StreamFailure::from(err)));
                }
            }
        }
    }
}

// Gh #577: `MessagesDriver` has no `Drop` of its own any more. Its guard's `Drop`
// closes the handle, and one owner is the point - a second close would be a counted
// double close rather than "closed exactly once".

/// The model catalog (table + live list cache) lives in [`models`] (gh #732).
mod models;

pub use models::list_models;

/// The outcome alias identity returns on the success path.
pub type IdentityOutcomeAlias = IdentityOutcome;

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
pub use native::Anthropic;

#[cfg(target_arch = "wasm32")]
mod wasm_mode;
