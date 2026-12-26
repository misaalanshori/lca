//! gh #730: cancelling a turn releases a running MCP tool call, tells the
//! server with `notifications/cancelled`, and leaves the server and its session
//! usable for the next call.
//!
//! The HTTP rows drive a real `LoopbackServer` (gh #753) through the bridge;
//! the stdio row drives the real `probe-mcp-server.py` fixture. Every wait is
//! bounded, and the cancel budget (1 s) is the product promise being pinned.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::sandbox;
use lca_ext_abi::ExtensionDispatch;
use lca_mcp::McpBridge;
use lca_mcp::config::{EntryKind, McpExposure, ServerEntry, ServerSource};
use lca_protocol::ToolResultStatus;
use lca_testkit::{LoopbackResponse, LoopbackServer};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

fn call(
    bridge: &McpBridge,
    tool: &str,
    arguments: &str,
) -> Result<lca_protocol::ToolResult, String> {
    runtime()
        .block_on(bridge.execute_tool(&lca_protocol::ToolCall {
            call_id: "call-730".to_string(),
            name: tool.to_string(),
            arguments: arguments.to_string(),
            parent_call_id: None,
        }))
        .map_err(|err| format!("{err:?}"))
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A minimal MCP-over-HTTP server: answers handshake/list and a `slow` tool
/// that sleeps; the `initialize` answer mints a session id.
fn mcp_server(delay: Duration) -> LoopbackServer {
    LoopbackServer::start(move |request| {
        let body: serde_json::Value =
            serde_json::from_slice(&request.body).unwrap_or(serde_json::Value::Null);
        let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
        let method = body
            .get("method")
            .and_then(|method| method.as_str())
            .unwrap_or_default();
        let response = match method {
            "initialize" => serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "cancel-mock", "version": "0.1.0"},
                },
            }),
            "tools/list" => serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [{
                        "name": "slow",
                        "description": "answers after a delay",
                        "inputSchema": {"type": "object", "properties": {}},
                    }],
                },
            }),
            "tools/call" => {
                std::thread::sleep(delay);
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"content": [{"type": "text", "text": "slow answer"}]},
                })
            }
            _ => serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {}}),
        };
        let answer = LoopbackResponse::json(&response);
        if method == "initialize" {
            answer.with_header("Mcp-Session-Id", "cancel-session-1")
        } else {
            answer
        }
    })
}

fn http_server(name: &str, url: String) -> lca_mcp::HttpServerConfig {
    lca_mcp::HttpServerConfig {
        name: name.to_string(),
        url,
        headers: Default::default(),
        timeout_secs: 10,
        oauth: None,
    }
}

fn tools_call_count(server: &LoopbackServer) -> usize {
    server
        .requests()
        .iter()
        .filter(|request| {
            String::from_utf8_lossy(&request.body).contains("\"method\":\"tools/call\"")
        })
        .count()
}

// Verifies: gh #730 - cancelling one bridge on a shared HTTP server releases
// only its own call; the other bridge's call keeps running and returns its
// answer.
#[test]
fn cancelling_one_session_leaves_the_other_ones_call_running() {
    let server = mcp_server(Duration::from_millis(1500));
    let url = format!("{}/mcp", server.url());
    let first = Arc::new(
        McpBridge::connect_http(
            sandbox("tool-cancel-first", lca_mcp::manifest_grants()),
            vec![http_server("first", url.clone())],
        )
        .expect("first bridge"),
    );
    let second = Arc::new(
        McpBridge::connect_http(
            sandbox("tool-cancel-second", lca_mcp::manifest_grants()),
            vec![http_server("second", url)],
        )
        .expect("second bridge"),
    );

    let (first_tx, first_rx) = mpsc::channel();
    let (second_tx, second_rx) = mpsc::channel();
    let first_call = {
        let first = Arc::clone(&first);
        std::thread::spawn(move || {
            let _ = first_tx.send(call(&first, "mcp__first__slow", "{}"));
        })
    };
    let second_call = {
        let second = Arc::clone(&second);
        std::thread::spawn(move || {
            let _ = second_tx.send(call(&second, "mcp__second__slow", "{}"));
        })
    };

    wait_for("both tools/call requests at the server", || {
        tools_call_count(&server) >= 2
    });
    let cancelled_at = Instant::now();
    ExtensionDispatch::interrupt(first.as_ref());

    let first_result = first_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("the cancelled call returns within 1 s")
        .expect("a cancelled call is a tool result, not a dispatch error");
    assert!(
        cancelled_at.elapsed() < Duration::from_secs(1),
        "the first call ended within 1 s: {:?}",
        cancelled_at.elapsed()
    );
    assert_eq!(first_result.status, ToolResultStatus::Error);
    assert_eq!(first_result.content, "cancelled by the user");

    let second_result = second_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the other session's call finishes")
        .expect("the other session's call answers");
    assert_eq!(second_result.status, ToolResultStatus::Ok);
    assert_eq!(second_result.content, "slow answer");
    let _ = first_call.join();
    let _ = second_call.join();
}

// Verifies: gh #730 - a cancel while a server is still connecting does not end
// the handshake: the row lands connected.
#[test]
fn a_cancel_leaves_a_connecting_server_alone() {
    let server = LoopbackServer::start(move |request| {
        let body: serde_json::Value =
            serde_json::from_slice(&request.body).unwrap_or(serde_json::Value::Null);
        let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
        let method = body
            .get("method")
            .and_then(|method| method.as_str())
            .unwrap_or_default();
        let response = match method {
            "initialize" => {
                std::thread::sleep(Duration::from_millis(1000));
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "slow-connect", "version": "0.1.0"},
                    },
                })
            }
            "tools/list" => serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"tools": [{
                    "name": "slow",
                    "description": "tool",
                    "inputSchema": {"type": "object"},
                }]},
            }),
            _ => serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {}}),
        };
        LoopbackResponse::json(&response)
    });
    let entry = ServerEntry {
        name: "slow".to_string(),
        kind: EntryKind::Http {
            url: format!("{}/mcp", server.url()),
            headers: Default::default(),
            timeout_secs: 10,
            oauth: None,
        },
        enabled: true,
        exposure: McpExposure::Direct,
        tool_exposure: Vec::new(),
        description: String::new(),
        source: ServerSource::User,
    };
    let caps = sandbox("tool-cancel-connect", lca_mcp::manifest_grants());
    let manager = lca_mcp::McpManager::load(
        caps,
        lca_testkit::scratch_path("tool-cancel-connect-mcp.json"),
        None,
        vec![entry],
    );
    wait_for("the initialize request at the server", || {
        !server.requests().is_empty()
    });
    ExtensionDispatch::interrupt(manager.bridge().as_ref());
    let pending = manager.wait_until_settled(Duration::from_secs(5));
    assert!(pending.is_empty(), "the slow server lands: {pending:?}");
    let state = manager.bridge().statuses().remove(0).state;
    assert!(
        matches!(state, lca_mcp::ServerStateKind::Connected),
        "the connecting server still lands connected: {state:?}"
    );
}

// Verifies: gh #730 - a call queued behind a running call is not sent after a
// cancel: one cancel covers both calls in the turn.
#[test]
fn a_call_that_waits_behind_a_cancelled_one_is_not_sent() {
    let server = mcp_server(Duration::from_millis(2000));
    let bridge = Arc::new(
        McpBridge::connect_http(
            sandbox("tool-cancel-queue", lca_mcp::manifest_grants()),
            vec![http_server("remote", format!("{}/mcp", server.url()))],
        )
        .expect("bridge"),
    );
    let (first_tx, first_rx) = mpsc::channel();
    let (second_tx, second_rx) = mpsc::channel();
    let first = {
        let bridge = Arc::clone(&bridge);
        std::thread::spawn(move || {
            let _ = first_tx.send(call(&bridge, "mcp__remote__slow", "{}"));
        })
    };
    wait_for("the first tools/call at the server", || {
        tools_call_count(&server) == 1
    });
    let second = {
        let bridge = Arc::clone(&bridge);
        std::thread::spawn(move || {
            let _ = second_tx.send(call(&bridge, "mcp__remote__slow", "{}"));
        })
    };
    // Let the second call reach the session lock and wait behind the first.
    std::thread::sleep(Duration::from_millis(100));
    ExtensionDispatch::interrupt(bridge.as_ref());

    for (name, rx) in [("first", first_rx), ("second", second_rx)] {
        let result = rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap_or_else(|_| panic!("the {name} call returns within 1 s"))
            .expect("a cancelled call is a tool result");
        assert_eq!(result.status, ToolResultStatus::Error, "{name}");
        assert_eq!(result.content, "cancelled by the user", "{name}");
    }
    // Give a buggy queued call time to write; the assertion is the absence.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        tools_call_count(&server),
        1,
        "the queued call was never sent: {:?}",
        server.requests()
    );
    let _ = first.join();
    let _ = second.join();
}

fn python3_available() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
}

// Verifies: gh #730 - a stdio call sleeping inside the real probe fixture is
// released by an interrupt within 1 s.
#[test]
fn a_stdio_call_is_released_by_an_interrupt() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let mut env = std::collections::BTreeMap::new();
    env.insert("LCA_PROBE_CALL_DELAY".to_string(), "10".to_string());
    let entry = ServerEntry {
        name: "probe".to_string(),
        kind: EntryKind::Stdio {
            command: "python3".to_string(),
            args: vec![
                fixture("probe-mcp-server.py")
                    .to_string_lossy()
                    .into_owned(),
            ],
            cwd: None,
            env,
        },
        enabled: true,
        exposure: McpExposure::Direct,
        tool_exposure: Vec::new(),
        description: String::new(),
        source: ServerSource::User,
    };
    let bridge = Arc::new(McpBridge::connect_managed(
        sandbox("tool-cancel-stdio", lca_mcp::manifest_grants()),
        vec![entry],
    ));
    let (tx, rx) = mpsc::channel();
    let caller = {
        let bridge = Arc::clone(&bridge);
        std::thread::spawn(move || {
            let _ = tx.send(call(&bridge, "mcp__probe__probe", "{}"));
        })
    };
    std::thread::sleep(Duration::from_millis(150));
    let cancelled_at = Instant::now();
    ExtensionDispatch::interrupt(bridge.as_ref());
    let result = rx
        .recv_timeout(Duration::from_secs(1))
        .expect("the stdio call returns within 1 s")
        .expect("a cancelled call is a tool result");
    assert!(
        cancelled_at.elapsed() < Duration::from_secs(1),
        "elapsed {:?}",
        cancelled_at.elapsed()
    );
    assert_eq!(result.status, ToolResultStatus::Error);
    assert_eq!(result.content, "cancelled by the user");
    let _ = caller.join();
}
