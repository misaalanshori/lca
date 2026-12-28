//! Gh #722: two `lca mcp list` processes refreshing one MCP login renew it
//! once, both stay signed in, and the rotated login survives.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use lca_testkit::{LoopbackRequest, LoopbackResponse, LoopbackServer};

use super::common::{self, sandbox};

fn spawn_list(box_: &common::Sandbox) -> std::process::Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lca"));
    command
        .args(["mcp", "list"])
        .current_dir(box_.project())
        .env("HOME", &box_.home)
        .env("USERPROFILE", &box_.home)
        .env("XDG_DATA_HOME", &box_.data)
        .env("APPDATA", &box_.data)
        .env("LOCALAPPDATA", &box_.data)
        .env("XDG_CONFIG_HOME", box_.home.join(".config"))
        .env("LCA_UPDATE_CHECK", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.spawn().expect("spawn lca mcp list")
}

fn finish(child: std::process::Child) -> Output {
    child.wait_with_output().expect("wait lca")
}

// Verifies: gh #722 - two processes share one login; the token endpoint sees
// each refresh token once, both exit 0 connected, and the store holds the
// rotated pair.
#[test]
fn two_processes_renewing_at_once_both_stay_signed_in() {
    let used: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let token_hits = Arc::new(AtomicUsize::new(0));
    let used_by_handler = used.clone();
    let hits_by_handler = token_hits.clone();
    let server = LoopbackServer::start(move |request: &LoopbackRequest| {
        if request.path() == "/token" {
            let body = String::from_utf8_lossy(&request.body).into_owned();
            let refresh = body
                .split('&')
                .find_map(|pair| pair.strip_prefix("refresh_token="))
                .unwrap_or_default()
                .to_string();
            let mut seen = used_by_handler.lock().expect("used");
            if !seen.insert(refresh.clone()) {
                return LoopbackResponse::new(
                    400,
                    "application/json",
                    r#"{"error":"invalid_grant"}"#,
                );
            }
            let hit = hits_by_handler.fetch_add(1, Ordering::SeqCst) + 1;
            return LoopbackResponse::json(&serde_json::json!({
                "access_token": format!("new-access-{hit}"),
                "refresh_token": format!("new-refresh-{hit}"),
                "expires_in": 3600,
                "token_type": "Bearer",
                "scope": "base"
            }));
        }
        assert_eq!(request.path(), "/mcp");
        let bearer = request.header("authorization").unwrap_or_default();
        if bearer != "Bearer new-access-1" {
            return LoopbackResponse::new(
                401,
                "application/json",
                r#"{"jsonrpc":"2.0","id":0,"error":{"code":-32001,"message":"unauthorized"}}"#,
            )
            .with_header("WWW-Authenticate", "Bearer");
        }
        let body: serde_json::Value =
            serde_json::from_slice(&request.body).unwrap_or(serde_json::Value::Null);
        let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
        let method = body
            .get("method")
            .and_then(|m| m.as_str())
            .unwrap_or_default();
        match method {
            "initialize" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "mock", "version": "0.1.0"}
                }
            }))
            .with_header("Mcp-Session-Id", "session-722"),
            "tools/list" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"tools": [{
                    "name": "probe",
                    "description": "probe tool",
                    "inputSchema": {"type": "object", "properties": {}}
                }]}
            })),
            _ => LoopbackResponse::new(202, "application/json", ""),
        }
    });
    let url = format!("{}/mcp", server.url());
    let expires_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
        + 10_000;
    let token = lca_mcp::StoredToken {
        access_token: "old-access".to_string(),
        refresh_token: Some("old-refresh".to_string()),
        expires_at_ms: Some(expires_at_ms),
        client_id: "mock-client".to_string(),
        client_secret: None,
        scope: Some("base".to_string()),
        token_url: format!("{}/token", server.url()),
    };
    let box_ = sandbox("mcp-722-two-processes");
    box_.approve_loopback_net(serde_json::json!({}));
    let config_path = box_.home.join(".lca/mcp.json");
    std::fs::create_dir_all(config_path.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &config_path,
        serde_json::json!({
            "mcpServers": {
                "remote": {
                    "url": url,
                    "oauth": {
                        "authServerMetadataUrl": format!(
                            "{}/.well-known/oauth-authorization-server",
                            server.url()
                        )
                    }
                }
            }
        })
        .to_string(),
    )
    .expect("write mcp.json");
    box_.write_credentials(
        "mcp",
        serde_json::json!({
            lca_mcp::token_key("remote", &url): serde_json::to_string(&token).expect("token json")
        }),
    );
    let first = spawn_list(&box_);
    let second = spawn_list(&box_);
    let outputs = [finish(first), finish(second)];
    for (index, output) in outputs.iter().enumerate() {
        let text = common::stdout(output) + &common::stderr(output);
        assert_eq!(output.status.code(), Some(0), "process {index}: {text}");
        assert!(
            text.contains("remote: connected"),
            "process {index} reports connected: {text}"
        );
    }
    assert_eq!(
        token_hits.load(Ordering::SeqCst),
        1,
        "the token endpoint was renewed once across both processes"
    );
    let credentials =
        std::fs::read_to_string(box_.home.join(".lca/credentials/mcp.json")).expect("read");
    assert!(
        credentials.contains("new-refresh-1"),
        "the rotated refresh token is stored: {credentials}"
    );
}
