//! Gh #786: configured MCP servers offer their tools in an `lca acp` session.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lca_testkit::{LoopbackRequest, LoopbackResponse, LoopbackServer};

fn mcp_handler_with_tool_probe(request: &LoopbackRequest) -> LoopbackResponse {
    let body: serde_json::Value =
        serde_json::from_slice(&request.body).unwrap_or(serde_json::Value::Null);
    let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
    match body.get("method").and_then(|value| value.as_str()) {
        Some("initialize") => LoopbackResponse::json(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2025-11-25",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mock", "version": "0.1.0"}
            }
        })),
        Some("tools/list") => {
            // Slow enough that a first prompt without the startup wait would
            // send its request before the tool list lands.
            std::thread::sleep(Duration::from_millis(150));
            LoopbackResponse::json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"tools": [{
                    "name": "probe",
                    "description": "probe tool",
                    "inputSchema": {"type": "object", "properties": {}}
                }]}
            }))
        }
        _ => LoopbackResponse::new(202, "application/json", ""),
    }
}

fn write_mcp_config(box_: &Sandbox, url: &str) {
    let path = box_.home.join(".lca/mcp.json");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &path,
        json!({"mcpServers": {"remote": {"url": url, "exposure": "direct"}}}).to_string(),
    )
    .expect("mcp.json");
}

// Verifies: gh #786 - a configured MCP server's tools are in the first model
// request of an ACP session and still offered on a later turn.
#[test]
fn a_configured_mcp_server_offers_its_tools_in_an_editor_session() {
    let runtime = rt();
    let server = LoopbackServer::start(mcp_handler_with_tool_probe);
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text("first")),
        Reply::Sse(sse_text("second")),
    ]));
    let box_ = sandbox("acp-mcp");
    box_.approve_loopback_net(json!({}));
    write_mcp_config(&box_, &format!("{}/mcp", server.url()));
    let mut client = AcpClient::spawn(&box_, &mock, &["--yolo"]);
    client.initialize();
    let session_id = client.new_session(&box_);

    for turn in 0..2 {
        let id = client.request(
            "session/prompt",
            json!({"sessionId": session_id, "prompt": [{"type": "text", "text": "hi"}]}),
        );
        let response = client.response(id);
        assert_eq!(
            response["result"]["stopReason"], "end_turn",
            "turn {turn}: {response}"
        );
    }

    let bodies = mock.bodies();
    for (turn, body) in bodies.iter().enumerate().take(2) {
        assert!(
            body.contains("mcp__remote__probe"),
            "turn {turn} offers the MCP tool: {body}"
        );
    }
    let (status, _) = client.finish();
    assert!(status.success(), "stderr: {}", client.stderr_text());
}

// Verifies: gh #786 - a server still connecting after the 10-second startup
// wait is omitted from the first request and offered by a later turn once it
// lands.
#[test]
fn a_still_starting_mcp_server_is_omitted_then_offered_on_a_later_turn() {
    let release = Arc::new(AtomicBool::new(false));
    let listed = Arc::new(AtomicBool::new(false));
    let release_for_server = release.clone();
    let listed_for_server = listed.clone();
    let server = LoopbackServer::start(move |request: &LoopbackRequest| {
        let body: serde_json::Value =
            serde_json::from_slice(&request.body).unwrap_or(serde_json::Value::Null);
        if body.get("method").and_then(|value| value.as_str()) == Some("tools/list") {
            let deadline = Instant::now() + Duration::from_secs(25);
            while !release_for_server.load(Ordering::SeqCst) {
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            listed_for_server.store(true, Ordering::SeqCst);
        }
        mcp_handler_with_tool_probe(request)
    });
    let runtime = rt();
    let mock = runtime.block_on(start_mock(
        (0..8)
            .map(|_| Reply::Sse(sse_text("ok")))
            .collect::<Vec<_>>(),
    ));
    let box_ = sandbox("acp-mcp-late");
    box_.approve_loopback_net(json!({}));
    write_mcp_config(&box_, &format!("{}/mcp", server.url()));
    let mut client = AcpClient::spawn(&box_, &mock, &["--yolo"]);
    client.initialize();
    let session_id = client.new_session(&box_);

    let first = client.request(
        "session/prompt",
        json!({"sessionId": session_id, "prompt": [{"type": "text", "text": "one"}]}),
    );
    let response = client.response(first);
    assert_eq!(response["result"]["stopReason"], "end_turn", "{response}");
    assert!(
        !mock.bodies()[0].contains("mcp__remote"),
        "the late server is omitted from the first request: {}",
        mock.bodies()[0]
    );
    let stderr = client.stderr_text();
    assert!(
        stderr.contains("remote still connecting; their tools appear once they land"),
        "stderr names the still-connecting server: {stderr}"
    );

    release.store(true, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !listed.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "tools/list was never answered");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(500));

    let mut offered = false;
    for _ in 0..5 {
        let before = mock.bodies().len();
        let id = client.request(
            "session/prompt",
            json!({"sessionId": session_id, "prompt": [{"type": "text", "text": "later"}]}),
        );
        let response = client.response(id);
        assert_eq!(response["result"]["stopReason"], "end_turn", "{response}");
        let bodies = mock.bodies();
        if bodies.len() > before && bodies[before].contains("mcp__remote__probe") {
            offered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(offered, "the landed server is offered from a later turn");
    let (status, _) = client.finish();
    assert!(status.success(), "stderr: {}", client.stderr_text());
}

// Verifies: gh #786 - `session/cancel` during the startup wait ends the turn
// as `cancelled` without calling the model.
#[test]
fn session_cancel_during_the_mcp_wait_ends_as_cancelled() {
    let server = LoopbackServer::start(|request: &LoopbackRequest| {
        let body: serde_json::Value =
            serde_json::from_slice(&request.body).unwrap_or(serde_json::Value::Null);
        if body.get("method").and_then(|value| value.as_str()) == Some("tools/list") {
            std::thread::sleep(Duration::from_secs(12));
        }
        mcp_handler_with_tool_probe(request)
    });
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![]));
    let box_ = sandbox("acp-mcp-cancel");
    box_.approve_loopback_net(json!({}));
    write_mcp_config(&box_, &format!("{}/mcp", server.url()));
    let mut client = AcpClient::spawn(&box_, &mock, &["--yolo"]);
    client.initialize();
    let session_id = client.new_session(&box_);
    let started = Instant::now();
    let id = client.request(
        "session/prompt",
        json!({"sessionId": session_id, "prompt": [{"type": "text", "text": "hi"}]}),
    );
    std::thread::sleep(Duration::from_millis(300));
    client.notify("session/cancel", json!({"sessionId": session_id}));
    let response = client.response(id);
    assert_eq!(
        response["result"]["stopReason"], "cancelled",
        "the cancel during the wait answers cancelled: {response}"
    );
    assert_eq!(mock.request_count(), 0, "the model was never called");
    if let Some(log) = common::find_session_log(&box_.state_dir()) {
        let text = std::fs::read_to_string(&log).expect("read session log");
        assert!(
            !text.contains(r#""content":"hi""#),
            "a turn cancelled during the wait never sends its input to the session: {text}"
        );
    }
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the wait is bounded"
    );
    let (status, _) = client.finish();
    assert!(status.success(), "stderr: {}", client.stderr_text());
}
