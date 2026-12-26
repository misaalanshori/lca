//! Gh #730: cancelling a turn must stop a running MCP tool call promptly,
//! tell the server with `notifications/cancelled`, record no extension error,
//! and leave the next turn working on the same bridge.
//!
//! The row drives the real `Agent` turn loop and the real `lca-mcp` bridge
//! against a loopback HTTP server whose first `tools/call` sleeps 10 s. The
//! second call answers at once.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lca_core::{
    Agent, AgentConfig, ExtensionRegistry, StopReason, TurnEvent, TurnOutcome, TurnSink, TurnStatus,
};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{Record, ToolResultStatus};
use lca_session::{SessionStore, ViewMode};
use lca_testkit::{FakeProvider, LoopbackRequest, LoopbackResponse, LoopbackServer, fake_usage};

#[derive(Default)]
struct CollectingSink {
    events: Vec<TurnEvent>,
}

impl TurnSink for CollectingSink {
    fn on_event(&mut self, event: TurnEvent) {
        self.events.push(event);
    }
}

struct Allow;

impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = lca_testkit::scratch_path(name);
    for part in [
        "project",
        "workspace",
        "private",
        "config",
        "data/tmp/session",
        "data/sessions",
    ] {
        std::fs::create_dir_all(dir.join(part)).expect("mkdir");
    }
    dir
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn mcp_server() -> LoopbackServer {
    let calls = Arc::new(AtomicUsize::new(0));
    LoopbackServer::start(move |request: &LoopbackRequest| {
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
                    "serverInfo": {"name": "slow-mcp", "version": "0.1.0"},
                },
            }),
            "tools/list" => serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"tools": [{
                    "name": "slow",
                    "description": "Returns after 10 s the first time.",
                    "inputSchema": {"type": "object", "properties": {}},
                }]},
            }),
            "tools/call" => {
                let nth = calls.fetch_add(1, Ordering::SeqCst);
                if nth == 0 {
                    std::thread::sleep(Duration::from_secs(10));
                }
                let text = if nth == 0 {
                    "late answer"
                } else {
                    "second answer"
                };
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"content": [{"type": "text", "text": text}]},
                })
            }
            _ => serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {}}),
        };
        let answer = LoopbackResponse::json(&response);
        if method == "initialize" {
            answer.with_header("Mcp-Session-Id", "regression-730-session")
        } else {
            answer
        }
    })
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

struct Running {
    server: LoopbackServer,
    cancel: lca_tools::CancelFlag,
    first: mpsc::Receiver<(TurnOutcome, Vec<TurnEvent>, bool)>,
    go: mpsc::Sender<()>,
    second: mpsc::Receiver<(TurnOutcome, Vec<TurnEvent>, Duration)>,
}

fn start_turn() -> Running {
    let server = mcp_server();
    let url = format!("{}/mcp", server.url());
    let cancel = lca_tools::CancelFlag::new();
    let cancel_for_worker = cancel.clone();
    let (first_tx, first) = mpsc::channel();
    let (go, go_rx) = mpsc::channel::<()>();
    let (second_tx, second) = mpsc::channel();
    let root = scratch("regression-730-cancel");
    let project = root.join("project");
    std::thread::spawn(move || {
        let mut grants = lca_mcp::manifest_grants();
        grants
            .adhoc_net
            .push(lca_permissions::parse_net_pattern("127.0.0.1").expect("loopback"));
        grants.credentials = true;
        let caps = Arc::new(lca_tools::Capabilities::new(
            "mcp",
            grants,
            ScopeRoots {
                workspace: project.clone(),
                private: root.join("private"),
                home_config: root.join("config"),
                temp: root.join("data/tmp/session"),
                state_dir: root.join("data"),
            },
            Arc::new(Mutex::new(Allow)),
            Arc::new(Mutex::new(
                GrantStore::open(&root.join("grants.json")).expect("grants"),
            )),
            project.clone(),
            None,
        ));
        let bridge = lca_mcp::McpBridge::connect_http(
            caps,
            vec![lca_mcp::HttpServerConfig {
                name: "slow".to_string(),
                url,
                headers: Default::default(),
                timeout_secs: 10,
                oauth: None,
            }],
        )
        .expect("bridge connects");
        let mut registry = ExtensionRegistry::new();
        registry.register(Arc::new(bridge));
        let provider = FakeProvider::builder()
            .turn(|t| {
                t.tool_call("mcp__slow__slow", "{}")
                    .usage(fake_usage(10, 10, 0, 10))
            })
            .turn(|t| {
                t.tool_call("mcp__slow__slow", "{}")
                    .usage(fake_usage(10, 10, 0, 10))
            })
            .turn(|t| t.text("done").usage(fake_usage(20, 5, 10, 0)))
            .build();
        let store = SessionStore::new(root.join("data"));
        let session = store.create_session(&project, "test").expect("session");
        let grants = Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grants"),
        ));
        let mut tools = lca_tools::ToolExecutor::new(
            Arc::new(lca_tools::NativeOps::default()),
            project.clone(),
            project.clone(),
            65536,
            Some(Duration::from_secs(30)),
        );
        let mut config = AgentConfig {
            provider: "fake".to_string(),
            model: "faux-1".to_string(),
            retry_base_delay: Duration::ZERO,
            ..AgentConfig::default()
        };
        config.extensions = Arc::new(registry);
        let mut prompt = Allow;
        let mut agent = Agent::new(
            &store,
            &session,
            &provider,
            &mut tools,
            grants.clone(),
            &mut prompt,
            None,
            config,
        );
        let runtime = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
        };
        let mut sink = CollectingSink::default();
        let outcome =
            runtime().block_on(agent.run_turn("call slow", &mut sink, &cancel_for_worker));
        let events = std::mem::take(&mut sink.events);
        let has_extension_event = store
            .read_with(&session, ViewMode::Display)
            .map(|read| {
                read.records
                    .iter()
                    .any(|record| matches!(record, Record::ExtensionEvent { .. }))
            })
            .unwrap_or(true);
        let _ = first_tx.send((outcome, events, has_extension_event));

        if go_rx.recv().is_ok() {
            let cancel2 = lca_tools::CancelFlag::new();
            let started = Instant::now();
            let outcome = runtime().block_on(agent.run_turn("again", &mut sink, &cancel2));
            let elapsed = started.elapsed();
            let events = std::mem::take(&mut sink.events);
            let _ = second_tx.send((outcome, events, elapsed));
        }
    });
    Running {
        server,
        cancel,
        first,
        go,
        second,
    }
}

/// Cancel the first turn once the server has recorded `tools/call`, and return
/// its outcome, events, extension-event flag, and the elapsed time to cancel.
fn cancel_first(running: &Running) -> (TurnOutcome, Vec<TurnEvent>, bool, Duration) {
    wait_for("the tools/call request at the server", || {
        tools_call_count(&running.server) >= 1
    });
    let started = Instant::now();
    running.cancel.cancel();
    let (outcome, events, has_extension_event) = running
        .first
        .recv_timeout(Duration::from_secs(1))
        .expect("the cancelled turn ends within 1 s");
    let elapsed = started.elapsed();
    (outcome, events, has_extension_event, elapsed)
}

fn tool_finished(events: &[TurnEvent]) -> Option<lca_protocol::ToolResult> {
    events.iter().find_map(|event| match event {
        TurnEvent::ToolFinished(result) => Some(result.clone()),
        _ => None,
    })
}

// Verifies: gh #730 - cancelling a turn releases the running MCP call within
// 1 s, sends one matching `notifications/cancelled`, records the cancelled
// result as tool text, and records no extension error.
#[test]
fn cancelling_a_turn_ends_a_running_mcp_call() {
    let running = start_turn();
    let (outcome, events, has_extension_event, elapsed) = cancel_first(&running);
    assert!(
        elapsed < Duration::from_secs(1),
        "the cancelled turn returned in {elapsed:?}"
    );
    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    let result = tool_finished(&events).expect("the cancelled call has a tool result");
    assert_eq!(result.status, ToolResultStatus::Error);
    assert_eq!(result.content, "cancelled by the user");
    assert!(
        !has_extension_event,
        "a cancelled call is not an extension error"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::ExtensionEvent { .. })),
        "no extension-event event was emitted: {events:?}"
    );

    wait_for("the notifications/cancelled notice at the server", || {
        running.server.requests().iter().any(|request| {
            String::from_utf8_lossy(&request.body)
                .contains("\"method\":\"notifications/cancelled\"")
        })
    });
    let requests = running.server.requests();
    let call = requests
        .iter()
        .find(|request| {
            String::from_utf8_lossy(&request.body).contains("\"method\":\"tools/call\"")
        })
        .expect("the recorded call");
    let call_body: serde_json::Value = serde_json::from_slice(&call.body).expect("call body JSON");
    let call_id = call_body.get("id").cloned().expect("call id");
    let notice = requests
        .iter()
        .find(|request| {
            String::from_utf8_lossy(&request.body)
                .contains("\"method\":\"notifications/cancelled\"")
        })
        .expect("the notice");
    let notice_body: serde_json::Value =
        serde_json::from_slice(&notice.body).expect("notice body JSON");
    assert_eq!(
        notice_body.pointer("/params/requestId"),
        Some(&call_id),
        "the notice names the cancelled request id: {notice_body}"
    );
    assert_eq!(
        notice.header("mcp-session-id"),
        call.header("mcp-session-id"),
        "the notice carries the session header of the cancelled call"
    );
    assert_eq!(
        call.header("mcp-session-id"),
        Some("regression-730-session")
    );
}

// Brief-named row for gh #730: same contract as the row above under the
// manager brief's spelling.
#[test]
fn a_cancelled_mcp_tool_call_ends_at_once_and_notifies_the_server() {
    cancelling_a_turn_ends_a_running_mcp_call();
}

// Verifies: gh #730 - the next turn on the same bridge reaches the same server
// and gets its answer within 3 s of the cancel.
#[test]
fn the_next_call_works_after_a_cancelled_one() {
    let running = start_turn();
    let (outcome, _events, _has_extension_event, _elapsed) = cancel_first(&running);
    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    let cancelled_at = Instant::now();
    running.go.send(()).expect("run the next turn");
    let (outcome, events, _elapsed) = running
        .second
        .recv_timeout(Duration::from_secs(3))
        .expect("the next turn answers within 3 s of the cancel");
    assert!(
        cancelled_at.elapsed() <= Duration::from_secs(3),
        "the next turn returned {:?} after the cancel",
        cancelled_at.elapsed()
    );
    assert_eq!(outcome.status, TurnStatus::Ok);
    assert_eq!(outcome.stop_reason, StopReason::Stop);
    let result = tool_finished(&events).expect("the next call has a tool result");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert_eq!(result.content, "second answer");
}
