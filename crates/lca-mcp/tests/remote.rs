//! gh #53 phase 2: the streamable-HTTP transport against the mock
//! remote - list, call, SSE envelopes, session ids, transient retry,
//! and the per-request timeout.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use common::{mock_server, remote_server, sandbox};

// Verifies: gh #53 - a remote server lists its echo tool and answers
// a call through the bridge, over plain POSTs.
#[test]
fn a_remote_server_lists_and_calls_echo() {
    let mock = mock_server();
    let caps = sandbox("remote-echo", lca_mcp::manifest_grants());
    let bridge = lca_mcp::McpBridge::connect_http(caps, vec![remote_server(&mock, "/mcp")])
        .expect("connect");
    let specs = bridge.tool_specs().expect("specs");
    assert_eq!(specs.len(), 4, "echo plus the resource trio");
    assert!(specs.iter().any(|spec| spec.name == "mcp__remote__echo"));
    let result = runtime().block_on(bridge.execute_tool(&lca_protocol::ToolCall {
        call_id: "call-1".to_string(),
        name: "mcp__remote__echo".to_string(),
        arguments: r#"{"text":"hello"}"#.to_string(),
        parent_call_id: None,
    }));
    let result = result.expect("run");
    assert_eq!(result.status, lca_protocol::ToolResultStatus::Ok);
    assert_eq!(result.content, "echo: hello");
    let posts = mock.requests_of("POST /mcp");
    assert!(
        posts
            .iter()
            .any(|request| request.contains("application/json")),
        "JSON posts: {posts:?}"
    );
}

// Verifies: gh #53 - two transient failures retry (pi's delays) and
// the third attempt succeeds.
#[test]
fn transient_failures_retry_then_succeed() {
    let mock = mock_server();
    mock.fail_once("/mcp", 503, None, Vec::new());
    mock.fail_once("/mcp", 503, None, Vec::new());
    let caps = sandbox("remote-retry", lca_mcp::manifest_grants());
    let bridge = lca_mcp::McpBridge::connect_http(caps, vec![remote_server(&mock, "/mcp")])
        .expect("connect");
    let result = runtime().block_on(bridge.execute_tool(&lca_protocol::ToolCall {
        call_id: "call-1".to_string(),
        name: "mcp__remote__echo".to_string(),
        arguments: r#"{"text":"again"}"#.to_string(),
        parent_call_id: None,
    }));
    assert_eq!(result.expect("run").content, "echo: again");
    // initialize + list + one call, each attempted until it lands:
    // the two scripted 503s burned two attempts of one of them.
    let posts = mock.requests_of("POST /mcp ");
    assert!(posts.len() >= 4, "retried posts: {posts:?}");
}

// Verifies: gh #53 - a server that never answers fails the call
// inside the configured timeout instead of hanging the turn.
#[test]
fn a_hung_server_times_out() {
    let mock = mock_server();
    let caps = sandbox("remote-timeout", lca_mcp::manifest_grants());
    let mut server = remote_server(&mock, "/slow");
    server.timeout_secs = 1;
    let configured = server.timeout_secs;
    let started = std::time::Instant::now();
    let err = match lca_mcp::McpBridge::connect_http(caps, vec![server]) {
        Ok(_) => panic!("slow connect fails"),
        Err(err) => err,
    };
    assert!(
        err.contains("timed out"),
        "the error names the timeout: {err}"
    );
    // Gh #609: the `< 10 s` stopwatch is replaced by a bound **composed of the value
    // the caller configured**. The bridge makes up to three bounded exchanges on this
    // path, so its cost is a multiple of `timeout_secs` rather than one timeout:
    // measured, 1 s configured costs 4.26 s and 2 s costs 7.26 s - slope 3x plus the
    // fixture's own ~1.3 s delay. The bound is that arithmetic with room: `4 x
    // configured + 2 s`. A fixed 10 s (what this row had) would be *too tight* for a
    // 3 s configuration and too loose for a 1 s one, which is why the number follows
    // the configuration now - and a bridge that ignored `timeout_secs` and used the
    // 60 s default (about 180 s here) still reddens, while the effect assertion above
    // is what catches a bridge that never gave up at all.
    //
    // What this cannot prove, stated rather than implied: the fixture's own delay means
    // a bridge that reported "timed out" *without* waiting would still land inside this
    // bound (measured with a zero timeout: 1.4 s). The identity `timeout_secs ->
    // Duration` has its own rows in `types.rs`.
    let bound = std::time::Duration::from_secs(configured * 4 + 2);
    assert!(
        started.elapsed() < bound,
        "the wait is bounded by 4x the configured {configured}s timeout plus the \
         fixture's delay ({bound:?}), not by the 60 s default: {:?}",
        started.elapsed()
    );
}

// Verifies: gh #53 - an SSE envelope reads the same as a JSON one.
#[test]
fn sse_responses_read() {
    let mock = mock_server();
    let caps = sandbox("remote-sse", lca_mcp::manifest_grants());
    let bridge = lca_mcp::McpBridge::connect_http(caps, vec![remote_server(&mock, "/mcp-sse")])
        .expect("connect");
    let specs = bridge.tool_specs().expect("specs");
    assert_eq!(specs.len(), 4, "echo plus the resource trio");
    assert!(specs.iter().any(|spec| spec.name == "mcp__remote__echo"));
}

// Verifies: gh #53 - the server's session id rides every later post.
#[test]
fn session_id_round_trips() {
    let mock = mock_server();
    let caps = sandbox("remote-session", lca_mcp::manifest_grants());
    let bridge = lca_mcp::McpBridge::connect_http(caps, vec![remote_server(&mock, "/mcp")])
        .expect("connect");
    let posts = mock.requests_of("POST /mcp");
    assert!(posts.len() >= 2, "initialize + list posted: {posts:?}");
    assert!(
        !posts[0].to_ascii_lowercase().contains("mcp-session-id"),
        "no session yet on the first post"
    );
    assert!(
        posts[1..]
            .iter()
            .all(|post| post.contains("mock-session-1")),
        "later posts carry it: {posts:?}"
    );
    let _ = bridge;
}

// Verifies: gh #53 - a `tools/call` never retries: one transient
// answer is the error result (the server may already have run it).
#[test]
fn a_call_reports_transient_failure_without_retry() {
    let mock = mock_server();
    let caps = sandbox("remote-no-retry", lca_mcp::manifest_grants());
    let bridge = lca_mcp::McpBridge::connect_http(caps, vec![remote_server(&mock, "/mcp")])
        .expect("connect");
    mock.fail_once("tools/call", 503, None, Vec::new());
    let result = runtime().block_on(bridge.execute_tool(&lca_protocol::ToolCall {
        call_id: "call-1".to_string(),
        name: "mcp__remote__echo".to_string(),
        arguments: r#"{"text":"once"}"#.to_string(),
        parent_call_id: None,
    }));
    // A transport failure is a dispatch failure (the tool never ran),
    // not an error result: the turn records the extension event.
    let err = match result {
        Ok(result) => panic!("a failed call is no ok result: {result:?}"),
        Err(err) => err.to_string(),
    };
    assert!(err.contains("503"), "the status survives: {err}");
    let calls = mock.requests_of("tools/call");
    assert_eq!(calls.len(), 1, "exactly one attempt: {calls:?}");
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
}

// ---------------------------------------------------------------------------
// Gh #632: the session's expiry, the streaming answer, and the notifying 401
// ---------------------------------------------------------------------------

// Verifies: gh #632 - a `404` on a request carrying `Mcp-Session-Id` means the
// server forgot the session. The client drops the dead id, re-initializes
// **once**, and replays the original request, which then succeeds. Before this,
// a 404 bricked the remote server for the rest of the session.
#[test]
fn an_expired_http_session_reinitializes_once_and_retries() {
    let mock = mock_server();
    let caps = sandbox("remote-404", lca_mcp::manifest_grants());
    let bridge = lca_mcp::McpBridge::connect_http(caps, vec![remote_server(&mock, "/mcp")])
        .expect("connect");
    // The handshake POST, not the `notifications/initialized` post: the needle
    // is the request's own method member.
    let handshakes = || mock.requests_of(r#""method":"initialize""#).len();
    let before = handshakes();

    mock.fail_once("tools/call", 404, None, Vec::new());
    let result = runtime().block_on(bridge.execute_tool(&lca_protocol::ToolCall {
        call_id: "call-404".to_string(),
        name: "mcp__remote__echo".to_string(),
        arguments: r#"{"text":"after expiry"}"#.to_string(),
        parent_call_id: None,
    }));
    let outcome = match result {
        Ok(outcome) => outcome,
        Err(err) => panic!("the replay must succeed: {err}"),
    };
    assert_eq!(outcome.content, "echo: after expiry");
    assert_eq!(handshakes(), before + 1, "exactly one re-initialization");
    assert_eq!(
        mock.requests_of("tools/call").len(),
        2,
        "the call was replayed once"
    );
    // The replay carried the fresh session id, not the dead one.
    let calls = mock.requests_of("tools/call");
    assert!(
        calls[1].contains("mock-session-1"),
        "the replay rides the new session: {:?}",
        calls[1]
    );
}

// Verifies: gh #632 - a second `404` in the same call is a named failure, not
// another re-initialization: one retry is the promise, and a loop against a
// server that keeps refusing is worse than the error.
#[test]
fn a_second_404_in_one_call_is_a_named_failure_not_a_loop() {
    let mock = mock_server();
    let caps = sandbox("remote-404-twice", lca_mcp::manifest_grants());
    let bridge = lca_mcp::McpBridge::connect_http(caps, vec![remote_server(&mock, "/mcp")])
        .expect("connect");
    // The handshake POST, not the `notifications/initialized` post: the needle
    // is the request's own method member.
    let handshakes = || mock.requests_of(r#""method":"initialize""#).len();
    let before = handshakes();
    mock.fail_once("tools/call", 404, None, Vec::new());
    mock.fail_once("tools/call", 404, None, Vec::new());

    let err = match runtime().block_on(bridge.execute_tool(&lca_protocol::ToolCall {
        call_id: "call-404-twice".to_string(),
        name: "mcp__remote__echo".to_string(),
        arguments: r#"{"text":"never"}"#.to_string(),
        parent_call_id: None,
    })) {
        Ok(outcome) => panic!("a server that keeps refusing is an error: {outcome:?}"),
        Err(err) => err.to_string(),
    };
    assert!(err.contains("404"), "the status survives: {err}");
    assert_eq!(
        handshakes(),
        before + 1,
        "one re-initialization, not a second"
    );
    assert_eq!(
        mock.requests_of("tools/call").len(),
        2,
        "one replay, not a loop"
    );
}

// Verifies: gh #632 - an SSE answer whose frame is split across two reads is
// reassembled, and reading stops at the frame instead of waiting for the
// stream to close. The server here holds the stream open after answering, which
// is what a compliant streamable-HTTP server may do: the old read-to-EOF failed
// this call after the whole request timeout.
#[test]
fn an_sse_frame_split_across_reads_is_reassembled() {
    let mock = mock_server();
    let caps = sandbox("remote-split-sse", lca_mcp::manifest_grants());
    let started = std::time::Instant::now();
    let bridge =
        lca_mcp::McpBridge::connect_http(caps, vec![remote_server(&mock, "/mcp-split-sse")])
            .expect("connect");
    let specs = bridge.tool_specs().expect("specs");
    assert_eq!(specs.len(), 4, "the split handshake decoded");
    let result = runtime()
        .block_on(bridge.execute_tool(&lca_protocol::ToolCall {
            call_id: "call-split".to_string(),
            name: "mcp__remote__echo".to_string(),
            arguments: r#"{"text":"split frame"}"#.to_string(),
            parent_call_id: None,
        }))
        .expect("the answer does not wait for the stream to close");
    assert_eq!(result.content, "echo: split frame");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "reading stops at the answer frame, not at the 10 s timeout: {:?}",
        started.elapsed()
    );
}

// Verifies: gh #632 - a `401` answering the `notifications/initialized` post
// refreshes the grant once and replays with the new token; it does not fail the
// handshake and does not loop. The refresh itself is single-flighted inside
// `oauth::refresh`, so this row also pins that a notification and a request
// racing for it mint one token.
#[test]
fn a_401_on_notify_refreshes_once_and_does_not_loop() {
    use lca_mcp::{StoredToken, TokenStore};
    let mock = mock_server();
    let caps = sandbox("remote-notify-401", lca_mcp::manifest_grants());
    let server = remote_server(&mock, "/mcp");
    let store = TokenStore::new(caps.clone(), &server);
    store
        .save(&StoredToken {
            access_token: "seed-access".to_string(),
            refresh_token: Some("mock-refresh".to_string()),
            expires_at_ms: Some(u64::MAX / 2),
            client_id: "mock-client".to_string(),
            client_secret: Some("mock-secret".to_string()),
            scope: Some("base".to_string()),
            token_url: format!("{}/token", mock.base),
        })
        .expect("seed");
    mock.set_token(
        r#"{"access_token":"refreshed-access","refresh_token":"mock-refresh","expires_in":1800,"scope":"base"}"#,
    );
    mock.fail_once("notifications/initialized", 401, None, Vec::new());

    let bridge =
        lca_mcp::McpBridge::connect_http(caps, vec![server]).expect("the handshake survives");
    assert_eq!(bridge.tool_specs().expect("specs").len(), 4);
    assert_eq!(
        mock.requests_of("grant_type=refresh_token").len(),
        1,
        "exactly one refresh"
    );
    let notifications = mock.requests_of("notifications/initialized");
    assert_eq!(notifications.len(), 2, "answered, then replayed once");
    assert!(
        notifications[1]
            .to_ascii_lowercase()
            .contains("bearer refreshed-access"),
        "the replay rides the refreshed grant: {:?}",
        notifications[1]
    );
    let token = store.load().expect("store reads").expect("still stored");
    assert_eq!(token.access_token, "refreshed-access");
}

// Verifies: gh #632 §3 (**the runtime-401 row**) - an HTTP call answered 401
// moves its row from `connected` to `needs-sign-in`, so `/mcp` and `/login` say
// what to do instead of offering tools the token no longer reaches.
#[test]
fn a_runtime_401_moves_the_row_to_needs_sign_in() {
    let mock = mock_server();
    let caps = sandbox("remote-runtime-401", lca_mcp::manifest_grants());
    let bridge = lca_mcp::McpBridge::connect_http(caps, vec![remote_server(&mock, "/mcp")])
        .expect("connect");
    // Scripted **after** the handshake, so the next request - the call - gets it.
    mock.fail_once(
        "/mcp",
        401,
        None,
        vec![(
            "www-authenticate".to_string(),
            r#"Bearer scope="tokens""#.to_string(),
        )],
    );
    let result = runtime().block_on(bridge.execute_tool(&lca_protocol::ToolCall {
        call_id: "call-1".to_string(),
        name: "mcp__remote__echo".to_string(),
        arguments: r#"{"text":"hello"}"#.to_string(),
        parent_call_id: None,
    }));
    let err = result.expect_err("the 401 fails the call");
    assert!(
        err.to_string().contains("requires sign-in"),
        "the transport names the sign-in requirement: {err}"
    );
    let status = bridge.statuses().into_iter().next().expect("one row");
    match &status.state {
        lca_mcp::ServerStateKind::NeedsSignIn(detail) => {
            assert!(detail.contains("tokens"), "the scopes ride: {detail:?}")
        }
        other => panic!("a runtime 401 is needs-sign-in, not {other:?}"),
    }
    assert!(
        bridge.tool_specs().expect("specs").is_empty(),
        "a needs-sign-in row offers no tools"
    );
}

// Verifies: gh #596 - an MCP server may send
// `notifications/prompts/list_changed` even though the client advertises no
// prompts. The streamable-HTTP envelope selector must skip it and find our
// reply; the initialize payload must not advertise the capability; and the
// session stays usable afterwards (a tools/call succeeds).
#[test]
fn a_prompts_list_changed_notification_is_ignored_over_http() {
    let mock = mock_server();
    let caps = sandbox("remote-prompts-notify", lca_mcp::manifest_grants());
    // The `-notify` path interleaves the notification in every SSE response:
    // initialize, tools/list and the call below all carry one.
    let bridge =
        lca_mcp::McpBridge::connect_http(caps, vec![remote_server(&mock, "/mcp-notify-sse")])
            .expect("connect");

    // The initialize body is the shared builder: no `prompts` capability.
    let initialize = mock
        .requests_of("initialize")
        .into_iter()
        .find(|request| request.contains("\"method\":\"initialize\""))
        .expect("the initialize request was recorded");
    let body = initialize
        .splitn(3, " | ")
        .nth(2)
        .expect("the recorded request carries its body");
    let params: serde_json::Value = serde_json::from_str(body).expect("body is JSON");
    assert!(
        params["params"]["capabilities"].get("prompts").is_none(),
        "the HTTP initialize payload must not advertise prompts: {params}"
    );

    let specs = bridge.tool_specs().expect("specs after the notifications");
    assert!(specs.iter().any(|spec| spec.name == "mcp__remote__echo"));
    let result = runtime().block_on(bridge.execute_tool(&lca_protocol::ToolCall {
        call_id: "call-1".to_string(),
        name: "mcp__remote__echo".to_string(),
        arguments: r#"{"text":"after the prompt notification"}"#.to_string(),
        parent_call_id: None,
    }));
    let result = result.expect("the call completes after the prompt notification");
    assert_eq!(result.status, lca_protocol::ToolResultStatus::Ok);
    assert_eq!(result.content, "echo: after the prompt notification");
}

// Verifies: gh #734 - a configured MCP-Protocol-Version header wins and is sent
// once, never doubled with the negotiated value.
#[test]
fn a_configured_version_header_is_not_doubled() {
    let mock = mock_server();
    let caps = sandbox("remote-version-header", lca_mcp::manifest_grants());
    let mut server = remote_server(&mock, "/mcp");
    server.headers.insert(
        "MCP-Protocol-Version".to_string(),
        "custom-version".to_string(),
    );
    let bridge = lca_mcp::McpBridge::connect_http(caps, vec![server]).expect("connect");
    let _ = bridge.tool_specs().expect("specs");
    let recorded = mock.requests.lock().expect("requests").clone();
    assert!(!recorded.is_empty());
    for (method, path, headers, _body) in &recorded {
        for line in headers.lines() {
            if let Some((name, value)) = line.split_once(':')
                && name.trim().eq_ignore_ascii_case("mcp-protocol-version")
            {
                assert_eq!(value.trim(), "custom-version", "{method} {path}");
            }
        }
        let count = headers
            .lines()
            .filter(|line| {
                line.split_once(':').is_some_and(|(name, _)| {
                    name.trim().eq_ignore_ascii_case("mcp-protocol-version")
                })
            })
            .count();
        assert_eq!(
            count, 1,
            "exactly one version header on {method} {path}: {headers}"
        );
    }
}

// Verifies: gh #722 - clearing an MCP login also removes its refresh claim.
#[test]
fn clearing_a_login_removes_its_claim_for_the_mcp_token_store() {
    use lca_mcp::TokenStore;
    let mock = mock_server();
    let caps = sandbox("remote-clear-claim", lca_mcp::manifest_grants());
    let server = remote_server(&mock, "/mcp");
    let claim_key = format!("mcp-oauth-claim:{}:{}", server.name, server.url);
    caps.credentials_set(&claim_key, r#"{"owner":"dead","until":1}"#)
        .expect("seed claim");
    let store = TokenStore::new(caps.clone(), &server);
    store.clear().expect("clear");
    assert!(
        caps.credentials_get(&claim_key).expect("read").is_none(),
        "the claim is deleted with the login"
    );
}
