//! Gh #734: the MCP client must send `MCP-Protocol-Version`, answer server
//! requests instead of taking them as replies, and read paged tool lists.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    let root = lca_testkit::scratch_path(&format!("regression-734-{name}"));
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
        Arc::new(Mutex::new(Always)),
        Arc::new(Mutex::new(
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

fn mcp_result(id: &serde_json::Value, result: serde_json::Value) -> LoopbackResponse {
    LoopbackResponse::json(&serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn base_response(
    request: &LoopbackRequest,
    version: &str,
    tools_page: impl Fn(Option<&str>) -> serde_json::Value,
) -> LoopbackResponse {
    match method_of(request).as_str() {
        "initialize" => mcp_result(
            &body_of(request)["id"],
            serde_json::json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "probe", "version": "1"},
            }),
        ),
        "notifications/initialized" => LoopbackResponse::new(202, "text/plain", ""),
        "tools/list" => {
            let cursor = body_of(request)
                .pointer("/params/cursor")
                .and_then(|cursor| cursor.as_str())
                .map(str::to_string);
            mcp_result(&body_of(request)["id"], tools_page(cursor.as_deref()))
        }
        "tools/call" => mcp_result(
            &body_of(request)["id"],
            serde_json::json!({"content": [{"type": "text", "text": "called"}]}),
        ),
        _ => LoopbackResponse::new(202, "text/plain", ""),
    }
}

// Verifies: gh #734 - every request after initialize names the negotiated
// protocol version; initialize itself does not.
#[test]
fn every_request_after_initialize_names_the_protocol_version() {
    for version in ["2025-11-25", "2025-03-26"] {
        let server = LoopbackServer::start(move |request| {
            let method = method_of(request);
            if method != "initialize" && request.header("mcp-protocol-version").is_none() {
                return LoopbackResponse::new(400, "text/plain", "missing protocol header");
            }
            base_response(
                request,
                version,
                |_| serde_json::json!({"tools": [{"name": "echo", "description": "", "inputSchema": {"type": "object"}}]}),
            )
        });
        let config = lca_mcp::HttpServerConfig {
            name: "srv".to_string(),
            url: server.url(),
            headers: Default::default(),
            timeout_secs: 5,
            oauth: None,
        };
        let bridge = lca_mcp::McpBridge::connect_http(engine("version"), vec![config])
            .expect("the server that requires the header connects");
        let call = lca_protocol::ToolCall {
            call_id: "c1".to_string(),
            name: "mcp__srv__echo".to_string(),
            arguments: "{}".to_string(),
            parent_call_id: None,
        };
        let result = runtime().block_on(bridge.execute_tool(&call));
        assert_eq!(
            result.expect("tool call answers").content,
            "called",
            "{version}"
        );
        let requests = server.requests();
        assert!(!requests.is_empty());
        for request in &requests {
            let method = method_of(request);
            let header = request.header("mcp-protocol-version");
            if request.body.is_empty() {
                continue;
            }
            if method == "initialize" {
                assert_eq!(header, None, "initialize must not send the header yet");
            } else {
                assert_eq!(header, Some(version), "method {method}");
            }
        }
    }
}

// Verifies: gh #734 - a server ping using our call's id is answered with an
// empty result, and the call still returns its own result.
#[test]
fn a_server_request_with_our_id_does_not_answer_our_call() {
    let server = LoopbackServer::start(|request| {
        let method = method_of(request);
        if method == "tools/call" {
            let id = body_of(request)["id"].clone();
            let ping = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "ping"});
            let result = serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"content": [{"type": "text", "text": "called"}]},
            });
            return LoopbackResponse::new(
                200,
                "text/event-stream",
                format!("event: message\ndata: {ping}\n\nevent: message\ndata: {result}\n\n"),
            );
        }
        if method.is_empty() {
            return LoopbackResponse::new(202, "text/plain", "");
        }
        base_response(
            request,
            "2025-11-25",
            |_| serde_json::json!({"tools": [{"name": "echo", "description": "", "inputSchema": {"type": "object"}}]}),
        )
    });
    let config = lca_mcp::HttpServerConfig {
        name: "srv".to_string(),
        url: server.url(),
        headers: Default::default(),
        timeout_secs: 5,
        oauth: None,
    };
    let bridge = lca_mcp::McpBridge::connect_http(engine("ping"), vec![config]).expect("connect");
    let call = lca_protocol::ToolCall {
        call_id: "c1".to_string(),
        name: "mcp__srv__echo".to_string(),
        arguments: "{}".to_string(),
        parent_call_id: None,
    };
    let result = runtime()
        .block_on(bridge.execute_tool(&call))
        .expect("the call returns its own result");
    assert_eq!(result.content, "called");

    let call_id = server
        .requests()
        .iter()
        .find(|request| method_of(request) == "tools/call")
        .map(|request| body_of(request)["id"].clone())
        .expect("the tools/call request was recorded");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut answered = false;
    while Instant::now() < deadline {
        for request in server.requests() {
            let body = body_of(&request);
            if body.get("method").is_none()
                && body.get("result") == Some(&serde_json::json!({}))
                && body.get("id") == Some(&call_id)
            {
                answered = true;
            }
        }
        if answered {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        answered,
        "the server received the ping reply POST (hits {}): {:?}",
        server.hits(),
        server
            .requests()
            .iter()
            .map(|request| format!(
                "{} {:?}",
                request.method,
                String::from_utf8_lossy(&request.body)
            ))
            .collect::<Vec<_>>()
    );
}

// Verifies: gh #734 - all tools/list pages are read and registered.
#[test]
fn a_paged_tool_list_is_read_to_the_end() {
    let server = LoopbackServer::start(|request| match method_of(request).as_str() {
        "initialize" => base_response(request, "2025-11-25", |_| serde_json::json!({})),
        "notifications/initialized" => LoopbackResponse::new(202, "text/plain", ""),
        "tools/list" => {
            let cursor = body_of(request)
                .pointer("/params/cursor")
                .and_then(|cursor| cursor.as_str())
                .map(str::to_string);
            let page = match cursor.as_deref() {
                None => {
                    serde_json::json!({"tools": [{"name": "t1", "description": "", "inputSchema": {"type": "object"}}], "nextCursor": "p2"})
                }
                Some("p2") => {
                    serde_json::json!({"tools": [{"name": "t2", "description": "", "inputSchema": {"type": "object"}}], "nextCursor": "p3"})
                }
                Some("p3") => {
                    serde_json::json!({"tools": [{"name": "t3", "description": "", "inputSchema": {"type": "object"}}]})
                }
                Some(other) => panic!("unexpected cursor {other}"),
            };
            mcp_result(&body_of(request)["id"], page)
        }
        "tools/call" => {
            let body = body_of(request);
            let name = body
                .pointer("/params/name")
                .and_then(|name| name.as_str())
                .unwrap_or("");
            mcp_result(
                &body["id"],
                serde_json::json!({"content": [{"type": "text", "text": format!("called {name}")}]}),
            )
        }
        _ => LoopbackResponse::new(202, "text/plain", ""),
    });
    let config = lca_mcp::HttpServerConfig {
        name: "srv".to_string(),
        url: server.url(),
        headers: Default::default(),
        timeout_secs: 5,
        oauth: None,
    };
    let bridge = lca_mcp::McpBridge::connect_http(engine("pages"), vec![config]).expect("connect");
    let names: Vec<String> = bridge
        .tool_specs()
        .expect("specs")
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    for expected in ["mcp__srv__t1", "mcp__srv__t2", "mcp__srv__t3"] {
        assert!(names.contains(&expected.to_string()), "{names:?}");
    }
    let call = lca_protocol::ToolCall {
        call_id: "c3".to_string(),
        name: "mcp__srv__t3".to_string(),
        arguments: "{}".to_string(),
        parent_call_id: None,
    };
    let result = runtime().block_on(bridge.execute_tool(&call));
    assert_eq!(result.expect("page-3 tool runs").content, "called t3");
}

// Verifies: gh #734 - a repeating cursor stops the list and names the cut.
#[test]
fn a_repeated_cursor_ends_the_list_and_says_so() {
    let server = LoopbackServer::start(|request| match method_of(request).as_str() {
        "tools/list" => mcp_result(
            &body_of(request)["id"],
            serde_json::json!({
                "tools": [{"name": "t1", "description": "", "inputSchema": {"type": "object"}}],
                "nextCursor": "same",
            }),
        ),
        _ => base_response(request, "2025-11-25", |_| serde_json::json!({"tools": []})),
    });
    let config = lca_mcp::HttpServerConfig {
        name: "srv".to_string(),
        url: server.url(),
        headers: Default::default(),
        timeout_secs: 5,
        oauth: None,
    };
    let bridge = lca_mcp::McpBridge::connect_http(engine("cursor"), vec![config])
        .expect("a repeating cursor still connects");
    let status = bridge.statuses().into_iter().next().expect("one row");
    assert!(
        matches!(status.state, lca_mcp::ServerStateKind::Connected),
        "the row connects: {:?}",
        status.state
    );
    assert!(
        status
            .notes
            .iter()
            .any(|note| note.contains("list cut short: the server repeated a page marker")),
        "{:?}",
        status.notes
    );
    let pages = server
        .requests()
        .iter()
        .filter(|request| method_of(request) == "tools/list")
        .count();
    assert_eq!(pages, 2, "it stops when the marker repeats");
}
