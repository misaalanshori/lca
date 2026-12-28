//! Gh #723: an MCP renewal that does not repeat the refresh token keeps the
//! stored one, and a 503 that mentions `invalid_grant` keeps the login.
//!
//! Verifies: gh #723's two regression rows.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use lca_mcp::{HttpServerConfig, StoredToken, TokenStore};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_testkit::{LoopbackRequest, LoopbackResponse, LoopbackServer, ScratchDir};

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        true
    }
}

fn sandbox(name: &str) -> (ScratchDir, Arc<lca_tools::Capabilities>) {
    let dir = ScratchDir::new(name);
    let root = dir.path().to_path_buf();
    for part in [
        "project",
        "private",
        "config",
        "data/tmp/session",
        "data/sessions",
    ] {
        std::fs::create_dir_all(root.join(part)).expect("mkdir");
    }
    let mut grants = lca_mcp::manifest_grants();
    grants
        .adhoc_net
        .push(lca_permissions::parse_net_pattern("127.0.0.1").expect("loopback pattern"));
    grants.oauth = Some(lca_permissions::OAuthSettings {
        redirect_path: "/callback".to_string(),
        timeout_seconds: 30,
    });
    grants.credentials = true;
    let caps = Arc::new(lca_tools::Capabilities::new(
        "mcp",
        grants,
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("data/tmp/session"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Allow)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    ));
    (dir, caps)
}

fn server(url: &str) -> HttpServerConfig {
    HttpServerConfig {
        name: "remote".to_string(),
        url: url.to_string(),
        headers: Default::default(),
        timeout_secs: 5,
        oauth: None,
    }
}

// Verifies: gh #723 - a renewal answer without `refresh_token` keeps the one
// already stored across three token lifetimes.
#[test]
fn a_renewal_without_a_refresh_token_keeps_the_stored_one() {
    let (_dir, caps) = sandbox("723-keep-refresh");
    let refreshes = Arc::new(Mutex::new(Vec::new()));
    let seen = refreshes.clone();
    let token_server = LoopbackServer::start(move |request: &LoopbackRequest| {
        assert_eq!(request.path(), "/token");
        let body = String::from_utf8_lossy(&request.body).into_owned();
        seen.lock().expect("seen").push(body);
        let count = seen.lock().expect("seen").len();
        LoopbackResponse::json(&serde_json::json!({
            "access_token": format!("access-{count}"),
            "expires_in": 1,
            "scope": "base"
        }))
    });
    let url = format!("{}/mcp", token_server.url());
    let config = server(&url);
    let store = TokenStore::new(caps.clone(), &config);
    store
        .save(&StoredToken {
            access_token: "old-access".to_string(),
            refresh_token: Some("first-refresh".to_string()),
            expires_at_ms: Some(1),
            client_id: "mock-client".to_string(),
            client_secret: None,
            scope: Some("base".to_string()),
            token_url: format!("{}/token", token_server.url()),
        })
        .expect("seed");
    for round in 1..=3 {
        assert!(
            lca_mcp::refresh(caps.clone(), &config).expect("refresh"),
            "round {round} refreshed"
        );
        let stored = store.load().expect("load").expect("stored");
        assert_eq!(stored.access_token, format!("access-{round}"));
        assert_eq!(
            stored.refresh_token.as_deref(),
            Some("first-refresh"),
            "round {round} kept the stored refresh token"
        );
    }
    let seen = refreshes.lock().expect("seen");
    assert_eq!(seen.len(), 3);
    for body in seen.iter() {
        assert!(
            body.contains("refresh_token=first-refresh"),
            "every request carried the first refresh token: {body}"
        );
    }
}

// Verifies: gh #723 - a 503 whose body mentions `invalid_grant` keeps the login
// and reports a parsed failure, not the raw body.
#[test]
fn a_503_that_mentions_invalid_grant_keeps_the_login() {
    let (_dir, caps) = sandbox("723-503-keeps-login");
    let token_server = LoopbackServer::start(|_request: &LoopbackRequest| {
        LoopbackResponse::new(503, "text/plain", "could not check for invalid_grant")
    });
    let config = server(&format!("{}/mcp", token_server.url()));
    let store = TokenStore::new(caps.clone(), &config);
    let seeded = StoredToken {
        access_token: "old-access".to_string(),
        refresh_token: Some("good-refresh".to_string()),
        expires_at_ms: Some(1),
        client_id: "mock-client".to_string(),
        client_secret: None,
        scope: Some("base".to_string()),
        token_url: format!("{}/token", token_server.url()),
    };
    store.save(&seeded).expect("seed");
    let err = lca_mcp::refresh(caps.clone(), &config).expect_err("503 is an error");
    assert!(err.contains("503"), "{err}");
    assert!(
        !err.contains("invalid_grant"),
        "no raw body in the error: {err}"
    );
    let stored = store.load().expect("load").expect("still stored");
    assert_eq!(stored.refresh_token.as_deref(), Some("good-refresh"));
    assert_eq!(stored.access_token, "old-access");
}
