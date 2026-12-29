//! gh #53 phase 2: OAuth against the mock IdP - dynamic
//! registration, the browser loopback flow, the token store, refresh,
//! purge on failure, and step-up scopes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

mod common;

use common::{mock_server, remote_server, sandbox};

/// Drive the interactive sign-in headlessly: the flow runs on a
/// thread, the published authorization URL is answered with a pasted
/// callback through the manual-delivery seam (the anthropic journeys'
/// shape).
fn drive_sign_in(
    caps: &Arc<lca_tools::Capabilities>,
    server: &lca_mcp::HttpServerConfig,
) -> Result<(), String> {
    drive_sign_in_with_extra(caps, server, Vec::new())
}

fn drive_sign_in_with_extra(
    caps: &Arc<lca_tools::Capabilities>,
    server: &lca_mcp::HttpServerConfig,
    extra: Vec<(String, String)>,
) -> Result<(), String> {
    let for_thread = caps.clone();
    let server = server.clone();
    let result: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));
    let slot = result.clone();
    std::thread::spawn(move || {
        let outcome = lca_mcp::sign_in(for_thread, &server);
        *slot.lock().expect("slot") = Some(outcome);
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let auth_url = loop {
        if let Some(url) = caps.oauth_opened().last().cloned() {
            break url;
        }
        // A sign-in that fails before publishing (a discovery error, an
        // unreachable IdP) leaves no URL to wait for. Report *its* reason
        // instead of the harness's timeout: "never published" is the symptom,
        // and the flow already knows the cause.
        if let Some(Err(err)) = result.lock().expect("slot").as_ref() {
            return Err(format!("the sign-in failed before publishing: {err}"));
        }
        if std::time::Instant::now() > deadline {
            return Err("the sign-in never published an authorization URL".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    assert!(
        auth_url.contains("code_challenge="),
        "PKCE rides: {auth_url}"
    );
    let state = auth_url
        .split('&')
        .find_map(|pair| pair.strip_prefix("state="))
        .ok_or_else(|| "the authorization URL carries no state".to_string())?
        .to_string();

    let mut params = vec![
        ("code".to_string(), "mock-code".to_string()),
        ("state".to_string(), state),
    ];
    params.extend(extra);
    caps.oauth_deliver_manual(params, None)
        .map_err(|err| err.to_string())?;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if let Some(outcome) = result.lock().expect("slot").take() {
            return outcome;
        }
        if std::time::Instant::now() > deadline {
            return Err("the sign-in never finished after the paste".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// One `name=value` query parameter, raw (PKCE values are base64url-safe).
fn url_param(text: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let at = text.find(&needle)?;
    let rest = &text[at + needle.len()..];
    Some(
        rest.split(['&', ' ', '\r', '\n'])
            .next()
            .unwrap_or("")
            .to_string(),
    )
}

fn b64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(n & 63) as usize] as char);
        }
    }
    out
}

fn authed_server(mock: &common::Mock) -> lca_mcp::HttpServerConfig {
    let mut server = remote_server(mock, "/mcp");
    server.oauth = Some(lca_mcp::OAuthConfig {
        client_name: Some("lca-test".to_string()),
        scope: Some("base".to_string()),
        auth_server_metadata_url: Some(format!(
            "{}/idp/.well-known/oauth-authorization-server",
            mock.base
        )),
        client_id: None,
        client_secret: None,
    });
    server
}

// Verifies: gh #53 - the full loop: registration, the browser flow,
// the code exchange, stored tokens, and a connected bridge after.
#[test]
fn browser_sign_in_registers_stores_and_connects() {
    let mock = mock_server();
    let caps = sandbox("oauth-full", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    drive_sign_in(&caps, &server).expect("sign-in runs");

    let stored = lca_mcp::TokenStore::new(caps.clone(), &server);
    let token = stored
        .load()
        .expect("store reads")
        .expect("a token is stored");
    assert_eq!(token.access_token, "mock-access");
    assert_eq!(token.refresh_token.as_deref(), Some("mock-refresh"));

    let registers = mock.requests_of("/register");
    assert_eq!(registers.len(), 1, "one registration: {registers:?}");
    assert!(
        registers[0].contains("lca-test"),
        "the client name crosses: {}",
        registers[0]
    );
    assert!(
        registers[0].contains("/callback"),
        "the loopback redirect crosses"
    );

    let exchanges = mock.requests_of("/token");
    assert_eq!(exchanges.len(), 1, "one exchange: {exchanges:?}");
    assert!(
        exchanges[0].contains("code_verifier"),
        "PKCE verifies: {}",
        exchanges[0]
    );

    // The stored token authenticates the bridge with no new flow.
    mock.guard(Some("mock-access"), None);
    let bridge = lca_mcp::McpBridge::connect_http(caps.clone(), vec![server]).expect("connect");
    assert_eq!(
        bridge.tool_specs().expect("specs").len(),
        4,
        "echo plus the resource trio"
    );
    assert!(caps.oauth_opened().len() == 1, "no second browser flow");
}

// Verifies: gh #53 - an expired access token refreshes before use
// (no browser involved) and the new token persists.
#[test]
fn an_expired_token_refreshes_before_use() {
    let mock = mock_server();
    let caps = sandbox("oauth-refresh", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    let store = lca_mcp::TokenStore::new(caps.clone(), &server);
    store
        .save(&lca_mcp::StoredToken {
            access_token: "stale-access".to_string(),
            refresh_token: Some("mock-refresh".to_string()),
            expires_at_ms: Some(1),
            client_id: "mock-client".to_string(),
            client_secret: Some("mock-secret".to_string()),
            scope: Some("base".to_string()),
            token_url: format!("{}/token", mock.base),
        })
        .expect("seed");
    mock.set_token(r#"{"access_token":"fresh-access","refresh_token":"fresh-refresh","expires_in":1800,"scope":"base"}"#);
    mock.guard(Some("fresh-access"), None);

    let bridge = lca_mcp::McpBridge::connect_http(caps.clone(), vec![server]).expect("connect");
    assert_eq!(
        bridge.tool_specs().expect("specs").len(),
        4,
        "echo plus the resource trio"
    );
    let refreshes = mock.requests_of("grant_type=refresh_token");
    assert_eq!(refreshes.len(), 1, "one refresh: {refreshes:?}");
    let token = store.load().expect("store reads").expect("still stored");
    assert_eq!(token.access_token, "fresh-access");
}

// Verifies: gh #53 - a rejected refresh purges the store and the call
// reports that sign-in is needed (not a transport error).
#[test]
fn a_bad_refresh_purges_and_needs_sign_in() {
    let mock = mock_server();
    let caps = sandbox("oauth-purge", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    let store = lca_mcp::TokenStore::new(caps.clone(), &server);
    store
        .save(&lca_mcp::StoredToken {
            access_token: "stale-access".to_string(),
            refresh_token: Some("dead-refresh".to_string()),
            expires_at_ms: Some(1),
            client_id: "mock-client".to_string(),
            client_secret: Some("mock-secret".to_string()),
            scope: Some("base".to_string()),
            token_url: format!("{}/token", mock.base),
        })
        .expect("seed");
    mock.set_token(r#"{"error":"invalid_grant"}"#);
    // Anonymous calls fail too, so the 401 path (not the open gate)
    // reports sign-in.
    mock.guard(Some("mock-access"), None);

    let err = match lca_mcp::McpBridge::connect_http(caps.clone(), vec![server]) {
        Ok(_) => panic!("no token works"),
        Err(err) => err,
    };
    assert!(err.contains("sign-in"), "the error names sign-in: {err}");
    assert!(
        store.load().expect("store reads").is_none(),
        "the dead token is purged"
    );
}

// Verifies: gh #53 - step-up: the server's `scope` challenge merges
// into the next sign-in instead of replacing the granted scopes.
#[test]
fn step_up_scopes_merge_on_re_sign_in() {
    let mock = mock_server();
    let caps = sandbox("oauth-stepup", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    let store = lca_mcp::TokenStore::new(caps.clone(), &server);
    store
        .save(&lca_mcp::StoredToken {
            access_token: "base-only".to_string(),
            refresh_token: None,
            expires_at_ms: Some(9_999_999_999_999),
            client_id: "mock-client".to_string(),
            client_secret: Some("mock-secret".to_string()),
            scope: Some("base".to_string()),
            token_url: format!("{}/token", mock.base),
        })
        .expect("seed");
    // The server wants more than the stored token carries.
    mock.guard(
        Some("never-this"),
        Some(r#"Bearer resource_metadata="http://unused.invalid/x", scope="extra""#),
    );

    let err = match lca_mcp::McpBridge::connect_http(caps.clone(), vec![server.clone()]) {
        Ok(_) => panic!("scope falls short"),
        Err(err) => err,
    };
    assert!(err.contains("sign-in"), "sign-in again: {err}");
    assert!(err.contains("extra"), "the missing scope is named: {err}");

    // The next sign-in asks for the union, and the store keeps it.
    mock.set_token(r#"{"access_token":"wide-access","expires_in":1800,"scope":"base extra"}"#);
    drive_sign_in(&caps, &server).expect("re-sign-in runs");
    let authorize = caps.oauth_opened().last().cloned().unwrap_or_default();
    assert!(
        authorize.contains("base") && authorize.contains("extra"),
        "the union rides the authorize URL: {authorize}"
    );
    let token = store.load().expect("store reads").expect("stored");
    assert_eq!(token.scope.as_deref(), Some("base extra"));
    assert_eq!(token.access_token, "wide-access");
    // ...and the widened token opens the server.
    mock.guard(Some("wide-access"), None);
    let bridge =
        lca_mcp::McpBridge::connect_http(caps.clone(), vec![server]).expect("connect widens");
    assert_eq!(
        bridge.tool_specs().expect("specs").len(),
        4,
        "echo plus the resource trio"
    );
}

/// A remote server with **no** configured metadata document, so discovery has to
/// find the authorization server some other way.
fn unconfigured_server(mock: &common::Mock) -> lca_mcp::HttpServerConfig {
    let mut server = remote_server(mock, "/mcp");
    server.oauth = Some(lca_mcp::OAuthConfig {
        client_name: Some("lca-test".to_string()),
        scope: Some("base".to_string()),
        auth_server_metadata_url: None,
        client_id: None,
        client_secret: None,
    });
    server
}

// Verifies: gh #467 design point 3 - **the branch the issue is really about**.
//
// `discover` has three steps: the configured metadata document, the challenge's
// RFC 9728 `resource_metadata` pointer, then the MCP server's own origin as its
// own issuer. Every existing row started at one of the first two, so the third
// was never exercised - which is how a function that cannot succeed survived, and
// why the same commit passed on Linux and failed on macOS: on Linux the earlier
// steps covered the row, on macOS the fallback was actually reached.
//
// Here the config names no document and the challenge carries no pointer, so the
// fallback is the only path left. The mock serves RFC 8414 metadata at
// `/.well-known/oauth-authorization-server` on its own origin, which is precisely
// what the fallback asks for.
#[test]
fn discovery_falls_back_to_the_servers_own_origin() {
    let mock = mock_server();
    let caps = sandbox("oauth-fallback", lca_mcp::manifest_grants());
    let server = unconfigured_server(&mock);

    // The 401 challenge names the IdP as a bare `Bearer` - no `resource_metadata`
    // pointer, which is the deployment the issue described: an IdP that
    // advertises no RFC 9728 document and a user who configured nothing.
    mock.guard(None, Some("Bearer"));
    drive_sign_in(&caps, &server).expect("the fallback sign-in completes");

    // It asked this server's own origin for the RFC 8414 document ...
    let fallback_fetches: Vec<String> = mock
        .requests_of("/.well-known/oauth-authorization-server")
        .into_iter()
        .collect();
    assert!(
        !fallback_fetches.is_empty(),
        "the fallback fetched the origin's own metadata: {:?}",
        mock.requests
    );

    // ... and the sign-in completed against it: a token is stored and it opens
    // the server. Before the fix this errored with
    // `cannot take the origin of "http://127.0.0.1:NNNNN/mcp"`.
    let store = lca_mcp::TokenStore::new(caps.clone(), &server);
    let token = store
        .load()
        .expect("store reads")
        .expect("the fallback stored a token");
    assert_eq!(token.access_token, "mock-access");
    assert_eq!(
        mock.requests_of("/register").len(),
        1,
        "registration happened against the discovered IdP"
    );

    mock.guard(Some("mock-access"), None);
    let bridge = lca_mcp::McpBridge::connect_http(caps.clone(), vec![server])
        .expect("the fallback's token opens the server");
    assert_eq!(bridge.tool_specs().expect("specs").len(), 4);
}

// Verifies: gh #761 - the MCP sign-in address carries an independent state,
// not the PKCE verifier, and the challenge is not derived from the state.
#[test]
fn the_mcp_sign_in_address_does_not_carry_the_verifier() {
    use sha2::{Digest as _, Sha256};
    let mock = mock_server();
    let caps = sandbox("oauth-state", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    drive_sign_in(&caps, &server).expect("sign-in runs");

    let auth_url = caps
        .oauth_opened()
        .last()
        .cloned()
        .expect("an authorize URL opened");
    let state = url_param(&auth_url, "state").expect("authorize URL carries state");
    let challenge =
        url_param(&auth_url, "code_challenge").expect("authorize URL carries challenge");
    let exchange = mock
        .requests_of("/token")
        .into_iter()
        .next()
        .expect("one token exchange");
    let verifier = url_param(&exchange, "code_verifier").expect("exchange carries verifier");
    assert_ne!(
        state, verifier,
        "the state visible in the address must not be the verifier"
    );
    assert_ne!(
        b64url(&Sha256::digest(state.as_bytes())),
        challenge,
        "the challenge must be derived from the verifier, not the visible state"
    );
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

fn closed_port_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    drop(listener);
    format!("http://{addr}")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn seed_token(
    store: &lca_mcp::TokenStore,
    access: &str,
    refresh: Option<&str>,
    expires_at_ms: Option<u64>,
    token_url: String,
) {
    store
        .save(&lca_mcp::StoredToken {
            access_token: access.to_string(),
            refresh_token: refresh.map(str::to_string),
            expires_at_ms,
            client_id: "mock-client".to_string(),
            client_secret: Some("mock-secret".to_string()),
            scope: Some("base".to_string()),
            token_url,
        })
        .expect("seed");
}

// Verifies: gh #723 - a renewal that rotates replaces the stored refresh token.
#[test]
fn a_renewal_that_rotates_replaces_the_stored_token() {
    let mock = mock_server();
    let caps = sandbox("oauth-723-rotate", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    let store = lca_mcp::TokenStore::new(caps.clone(), &server);
    seed_token(
        &store,
        "stale-access",
        Some("old-refresh"),
        Some(1),
        format!("{}/token", mock.base),
    );
    mock.set_token(
        r#"{"access_token":"rotated-access","refresh_token":"new-refresh","expires_in":1800,"scope":"base"}"#,
    );
    mock.guard(Some("rotated-access"), None);
    let bridge = lca_mcp::McpBridge::connect_http(caps.clone(), vec![server]).expect("connect");
    assert_eq!(bridge.tool_specs().expect("specs").len(), 4);
    let stored = store.load().expect("load").expect("stored");
    assert_eq!(stored.access_token, "rotated-access");
    assert_eq!(stored.refresh_token.as_deref(), Some("new-refresh"));
}

// Verifies: gh #723 - with the token server down and a valid token, connect
// and a tool call succeed.
#[test]
fn an_unreachable_token_server_does_not_fail_a_valid_token() {
    let mock = mock_server();
    let caps = sandbox("oauth-723-unreachable", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    let store = lca_mcp::TokenStore::new(caps.clone(), &server);
    seed_token(
        &store,
        "still-valid",
        Some("old-refresh"),
        Some(now_ms() + 20_000),
        format!("{}/token", closed_port_url()),
    );
    mock.guard(Some("still-valid"), None);
    let bridge = lca_mcp::McpBridge::connect_http(caps.clone(), vec![server]).expect("connect");
    let tool = bridge.tool_specs().expect("specs")[0].name.clone();
    let result = runtime()
        .block_on(bridge.execute_tool(&lca_protocol::ToolCall {
            call_id: "call-723".to_string(),
            name: tool,
            arguments: r#"{"text":"still here"}"#.to_string(),
            parent_call_id: None,
        }))
        .expect("tool call");
    assert_eq!(result.status, lca_protocol::ToolResultStatus::Ok);
}

// Verifies: gh #723 - one early renewal is tried per token while the token
// server refuses connections.
#[test]
fn one_early_renewal_is_tried_per_token() {
    let mock = mock_server();
    let caps = sandbox("oauth-723-one-try", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    let token_server = lca_testkit::LoopbackServer::refusing();
    let store = lca_mcp::TokenStore::new(caps.clone(), &server);
    seed_token(
        &store,
        "valid-access",
        Some("old-refresh"),
        Some(now_ms() + 20_000),
        format!("{}/token", token_server.url()),
    );
    mock.guard(Some("valid-access"), None);
    let bridge = lca_mcp::McpBridge::connect_http(caps.clone(), vec![server]).expect("connect");
    let tool = bridge.tool_specs().expect("specs")[0].name.clone();
    for round in 0..2 {
        let result = runtime()
            .block_on(bridge.execute_tool(&lca_protocol::ToolCall {
                call_id: format!("call-723-{round}"),
                name: tool.clone(),
                arguments: r#"{"text":"ok"}"#.to_string(),
                parent_call_id: None,
            }))
            .expect("tool call");
        assert_eq!(result.status, lca_protocol::ToolResultStatus::Ok);
    }
    assert_eq!(
        token_server.hits(),
        1,
        "the dead token server was tried once for this token"
    );
}

// Verifies: gh #723 - an expired token with a dead token server names the
// failure and the sign-in command, without moving the row to needs-sign-in.
#[test]
fn an_expired_token_and_a_dead_token_server_name_both() {
    let mock = mock_server();
    let caps = sandbox("oauth-723-expired-dead", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    let store = lca_mcp::TokenStore::new(caps.clone(), &server);
    seed_token(
        &store,
        "expired-access",
        Some("old-refresh"),
        Some(1),
        format!("{}/token", closed_port_url()),
    );
    mock.guard(Some("never"), None);
    let err = match lca_mcp::McpBridge::connect_http(caps.clone(), vec![server]) {
        Ok(_) => panic!("an expired token and dead server fail"),
        Err(err) => err,
    };
    assert!(err.contains("could not be renewed"), "{err}");
    assert!(err.contains("/mcp login remote"), "{err}");
    assert!(!err.contains("requires sign-in"), "{err}");
}

// Verifies: gh #723 - a refused renewal keeps a login another process renewed
// concurrently, and the call uses the new pair.
#[test]
fn a_refused_renewal_keeps_a_login_another_process_renewed() {
    let mock = mock_server();
    let caps = sandbox("oauth-723-other-renew", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    let store = lca_mcp::TokenStore::new(caps.clone(), &server);
    seed_token(
        &store,
        "stale-access",
        Some("old-refresh"),
        Some(1),
        String::new(),
    );
    let token_server = lca_testkit::LoopbackServer::start({
        let store = store.clone();
        let token_url = format!("{}/token", mock.base);
        let _ = token_url;
        move |request: &lca_testkit::LoopbackRequest| {
            assert_eq!(request.path(), "/token");
            seed_token(
                &store,
                "new-access",
                Some("new-refresh"),
                Some(now_ms() + 3_600_000),
                request
                    .header("host")
                    .map(|host| format!("http://{host}/token"))
                    .unwrap_or_default(),
            );
            lca_testkit::LoopbackResponse::new(
                400,
                "application/json",
                serde_json::json!({
                    "error": "invalid_grant",
                    "error_description": "already used"
                })
                .to_string(),
            )
        }
    });
    // Re-seed with the loopback token URL now that it exists.
    seed_token(
        &store,
        "stale-access",
        Some("old-refresh"),
        Some(1),
        format!("{}/token", token_server.url()),
    );
    mock.guard(Some("new-access"), None);
    let bridge = lca_mcp::McpBridge::connect_http(caps.clone(), vec![server]).expect("connect");
    assert_eq!(bridge.tool_specs().expect("specs").len(), 4);
    let stored = store.load().expect("load").expect("stored");
    assert_eq!(stored.access_token, "new-access");
    assert_eq!(stored.refresh_token.as_deref(), Some("new-refresh"));
}

// Verifies: gh #767 - dynamic registration names a native application, which
// servers that know the 2026-07-28 revision expect and older servers ignore.
#[test]
fn a_registration_names_a_native_application() {
    let mock = mock_server();
    let caps = sandbox("oauth-native-app", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    drive_sign_in(&caps, &server).expect("sign-in runs");
    let registers = mock.requests_of("/register");
    assert_eq!(registers.len(), 1, "one registration: {registers:?}");
    assert!(
        registers[0].contains("\"application_type\":\"native\"")
            || registers[0].contains("\"application_type\": \"native\""),
        "the registration names a native application: {}",
        registers[0]
    );
}

// Verifies: gh #767 - a callback carrying an `iss` that differs from the
// metadata's issuer is refused before the code reaches the token endpoint.
#[test]
fn a_callback_from_another_issuer_is_not_used() {
    let mock = mock_server();
    let caps = sandbox("oauth-wrong-iss", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    let err = drive_sign_in_with_extra(
        &caps,
        &server,
        vec![("iss".to_string(), "https://evil.example/idp".to_string())],
    )
    .expect_err("a wrong issuer is refused");
    assert!(err.contains("came from https://evil.example/idp"), "{err}");
    assert!(err.contains("it was not used"), "{err}");
    assert!(
        mock.requests_of("/token").is_empty(),
        "the code never reached the token endpoint: {:?}",
        mock.requests_of("/token")
    );
}

// Verifies: gh #767 - when the metadata says it supports `iss`, a callback
// without one is refused too.
#[test]
fn a_callback_without_iss_is_refused_when_the_server_promised_it() {
    let mock = mock_server();
    let metadata = serde_json::json!({
        "issuer": format!("{}/idp", mock.base),
        "authorization_endpoint": format!("{}/authorize", mock.base),
        "token_endpoint": format!("{}/token", mock.base),
        "registration_endpoint": format!("{}/register", mock.base),
        "authorization_response_iss_parameter_supported": true,
    });
    mock.fail_once(
        "/oauth-authorization-server",
        200,
        Some(&metadata.to_string()),
        Vec::new(),
    );
    let caps = sandbox("oauth-missing-iss", lca_mcp::manifest_grants());
    let server = authed_server(&mock);
    let err = drive_sign_in(&caps, &server).expect_err("missing iss is refused");
    assert!(
        err.contains("did not say who it is") && err.contains("the sign-in answer was not used"),
        "{err}"
    );
    assert!(
        mock.requests_of("/token").is_empty(),
        "the code never reached the token endpoint"
    );
}
