//! Gh #767: the MCP client speaks revision 2026-07-28 to servers that refuse
//! the handshake, and a legacy server never sees the new revision.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::Arc;

use lca_testkit::{LoopbackRequest, LoopbackResponse, LoopbackServer};

fn engine(name: &str) -> Arc<lca_tools::Capabilities> {
    use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
    struct Always;
    impl PermissionPrompt for Always {
        fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
            Decision::Always
        }
        fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
            false
        }
    }
    let root = lca_testkit::scratch_path(&format!("regression-767-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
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
    Arc::new(lca_tools::Capabilities::new(
        "mcp",
        grants,
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(std::sync::Mutex::new(Always)),
        Arc::new(std::sync::Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    ))
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn body_of(request: &LoopbackRequest) -> serde_json::Value {
    serde_json::from_slice(&request.body).unwrap_or_default()
}

fn method_of(request: &LoopbackRequest) -> String {
    body_of(request)["method"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

fn reject(id: &serde_json::Value, code: i64) -> LoopbackResponse {
    LoopbackResponse::new(
        400,
        "application/json",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": "refused"},
        })
        .to_string(),
    )
}

fn modern_server() -> LoopbackServer {
    LoopbackServer::start(|request: &LoopbackRequest| {
        let body = body_of(request);
        let id = body.get("id").cloned().unwrap_or_default();
        let method = method_of(request);
        if method == "initialize" {
            return LoopbackResponse::new(
                400,
                "application/json",
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32022,
                        "message": "unsupported version",
                        "data": {"supported": ["2026-07-28"]},
                    },
                })
                .to_string(),
            );
        }
        let params = body.get("params").cloned().unwrap_or_default();
        let meta = params.get("_meta").cloned().unwrap_or_default();
        let invalid = |why: &str| {
            LoopbackResponse::new(
                400,
                "application/json",
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": -32020, "message": why},
                })
                .to_string(),
            )
        };
        if meta
            .get("io.modelcontextprotocol/protocolVersion")
            .and_then(|v| v.as_str())
            != Some("2026-07-28")
        {
            return invalid("missing protocolVersion");
        }
        if meta
            .get("io.modelcontextprotocol/clientInfo")
            .and_then(|v| v.get("name"))
            .and_then(|v| v.as_str())
            != Some("lca")
            || !meta
                .get("io.modelcontextprotocol/clientCapabilities")
                .is_some_and(|v| v.is_object())
        {
            return invalid("missing client info/capabilities");
        }
        if request.header("mcp-protocol-version") != Some("2026-07-28")
            || request.header("mcp-method") != Some(method.as_str())
            || request.header("mcp-session-id").is_some()
        {
            return invalid("headers differ");
        }
        if method == "tools/call" {
            if request.header("mcp-name") != params.get("name").and_then(|v| v.as_str()) {
                return invalid("name header");
            }
            if request.header("mcp-param-region") != Some("=?base64?U8OjbyBQYXVsbw==?=") {
                return invalid("region header");
            }
        }
        match method.as_str() {
            "server/discover" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "supportedVersions": ["2026-07-28"],
                    "capabilities": {"tools": {}, "resources": {}},
                },
            })),
            "tools/list" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "resultType": "complete",
                    "tools": [{
                        "name": "region",
                        "description": "echoes a region",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "region": {"type": "string", "x-mcp-header": "Region"}
                            }
                        }
                    }]
                },
            })),
            "tools/call" => {
                let region = params
                    .pointer("/arguments/region")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "resultType": "complete",
                        "content": [{"type": "text", "text": format!("region: {region}")}],
                    },
                }))
            }
            _ => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"resultType": "complete"},
            })),
        }
    })
}

// Verifies: gh #767 - a modern-only server connects without a handshake and a
// call carries `_meta`, the matching headers, and the base64 argument header.
#[test]
fn a_server_without_a_handshake_connects_and_answers_a_call() {
    let server = modern_server();
    let config = lca_mcp::HttpServerConfig {
        name: "modern".to_string(),
        url: format!("{}/mcp", server.url()),
        headers: Default::default(),
        timeout_secs: 5,
        oauth: None,
    };
    let bridge = lca_mcp::McpBridge::connect_http(engine("modern"), vec![config])
        .expect("the modern server connects");
    let statuses = bridge.statuses();
    assert_eq!(statuses[0].protocol.as_deref(), Some("2026-07-28"));
    let result = runtime()
        .block_on(bridge.execute_tool(&lca_protocol::ToolCall {
            call_id: "call-767".to_string(),
            name: "mcp__modern__region".to_string(),
            arguments: serde_json::json!({"region": "São Paulo"}).to_string(),
            parent_call_id: None,
        }))
        .expect("the call answers");
    assert_eq!(result.content, "region: São Paulo");

    let requests = server.requests();
    assert!(requests.len() >= 4, "{:?}", requests.len());
    for (index, request) in requests.iter().enumerate() {
        if index == 0 {
            assert_eq!(method_of(request), "initialize");
            continue;
        }
        let body = body_of(request);
        let method = body["method"].as_str().unwrap_or("");
        let meta = &body["params"]["_meta"];
        assert_eq!(
            meta["io.modelcontextprotocol/protocolVersion"], "2026-07-28",
            "request {index} {method}"
        );
        assert_eq!(meta["io.modelcontextprotocol/clientInfo"]["name"], "lca");
        assert!(meta["io.modelcontextprotocol/clientInfo"]["version"].is_string());
        assert_eq!(
            meta["io.modelcontextprotocol/clientCapabilities"],
            serde_json::json!({})
        );
        assert_eq!(request.header("mcp-protocol-version"), Some("2026-07-28"));
        assert_eq!(request.header("mcp-method"), Some(method));
        assert_eq!(request.header("mcp-session-id"), None);
        if method == "tools/call" {
            assert_eq!(request.header("mcp-name"), Some("region"));
            assert_eq!(
                request.header("mcp-param-region"),
                Some("=?base64?U8OjbyBQYXVsbw==?=")
            );
        }
    }
}

// Verifies: gh #767 - a legacy server sees the same bytes as before: the
// handshake and old methods, no modern header, and no `_meta`.
#[test]
fn a_server_with_a_handshake_never_sees_the_new_revision() {
    let server = LoopbackServer::start(|request: &LoopbackRequest| {
        let body = body_of(request);
        let id = body.get("id").cloned().unwrap_or_default();
        match method_of(request).as_str() {
            "initialize" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "legacy", "version": "1"},
                },
            })),
            "notifications/initialized" => LoopbackResponse::new(202, "text/plain", ""),
            "tools/list" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"tools": [{
                    "name": "echo",
                    "description": "echo",
                    "inputSchema": {"type": "object", "properties": {}},
                }]},
            })),
            "tools/call" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"content": [{"type": "text", "text": "legacy answer"}]},
            })),
            _ => LoopbackResponse::new(202, "text/plain", ""),
        }
    });
    let config = lca_mcp::HttpServerConfig {
        name: "legacy".to_string(),
        url: format!("{}/mcp", server.url()),
        headers: Default::default(),
        timeout_secs: 5,
        oauth: None,
    };
    let bridge = lca_mcp::McpBridge::connect_http(engine("legacy"), vec![config])
        .expect("the legacy server connects");
    let result = runtime()
        .block_on(bridge.execute_tool(&lca_protocol::ToolCall {
            call_id: "call-767".to_string(),
            name: "mcp__legacy__echo".to_string(),
            arguments: "{}".to_string(),
            parent_call_id: None,
        }))
        .expect("the call answers");
    assert_eq!(result.content, "legacy answer");
    let requests = server.requests();
    let methods: Vec<String> = requests.iter().map(method_of).collect();
    assert_eq!(
        methods,
        vec![
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call"
        ]
    );
    for request in &requests {
        assert_eq!(request.header("mcp-method"), None);
        assert!(!request.body.windows(6).any(|w| w == b"\"_meta\""));
    }
    let _ = reject;
}
