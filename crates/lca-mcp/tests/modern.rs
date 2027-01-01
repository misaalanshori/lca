//! Gh #767: MCP revision 2026-07-28 over HTTP and stdio.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::sandbox;
use lca_ext_abi::ExtensionDispatch;
use lca_mcp::McpBridge;
use lca_mcp::ServerConfig;
use lca_protocol::ToolResultStatus;
use lca_testkit::{LoopbackRequest, LoopbackResponse, LoopbackServer};

fn http_server(server: &LoopbackServer) -> lca_mcp::HttpServerConfig {
    lca_mcp::HttpServerConfig {
        name: "remote".to_string(),
        url: format!("{}/mcp", server.url()),
        headers: BTreeMap::new(),
        timeout_secs: 10,
        oauth: None,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn call(bridge: &McpBridge, tool: &str, arguments: serde_json::Value) -> lca_protocol::ToolResult {
    runtime()
        .block_on(bridge.execute_tool(&lca_protocol::ToolCall {
            call_id: "call-767".to_string(),
            name: tool.to_string(),
            arguments: arguments.to_string(),
            parent_call_id: None,
        }))
        .expect("the bridge returns a tool result")
}

fn modern_error(id: &serde_json::Value, code: i64, message: &str) -> LoopbackResponse {
    LoopbackResponse::json(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message},
    }))
}

/// A rejection the modern transport defines as HTTP 400 (`-32020`/`-32022`).
fn modern_reject(id: &serde_json::Value, code: i64, message: &str) -> LoopbackResponse {
    LoopbackResponse::new(
        400,
        "application/json",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": message},
        })
        .to_string(),
    )
}

fn header_value(text: &str) -> String {
    let plain = text
        .bytes()
        .all(|b| (0x20..=0x7e).contains(&b) || b == b'\t')
        && !text.starts_with([' ', '\t'])
        && !text.ends_with([' ', '\t'])
        && !(text.starts_with("=?base64?") && text.ends_with("?="));
    if plain {
        text.to_string()
    } else {
        format!(
            "=?base64?{}?=",
            lca_protocol::message::base64_encode(text.as_bytes())
        )
    }
}

/// Answer a modern request only when `_meta` and the headers agree with the
/// body; otherwise the 400 `-32020` refusal the spec defines.
fn check_modern(
    request: &LoopbackRequest,
    header_name: &str,
) -> Result<(serde_json::Value, serde_json::Value), LoopbackResponse> {
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
    let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let method = body
        .get("method")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();
    let params = body.get("params").cloned().unwrap_or_default();
    let meta = params.get("_meta").cloned().unwrap_or_default();
    let bad = |why: &str| modern_error(&id, -32020, why);
    if meta
        .get("io.modelcontextprotocol/protocolVersion")
        .and_then(|v| v.as_str())
        != Some("2026-07-28")
    {
        return Err(bad("missing protocolVersion"));
    }
    if meta
        .get("io.modelcontextprotocol/clientInfo")
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
        != Some("lca")
    {
        return Err(bad("missing clientInfo"));
    }
    if !meta
        .get("io.modelcontextprotocol/clientCapabilities")
        .is_some_and(|v| v.is_object())
    {
        return Err(bad("missing clientCapabilities"));
    }
    if request.header("mcp-protocol-version") != Some("2026-07-28") {
        return Err(bad("protocol header"));
    }
    if request.header("mcp-method") != Some(method.as_str()) {
        return Err(bad("method header"));
    }
    if request.header("mcp-session-id").is_some() {
        return Err(bad("modern sends no session id"));
    }
    match method.as_str() {
        "tools/call" => {
            if request.header("mcp-name") != params.get("name").and_then(|value| value.as_str()) {
                return Err(bad("tool name header"));
            }
            if let Some(region) = params
                .get("arguments")
                .and_then(|args| args.get("region"))
                .and_then(|value| value.as_str())
            {
                let header = format!("mcp-param-{}", header_name.to_ascii_lowercase());
                if request.header(&header) != Some(header_value(region).as_str()) {
                    return Err(bad("param header"));
                }
            }
        }
        "resources/read"
            if request.header("mcp-name") != params.get("uri").and_then(|value| value.as_str()) =>
        {
            return Err(bad("uri header"));
        }
        _ => {}
    }
    Ok((body, params))
}

fn tool_region(desc: &str, header: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "region",
        "description": desc,
        "inputSchema": {
            "type": "object",
            "properties": {
                "region": {"type": "string", "x-mcp-header": header}
            }
        }
    })
}

// Verifies: gh #767 - a legacy server that is upgraded under a live session
// is reopened in the modern era and the call it refused runs exactly once.
#[test]
fn a_server_that_changed_its_era_is_opened_again() {
    let modern = Arc::new(AtomicBool::new(false));
    let ran = Arc::new(AtomicUsize::new(0));
    let modern_for_handler = modern.clone();
    let ran_for_handler = ran.clone();
    let server = LoopbackServer::start(move |request: &LoopbackRequest| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if !modern_for_handler.load(Ordering::SeqCst) {
            return match method.as_str() {
                "initialize" => LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "upgrading", "version": "1"},
                    },
                })),
                "notifications/initialized" => LoopbackResponse::new(202, "text/plain", ""),
                "tools/list" => LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {"tools": [tool_region("answers", "Region")]},
                })),
                "tools/call" => {
                    // It answers this call in the legacy era, then upgrades.
                    modern_for_handler.store(true, Ordering::SeqCst);
                    ran_for_handler.fetch_add(1, Ordering::SeqCst);
                    LoopbackResponse::json(&serde_json::json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": {"content": [{"type": "text", "text": "legacy answer"}]},
                    }))
                }
                _ => LoopbackResponse::new(202, "text/plain", ""),
            };
        }
        if method == "initialize" {
            return modern_reject(&id, -32022, "unsupported protocol version");
        }
        let Ok((body, _params)) = check_modern(request, "Region") else {
            return modern_reject(&id, -32020, "headers and body differ");
        };
        let _ = body;
        match method.as_str() {
            "server/discover" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}},
            })),
            "tools/list" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"resultType": "complete", "tools": [tool_region("answers", "Region")]},
            })),
            "tools/call" => {
                ran_for_handler.fetch_add(1, Ordering::SeqCst);
                LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "resultType": "complete",
                        "content": [{"type": "text", "text": "modern answer"}],
                    },
                }))
            }
            _ => modern_error(&id, -32601, "method not found"),
        }
    });
    let caps = sandbox("modern-era-change", lca_mcp::manifest_grants());
    let bridge = McpBridge::connect_http(caps, vec![http_server(&server)])
        .expect("the legacy server connects");
    let first = call(&bridge, "mcp__remote__region", serde_json::json!({}));
    assert_eq!(first.content, "legacy answer");
    // The next call goes out with legacy rules while the server now speaks
    // modern; the 400 makes the bridge open again and replay it once.
    let second = call(&bridge, "mcp__remote__region", serde_json::json!({}));
    assert_eq!(second.status, ToolResultStatus::Ok, "{second:?}");
    assert_eq!(second.content, "modern answer");
    assert_eq!(
        ran.load(Ordering::SeqCst),
        2,
        "the legacy call once and the modern call once, never twice"
    );
}

// Verifies: gh #767 - a header mismatch reads the tool schemas again once and
// sends the call with the renamed header.
#[test]
fn a_header_mismatch_reads_the_tools_again_once() {
    let expected = Arc::new(Mutex::new("Region".to_string()));
    let expected_for_handler = expected.clone();
    let lists = Arc::new(AtomicUsize::new(0));
    let lists_for_handler = lists.clone();
    let server = LoopbackServer::start(move |request: &LoopbackRequest| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if method == "initialize" {
            return modern_reject(&id, -32022, "unsupported protocol version");
        }
        let header = expected_for_handler.lock().unwrap().clone();
        let Ok((_body, _params)) = check_modern(request, &header) else {
            return modern_reject(&id, -32020, "headers and body differ");
        };
        match method.as_str() {
            "server/discover" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}},
            })),
            "tools/list" => {
                let count = lists_for_handler.fetch_add(1, Ordering::SeqCst) + 1;
                if count == 1 {
                    *expected_for_handler.lock().unwrap() = "Zone".to_string();
                }
                LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {"resultType": "complete", "tools": [tool_region("answers", &header)]},
                }))
            }
            "tools/call" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "resultType": "complete",
                    "content": [{"type": "text", "text": format!("ran with {}", header)}],
                },
            })),
            _ => modern_error(&id, -32601, "method not found"),
        }
    });
    let caps = sandbox("modern-header-mismatch", lca_mcp::manifest_grants());
    let bridge = McpBridge::connect_http(caps, vec![http_server(&server)])
        .expect("the modern server connects");
    let result = call(
        &bridge,
        "mcp__remote__region",
        serde_json::json!({"region": "eu"}),
    );
    assert_eq!(result.status, ToolResultStatus::Ok, "{result:?}");
    assert_eq!(result.content, "ran with Zone");
    assert_eq!(
        lists.load(Ordering::SeqCst),
        2,
        "tools/list was read once more"
    );
}

// Verifies: gh #767 - a server question ends the call with the named sentence
// (LCA announces no elicitation capability).
#[test]
fn a_question_from_the_server_ends_the_call_by_name() {
    let make_server = |result: serde_json::Value| {
        LoopbackServer::start(move |request: &LoopbackRequest| {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
            let id = body.get("id").cloned().unwrap_or_default();
            let method = body
                .get("method")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            if method == "initialize" {
                return modern_reject(&id, -32022, "unsupported protocol version");
            }
            let Ok(_) = check_modern(request, "Region") else {
                return modern_reject(&id, -32020, "headers and body differ");
            };
            match method.as_str() {
                "server/discover" => LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}},
                })),
                "tools/list" => LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {"resultType": "complete", "tools": [tool_region("answers", "Region")]},
                })),
                "tools/call" => LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id, "result": result.clone(),
                })),
                _ => modern_error(&id, -32601, "method not found"),
            }
        })
    };
    let questioning = make_server(serde_json::json!({
        "resultType": "input_required",
        "inputRequests": [
            {"method": "elicitation/create"},
            {"method": "roots/list"},
            {"method": "elicitation/create"}
        ],
    }));
    let caps = sandbox("modern-question", lca_mcp::manifest_grants());
    let bridge = McpBridge::connect_http(caps, vec![http_server(&questioning)]).expect("connects");
    let err = runtime()
        .block_on(bridge.execute_tool(&lca_protocol::ToolCall {
            call_id: "call-767".to_string(),
            name: "mcp__remote__region".to_string(),
            arguments: "{}".to_string(),
            parent_call_id: None,
        }))
        .expect_err("the question ends the call with an error");
    let text = format!("{err:?}");
    assert!(
        text.contains(
            "MCP server asked for input that LCA cannot give: elicitation/create, roots/list"
        ),
        "{text}"
    );
}

// Verifies: gh #767 - an empty `inputRequests` repeats the call with the
// server's `requestState` and a fresh JSON-RPC id.
#[test]
fn a_repeat_carries_the_state_and_a_new_id() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let calls_for_handler = calls.clone();
    let server = LoopbackServer::start(move |request: &LoopbackRequest| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if method == "initialize" {
            return modern_reject(&id, -32022, "unsupported protocol version");
        }
        let Ok((_body, params)) = check_modern(request, "Region") else {
            return modern_reject(&id, -32020, "headers and body differ");
        };
        match method.as_str() {
            "server/discover" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}},
            })),
            "tools/list" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"resultType": "complete", "tools": [tool_region("answers", "Region")]},
            })),
            "tools/call" => {
                let mut recorded = calls_for_handler.lock().unwrap();
                recorded.push((id.clone(), params.get("requestState").cloned()));
                let answer = if recorded.len() == 1 {
                    serde_json::json!({
                        "resultType": "input_required",
                        "requestState": "state-1",
                    })
                } else {
                    serde_json::json!({
                        "resultType": "complete",
                        "content": [{"type": "text", "text": "repeated"}],
                    })
                };
                LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id, "result": answer,
                }))
            }
            _ => modern_error(&id, -32601, "method not found"),
        }
    });
    let caps = sandbox("modern-repeat", lca_mcp::manifest_grants());
    let bridge = McpBridge::connect_http(caps, vec![http_server(&server)]).expect("connects");
    let result = call(&bridge, "mcp__remote__region", serde_json::json!({}));
    assert_eq!(result.content, "repeated");
    let recorded = calls.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2, "{recorded:?}");
    assert_ne!(recorded[0].0, recorded[1].0, "a fresh id each round");
    assert!(recorded[0].1.is_none(), "the first call has no state");
    assert_eq!(
        recorded[1].1,
        Some(serde_json::json!("state-1")),
        "the repeat carries the server's state"
    );
}

// Verifies: gh #767 - a tool whose header rule is unusable is left out and
// named in the connection notes; the other tools stay.
#[test]
fn a_tool_with_an_unusable_header_rule_is_left_out_and_named() {
    let server = LoopbackServer::start(move |request: &LoopbackRequest| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if method == "initialize" {
            return modern_reject(&id, -32022, "unsupported protocol version");
        }
        let Ok((_body, _params)) = check_modern(request, "Region") else {
            return modern_reject(&id, -32020, "headers and body differ");
        };
        match method.as_str() {
            "server/discover" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}},
            })),
            "tools/list" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "resultType": "complete",
                    "tools": [
                        tool_region("good", "Region"),
                        {
                            "name": "bad",
                            "description": "unusable rule",
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "count": {"type": "number", "x-mcp-header": "Count"}
                                }
                            }
                        }
                    ]
                },
            })),
            _ => modern_error(&id, -32601, "method not found"),
        }
    });
    let caps = sandbox("modern-bad-rule", lca_mcp::manifest_grants());
    let bridge = McpBridge::connect_http(caps, vec![http_server(&server)])
        .expect("connects with the usable tool");
    let specs = bridge.tool_specs().expect("specs");
    let names: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
    assert!(names.contains(&"mcp__remote__region"), "{names:?}");
    assert!(!names.contains(&"mcp__remote__bad"), "{names:?}");
    let statuses = bridge.statuses();
    assert!(
        statuses[0]
            .notes
            .iter()
            .any(|note| note.contains("left out 1 tool: bad") && note.contains("count")),
        "the note names the tool and its fault: {:?}",
        statuses[0].notes
    );
}

// Verifies: gh #767 - cancelling a modern HTTP call closes its connection
// within 1 second and sends no cancellation notice.
#[test]
fn cancelling_a_modern_call_closes_its_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (call_seen_tx, call_seen_rx) = std::sync::mpsc::channel();
    let notice = Arc::new(AtomicBool::new(false));
    let notice_for_server = notice.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let call_seen_tx = call_seen_tx.clone();
            let notice = notice_for_server.clone();
            std::thread::spawn(move || {
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                let mut expected = None;
                loop {
                    let Ok(n) = stream.read(&mut buf) else { return };
                    if n == 0 {
                        return;
                    }
                    head.extend_from_slice(&buf[..n]);
                    if expected.is_none()
                        && let Some(at) = head.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        let text = String::from_utf8_lossy(&head[..at]).to_ascii_lowercase();
                        let len: usize = text
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse().ok())
                            .unwrap_or(0);
                        expected = Some(at + 4 + len);
                    }
                    if expected.is_some_and(|want| head.len() >= want) {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&head).into_owned();
                let body_start = text.find("\r\n\r\n").map(|at| at + 4).unwrap_or(0);
                let body: serde_json::Value =
                    serde_json::from_str(&text[body_start..]).unwrap_or_default();
                let id = body.get("id").cloned().unwrap_or_default();
                let method = body
                    .get("method")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let mut respond = |value: serde_json::Value| {
                    let payload = value.to_string();
                    let answer = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = stream.write_all(answer.as_bytes());
                    let _ = stream.flush();
                };
                if method == "initialize" {
                    respond(serde_json::json!({
                        "jsonrpc": "2.0", "id": id,
                        "error": {"code": -32022, "message": "unsupported"},
                    }));
                    return;
                }
                match method.as_str() {
                    "server/discover" => respond(serde_json::json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": {"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}},
                    })),
                    "tools/list" => respond(serde_json::json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": {"resultType": "complete", "tools": [{
                            "name": "hang",
                            "description": "never answers",
                            "inputSchema": {"type": "object", "properties": {}},
                        }]},
                    })),
                    "tools/call" => {
                        let _ = call_seen_tx.send(());
                        // Hold the connection open, reading for a notice or EOF.
                        let mut extra = Vec::new();
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                        loop {
                            match stream.read(&mut buf) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => extra.extend_from_slice(&buf[..n]),
                            }
                        }
                        if String::from_utf8_lossy(&extra).contains("notifications/cancelled") {
                            notice.store(true, Ordering::SeqCst);
                        }
                    }
                    _ => respond(serde_json::json!({
                        "jsonrpc": "2.0", "id": id, "result": {},
                    })),
                }
            });
        }
    });
    let server = lca_mcp::HttpServerConfig {
        name: "remote".to_string(),
        url: format!("http://{addr}/mcp"),
        headers: BTreeMap::new(),
        timeout_secs: 10,
        oauth: None,
    };
    let caps = sandbox("modern-cancel", lca_mcp::manifest_grants());
    let bridge =
        Arc::new(McpBridge::connect_http(caps, vec![server]).expect("the modern server connects"));
    let bridge_for_call = bridge.clone();
    let caller = std::thread::spawn(move || {
        call(&bridge_for_call, "mcp__remote__hang", serde_json::json!({}))
    });
    call_seen_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("tools/call reached the server");
    let started = Instant::now();
    ExtensionDispatch::interrupt(bridge.as_ref());
    let result = caller.join().expect("call thread");
    assert_eq!(result.status, ToolResultStatus::Error, "{result:?}");
    assert_eq!(result.content, "cancelled by the user");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the cancelled call returns within 1 s: {:?}",
        started.elapsed()
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !notice.load(Ordering::SeqCst),
        "no cancellation notice is sent in the modern era"
    );
}

// ---------------------------------------------------------------------------
// stdio
// ---------------------------------------------------------------------------

fn python3_available() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

fn modern_fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("modern-mcp-server.py")
}

fn modern_stdio(name: &str, env: &[(&str, &str)]) -> ServerConfig {
    ServerConfig {
        name: name.to_string(),
        command: "python3".to_string(),
        args: vec![modern_fixture().to_string_lossy().replace('\\', "/")],
        cwd: None,
        env: env
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
    }
}

fn start_lines(path: &PathBuf) -> usize {
    std::fs::read_to_string(path)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

// Verifies: gh #767 - a stdio server without a handshake connects in one
// process and lists/calls its tool.
#[test]
fn a_stdio_server_without_a_handshake_works_in_one_process() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let log = lca_testkit::scratch_path("lca-modern-stdio-one").join("starts.log");
    let _ = std::fs::remove_file(&log);
    let log_text = log.to_string_lossy().into_owned();
    let caps = sandbox("modern-stdio-one", lca_mcp::manifest_grants());
    let config = modern_stdio("modern", &[("LCA_MODERN_LOG", &log_text)]);
    let bridge = McpBridge::connect(caps, vec![config]).expect("modern stdio connects");
    let statuses = bridge.statuses();
    assert!(
        matches!(statuses[0].state, lca_mcp::ServerStateKind::Connected),
        "{:?}",
        statuses[0].state
    );
    assert_eq!(statuses[0].protocol.as_deref(), Some("2026-07-28"));
    let result = call(
        &bridge,
        "mcp__modern__echo",
        serde_json::json!({"text": "hi"}),
    );
    assert_eq!(result.content, "echo: hi");
    assert_eq!(start_lines(&log), 1, "one process was started");
}

// Verifies: gh #767 - a stdio server that exits after refusing is started
// once more, never a third time, and the second start skips the handshake.
#[test]
fn a_stdio_server_that_exits_after_refusing_is_started_once_more() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let log = lca_testkit::scratch_path("lca-modern-stdio-exit").join("starts.log");
    let _ = std::fs::remove_file(&log);
    let log_text = log.to_string_lossy().into_owned();
    let caps = sandbox("modern-stdio-exit", lca_mcp::manifest_grants());
    let config = modern_stdio(
        "modern",
        &[("LCA_MODERN_LOG", &log_text), ("LCA_MODERN_EXIT", "1")],
    );
    let bridge = McpBridge::connect(caps, vec![config]).expect("connects on the second process");
    assert!(matches!(
        bridge.statuses()[0].state,
        lca_mcp::ServerStateKind::Connected
    ));
    let result = call(
        &bridge,
        "mcp__modern__echo",
        serde_json::json!({"text": "again"}),
    );
    assert_eq!(result.content, "echo: again");
    assert_eq!(start_lines(&log), 2, "exactly two processes started");
}

// Verifies: gh #767 - a modern server gets no reply to its own request over
// stdio.
#[test]
fn a_modern_server_gets_no_reply_to_its_own_request() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let caps = sandbox("modern-stdio-ping", lca_mcp::manifest_grants());
    let config = modern_stdio("modern", &[("LCA_MODERN_PING", "1")]);
    let bridge = McpBridge::connect(caps, vec![config]).expect("connects");
    let result = call(
        &bridge,
        "mcp__modern__echo",
        serde_json::json!({"text": "ok"}),
    );
    assert_eq!(result.status, ToolResultStatus::Ok, "{result:?}");
    assert_eq!(result.content, "echo: ok");
}

fn named_http_server(server: &LoopbackServer, name: &str) -> lca_mcp::HttpServerConfig {
    lca_mcp::HttpServerConfig {
        name: name.to_string(),
        url: format!("{}/mcp", server.url()),
        headers: BTreeMap::new(),
        timeout_secs: 10,
        oauth: None,
    }
}

// Verifies: gh #767 / gh #734 - a modern server's 404 `-32601` on
// `resources/templates/list` means no templates and does not end the listing
// for the legacy server beside it.
#[test]
fn a_missing_method_on_a_modern_server_means_no_templates() {
    let modern = LoopbackServer::start(move |request: &LoopbackRequest| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if method == "initialize" {
            return modern_reject(&id, -32022, "unsupported protocol version");
        }
        let Ok(_) = check_modern(request, "Region") else {
            return modern_reject(&id, -32020, "headers and body differ");
        };
        match method.as_str() {
            "server/discover" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "supportedVersions": ["2026-07-28"],
                    "capabilities": {"resources": {}, "tools": {}},
                },
            })),
            "tools/list" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"resultType": "complete", "tools": []},
            })),
            "resources/templates/list" => LoopbackResponse::new(
                404,
                "application/json",
                modern_error(&id, -32601, "method not found").body,
            ),
            _ => modern_error(&id, -32601, "method not found"),
        }
    });
    let legacy = LoopbackServer::start(move |request: &LoopbackRequest| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        match method.as_str() {
            "initialize" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"resources": {}, "tools": {}},
                    "serverInfo": {"name": "legacy", "version": "1"},
                },
            })),
            "notifications/initialized" => LoopbackResponse::new(202, "text/plain", ""),
            "tools/list" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"tools": []},
            })),
            "resources/templates/list" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"resourceTemplates": [{
                    "uriTemplate": "legacy://{name}",
                    "name": "legacy-template",
                }]},
            })),
            _ => LoopbackResponse::new(202, "text/plain", ""),
        }
    });
    let broken = LoopbackServer::start(move |request: &LoopbackRequest| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if method == "initialize" {
            return modern_reject(&id, -32022, "unsupported protocol version");
        }
        let Ok(_) = check_modern(request, "Region") else {
            return modern_reject(&id, -32020, "headers and body differ");
        };
        match method.as_str() {
            "server/discover" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "supportedVersions": ["2026-07-28"],
                    "capabilities": {"resources": {}, "tools": {}},
                },
            })),
            "tools/list" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"resultType": "complete", "tools": []},
            })),
            "resources/templates/list" => LoopbackResponse::new(500, "text/plain", "server broke"),
            _ => modern_error(&id, -32601, "method not found"),
        }
    });
    let caps = sandbox("modern-no-templates", lca_mcp::manifest_grants());
    let bridge = McpBridge::connect_http(
        caps,
        vec![
            named_http_server(&modern, "modern"),
            named_http_server(&legacy, "legacy"),
            named_http_server(&broken, "broken"),
        ],
    )
    .expect("all three servers connect");
    let result = call(&bridge, lca_mcp::LIST_TEMPLATES_TOOL, serde_json::json!({}));
    assert_eq!(result.status, ToolResultStatus::Ok, "{result:?}");
    let answer: serde_json::Value = serde_json::from_str(&result.content).expect("json");
    let templates = answer["templates"].as_array().expect("templates array");
    assert!(
        templates
            .iter()
            .any(|row| row["uri_template"] == "legacy://{name}"),
        "the legacy server's templates are listed: {answer}"
    );
    assert!(
        templates.iter().all(|row| row["server"] != "modern"),
        "{answer}"
    );
    let errors = answer["errors"].as_array().expect("errors array");
    assert_eq!(errors.len(), 1, "one line for the failed server: {answer}");
    assert!(
        errors[0].as_str().expect("text").contains("broken"),
        "{errors:?}"
    );
    assert!(
        !answer.to_string().contains("MCP server \"modern\""),
        "{answer}"
    );

    let modern_only = McpBridge::connect_http(
        sandbox("modern-no-templates-only", lca_mcp::manifest_grants()),
        vec![named_http_server(&modern, "modern")],
    )
    .expect("the modern server connects");
    let result = call(
        &modern_only,
        lca_mcp::LIST_TEMPLATES_TOOL,
        serde_json::json!({}),
    );
    assert_eq!(result.status, ToolResultStatus::Ok, "{result:?}");
    let answer: serde_json::Value = serde_json::from_str(&result.content).expect("json");
    assert_eq!(answer["templates"], serde_json::json!([]), "{answer}");
}

// Verifies: gh #767 - a 401 on `tools/list` is the sign-in state, not failure.
#[test]
fn a_401_on_the_tool_list_is_needs_sign_in() {
    let server = LoopbackServer::start(move |request: &LoopbackRequest| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if method == "initialize" {
            return modern_reject(&id, -32022, "unsupported protocol version");
        }
        let Ok(_) = check_modern(request, "Region") else {
            return modern_reject(&id, -32020, "headers and body differ");
        };
        match method.as_str() {
            "server/discover" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}},
            })),
            "tools/list" => LoopbackResponse::new(401, "application/json", "unauthorized")
                .with_header("WWW-Authenticate", "Bearer"),
            _ => modern_error(&id, -32601, "method not found"),
        }
    });
    let caps = sandbox("modern-tools-401", lca_mcp::manifest_grants());
    let entry = lca_mcp::config::ServerEntry {
        name: "remote".to_string(),
        kind: lca_mcp::config::EntryKind::Http {
            url: format!("{}/mcp", server.url()),
            headers: Default::default(),
            timeout_secs: 10,
            oauth: None,
        },
        enabled: true,
        exposure: lca_mcp::config::McpExposure::Direct,
        tool_exposure: Vec::new(),
        description: String::new(),
        source: lca_mcp::config::ServerSource::User,
    };
    let bridge = McpBridge::connect_managed(caps, vec![entry]);
    let statuses = bridge.statuses();
    assert_eq!(statuses.len(), 1);
    assert!(
        matches!(
            &statuses[0].state,
            lca_mcp::ServerStateKind::NeedsSignIn(detail)
                if detail.contains("requires sign-in")
        ),
        "a 401 on tools/list is needs-sign-in: {:?}",
        statuses[0].state
    );
}

// Verifies: gh #767 - the first answer after a change of era passes through
// the modern result checks, so `input_required` is refused by name.
#[test]
fn an_answer_after_a_change_of_era_is_still_checked() {
    let modern = Arc::new(AtomicBool::new(false));
    let modern_for_handler = modern.clone();
    let server = LoopbackServer::start(move |request: &LoopbackRequest| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if !modern_for_handler.load(Ordering::SeqCst) {
            return match method.as_str() {
                "initialize" => LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "upgrading", "version": "1"},
                    },
                })),
                "notifications/initialized" => LoopbackResponse::new(202, "text/plain", ""),
                "tools/list" => LoopbackResponse::json(&serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {"tools": [{
                        "name": "answer",
                        "description": "answers",
                        "inputSchema": {"type": "object", "properties": {}},
                    }]},
                })),
                "tools/call" => {
                    modern_for_handler.store(true, Ordering::SeqCst);
                    modern_reject(&id, -32022, "unsupported protocol version")
                }
                _ => LoopbackResponse::new(202, "text/plain", ""),
            };
        }
        if method == "initialize" {
            return modern_reject(&id, -32022, "unsupported protocol version");
        }
        let Ok(_) = check_modern(request, "Region") else {
            return modern_reject(&id, -32020, "headers and body differ");
        };
        match method.as_str() {
            "server/discover" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}},
            })),
            "tools/call" => LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "resultType": "input_required",
                    "inputRequests": [{"method": "elicitation/create"}],
                },
            })),
            _ => modern_error(&id, -32601, "method not found"),
        }
    });
    let caps = sandbox("modern-era-check", lca_mcp::manifest_grants());
    let bridge = McpBridge::connect_http(caps, vec![http_server(&server)]).expect("connects");
    let err = runtime()
        .block_on(bridge.execute_tool(&lca_protocol::ToolCall {
            call_id: "call-767".to_string(),
            name: "mcp__remote__answer".to_string(),
            arguments: "{}".to_string(),
            parent_call_id: None,
        }))
        .expect_err("the answer after the era change is checked");
    let text = format!("{err:?}");
    assert!(
        text.contains("MCP server asked for input that LCA cannot give: elicitation/create"),
        "{text}"
    );
}
