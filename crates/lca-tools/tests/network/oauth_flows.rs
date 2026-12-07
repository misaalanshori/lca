//! The loopback OAuth flow's rows (FR-PROV-3, FR-PROV-4; gh #629 §2's one
//! flow per path, gh #632's flow-is-the-unit).
//!
//! Split from `network.rs` by subject at gate 11's ceiling. An integration-test
//! root is a crate root, so the sibling is declared with `#[path]` and its rows
//! gain a module segment: `network::<row>` here is `network::oauth_flows::<row>`
//! in the listing. Only the location changed, never a claim.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::Arc;
use std::time::Duration;

use lca_permissions::OAuthSettings;
use lca_protocol::CapabilityError;
use lca_tools::{Capabilities, CapabilityGrants};

use crate::harness::*;

// Verifies: FR-PROV-3 (begin returns the redirect URL with a loopback
// handle) and FR-PROV-4 (bound on the local interface only).
#[test]
fn oauth_begin_binds_loopback_and_the_callback_delivers_parameters() {
    let sandbox = Sandbox::new("oauth");
    let caps = sandbox.caps(CapabilityGrants {
        net: vec![lca_permissions::parse_net_pattern("auth.example.com").expect("host")],
        oauth: Some(OAuthSettings {
            redirect_path: "/callback".to_string(),
            timeout_seconds: 30,
        }),
        ..CapabilityGrants::default()
    });

    // The flow registers the state the "browser" will echo back (gh #629 §2).
    let (redirect, flow) = caps.oauth_begin("/callback", "xyz").expect("begin");
    assert!(
        redirect.starts_with("http://127.0.0.1:"),
        "loopback only (FR-PROV-4): {redirect}"
    );
    assert!(
        !redirect.starts_with("http://0.0.0.0"),
        "never all interfaces"
    );

    // The "browser" arrives: an ordinary GET with the authorization code.
    // redirect: http://127.0.0.1:PORT/callback
    let rest = redirect.trim_start_matches("http://").to_string();
    let (hostport, path) = rest.split_once('/').expect("redirect has a path");
    let hostport = hostport.to_string();
    let path = path.to_string();
    let delayed = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(80));
        let mut stream = std::net::TcpStream::connect(&hostport).expect("connect");
        use std::io::Write;
        let request =
            format!("GET /{path}?code=auth-code&state=xyz HTTP/1.1\r\nHost: {hostport}\r\n\r\n");
        stream.write_all(request.as_bytes()).expect("write");
        let mut response = String::new();
        use std::io::Read;
        stream.read_to_string(&mut response).expect("read");
        response
    });
    let params = caps.oauth_await(flow).expect("callback arrives");
    delayed.join().expect("browser thread");
    assert!(
        params.contains(&("code".to_string(), "auth-code".to_string())),
        "{params:?}"
    );
    assert!(
        params.contains(&("state".to_string(), "xyz".to_string())),
        "{params:?}"
    );
    caps.oauth_end(flow).expect("end");
}

// Verifies: R4(c) - a manually pasted callback wakes the waiting flow
// exactly as the loopback listener would, so a login completes where the
// browser never reached `127.0.0.1` (or its auto-open failed).
#[test]
fn a_manually_delivered_callback_wakes_a_blocked_oauth_wait() {
    let sandbox = Sandbox::new("oauth-manual");
    let caps = sandbox.caps(CapabilityGrants {
        oauth: Some(OAuthSettings {
            redirect_path: "/callback".to_string(),
            timeout_seconds: 30,
        }),
        ..CapabilityGrants::default()
    });

    let (_redirect, flow) = caps.oauth_begin("/callback", "s-1").expect("begin");
    let engine = std::sync::Arc::new(caps);
    let waiter = engine.clone();
    let join = std::thread::spawn(move || waiter.oauth_await(flow));
    std::thread::sleep(std::time::Duration::from_millis(150));
    engine
        .oauth_deliver_manual(
            vec![
                ("code".to_string(), "manual-code".to_string()),
                ("state".to_string(), "s-1".to_string()),
            ],
            None,
        )
        .expect("the manual callback delivers");
    let params = join.join().expect("the waiter joins").expect("arrives");
    assert!(
        params.contains(&("code".to_string(), "manual-code".to_string())),
        "the delivered params reach the wait: {params:?}"
    );
    engine.oauth_end(flow).expect("end");

    // A delivery with nothing waiting is a legible error, not a panic.
    let result = engine.oauth_deliver_manual(vec![("code".into(), "x".into())], None);
    assert!(result.is_err(), "no live waiter: {result:?}");
}

// Verifies: FR-PROV-3 against the connect-then-wait race - a client
// that connects and then takes its time writing the request (a
// descheduled thread on a loaded runner, a browser's preconnect) still
// gets its callback served. One-shot reads closed the connection under
// such a client and its write died with EPIPE: the exact failure that
// flaked the OAuth login on macOS CI.
#[test]
fn oauth_callback_survives_a_client_that_connects_before_it_writes() {
    let sandbox = Sandbox::new("oauth-slow-client");
    let caps = sandbox.caps(CapabilityGrants {
        oauth: Some(OAuthSettings {
            redirect_path: "/callback".to_string(),
            timeout_seconds: 30,
        }),
        ..CapabilityGrants::default()
    });

    let (redirect, flow) = caps.oauth_begin("/callback", "slow").expect("begin");
    let rest = redirect.trim_start_matches("http://").to_string();
    let (hostport, path) = rest.split_once('/').expect("redirect has a path");
    let hostport = hostport.to_string();
    let path = path.to_string();
    let client = std::thread::spawn(move || {
        let stream = std::net::TcpStream::connect(&hostport).expect("connect");
        // Long past the listener's original one-shot patience: the
        // thread "loses the scheduler" between connect and write.
        std::thread::sleep(std::time::Duration::from_millis(5500));
        let mut stream = stream;
        use std::io::{Read, Write};
        let request =
            format!("GET /{path}?code=slow-code&state=slow HTTP/1.1\r\nHost: {hostport}\r\n\r\n");
        stream
            .write_all(request.as_bytes())
            .expect("write survives the wait");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("read");
        response
    });
    let params = caps.oauth_await(flow).expect("callback arrives");
    let response = client.join().expect("client thread");
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        params.contains(&("code".to_string(), "slow-code".to_string())),
        "{params:?}"
    );
    caps.oauth_end(flow).expect("end");
}

// Verifies: FR-PROV-3's denied path: no oauth grant, no listener.
#[test]
fn oauth_without_a_grant_never_binds() {
    let sandbox = Sandbox::new("oauth-denied");
    let caps = sandbox.caps(CapabilityGrants::default());
    let err = caps
        .oauth_begin("/callback", "denied-state")
        .expect_err("denied");
    assert!(
        matches!(
            err,
            CapabilityError::NotGranted(_) | CapabilityError::Permission(_)
        ),
        "{err:?}"
    );
    assert_eq!(caps.denial_count(), 1, "recorded");
}

// Verifies: gh #629 §3 - an idle pre-connect does not stall the callback. The
// listener used to read each connection's request line inline, so a socket that
// connected and sent nothing held `accept()` for the full 60 s patience while
// the real callback waited in the backlog. Each connection is served on its own
// (capped) thread now: the preconnect still gets its patience, but it costs no
// other connection its turn.
#[test]
fn an_idle_connection_does_not_stall_the_callback() {
    let sandbox = Sandbox::new("oauth-idle-connection");
    let caps = sandbox.caps(CapabilityGrants {
        oauth: Some(OAuthSettings {
            redirect_path: "/callback".to_string(),
            timeout_seconds: 5,
        }),
        ..CapabilityGrants::default()
    });
    let (redirect, flow) = caps.oauth_begin("/callback", "idle-state").expect("begin");
    let (hostport, path) = bound_parts(&redirect);

    // A browser preconnect, or anyone on the box: connected, silent.
    let idle = std::net::TcpStream::connect(&hostport).expect("idle connect");
    std::thread::sleep(Duration::from_millis(150));

    let callback_host = hostport.clone();
    let callback = std::thread::spawn(move || {
        let (status, _) = hit(
            &callback_host,
            &format!("{path}?code=real-code&state=idle-state"),
        );
        status
    });
    let started = std::time::Instant::now();
    let params = caps
        .oauth_await(flow)
        .expect("the real callback still arrives");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the idle socket stalled accept: {:?}",
        started.elapsed()
    );
    assert!(
        params.contains(&("code".to_string(), "real-code".to_string())),
        "{params:?}"
    );
    assert_eq!(callback.join().expect("callback client"), "HTTP/1.1 200 OK");
    drop(idle);
    caps.oauth_end(flow).expect("end");
}

/// The `host:port` and path a bound flow listens on.
fn bound_parts(redirect: &str) -> (String, String) {
    let rest = redirect.trim_start_matches("http://").to_string();
    rest.split_once('/')
        .map(|(hostport, path)| (hostport.to_string(), format!("/{path}")))
        .expect("a bound redirect URL")
}

/// One loopback request to the flow's port; returns the status line and body.
fn hit(hostport: &str, target: &str) -> (String, String) {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(hostport).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let request = format!("GET {target} HTTP/1.1\r\nHost: {hostport}\r\n\r\n");
    stream.write_all(request.as_bytes()).expect("write");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let status = response.lines().next().unwrap_or_default().to_string();
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    (status, body)
}

/// A sandbox with an `oauth` grant and a short callback window.
fn oauth_caps(name: &str) -> Arc<Capabilities> {
    let sandbox = Sandbox::new(name);
    Arc::new(sandbox.caps(CapabilityGrants {
        oauth: Some(OAuthSettings {
            redirect_path: "/callback".to_string(),
            timeout_seconds: 10,
        }),
        ..CapabilityGrants::default()
    }))
}

// Verifies: gh #629 §2 - THE defect. A browser asks for `/favicon.ico?v=1`
// while the flow waits; the old listener answered `200 OK` with a bogus code
// and closed itself, killing the sign-in. Now the request is `404`, the flow is
// still awaiting, and the real callback still completes.
#[test]
fn a_request_for_another_path_does_not_complete_the_flow() {
    let caps = oauth_caps("oauth-stray");
    let (redirect, flow) = caps.oauth_begin("/callback", "state-1").expect("begin");
    let (hostport, _path) = bound_parts(&redirect);

    // A favicon probe carries no state, and no request on a foreign path is
    // this flow's callback even when it guesses the state.
    let (status, body) = hit(&hostport, "/favicon.ico?v=1");
    assert!(status.contains("404"), "a stray path is refused: {status}");
    assert!(
        !body.contains("code"),
        "the reply carries no authorization code: {body:?}"
    );
    let (status, _) = hit(&hostport, "/favicon.ico?state=state-1");
    assert!(
        status.contains("404"),
        "the path is the identity, not the state alone: {status}"
    );

    // The flow is untouched: the real callback still completes it.
    let waiter = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.oauth_await(flow))
    };
    std::thread::sleep(Duration::from_millis(100));
    let (status, _) = hit(&hostport, "/callback?code=real-code&state=state-1");
    assert!(status.contains("200"), "the real callback: {status}");
    let params = waiter
        .join()
        .expect("waiter")
        .expect("the callback arrives");
    assert!(params.contains(&("code".to_string(), "real-code".to_string())));
    caps.oauth_end(flow).expect("end");
}

// Verifies: gh #629 §2 - a wrong `state` is refused without ending the flow.
#[test]
fn a_wrong_state_is_refused_without_ending_the_flow() {
    let caps = oauth_caps("oauth-wrong-state");
    let (redirect, flow) = caps.oauth_begin("/callback", "state-2").expect("begin");
    let (hostport, _) = bound_parts(&redirect);

    let (status, body) = hit(&hostport, "/callback?code=attacker&state=wrong");
    assert!(
        status.contains("404"),
        "a foreign state is refused: {status}"
    );
    assert!(
        !body.contains("attacker"),
        "and nothing is echoed: {body:?}"
    );

    let waiter = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.oauth_await(flow))
    };
    std::thread::sleep(Duration::from_millis(100));
    let (status, _) = hit(&hostport, "/callback?code=right&state=state-2");
    assert!(status.contains("200"), "{status}");
    let params = waiter
        .join()
        .expect("waiter")
        .expect("the callback arrives");
    assert!(params.contains(&("code".to_string(), "right".to_string())));
    caps.oauth_end(flow).expect("end");
}

// Verifies: gh #629 §2 - a second tab (or a refresh) on the same path does not
// double-complete: the transition happens once, and the replay is `409`.
#[test]
fn a_replayed_callback_completes_once() {
    let caps = oauth_caps("oauth-replay");
    let (redirect, flow) = caps.oauth_begin("/callback", "state-3").expect("begin");
    let (hostport, _) = bound_parts(&redirect);
    let waiter = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.oauth_await(flow))
    };
    std::thread::sleep(Duration::from_millis(100));

    let (first, _) = hit(&hostport, "/callback?code=one&state=state-3");
    assert!(first.contains("200"), "{first}");
    let params = waiter.join().expect("waiter").expect("the first callback");
    assert!(params.contains(&("code".to_string(), "one".to_string())));

    let (second, body) = hit(&hostport, "/callback?code=two&state=state-3");
    assert!(
        second.contains("409"),
        "a replay is not a second completion: {second}"
    );
    assert!(
        !body.contains("two"),
        "and the replayed code is never taken: {body:?}"
    );
    caps.oauth_end(flow).expect("end");
}

// Verifies: gh #629 §2 - `oauth_end(2)` ends flow 2 and **only** flow 2. The
// old code left every ended flow in the map, and manual delivery picked the
// highest id, so a pasted callback landed in a dead flow while the live one
// waited forever.
#[test]
fn ending_a_second_flow_leaves_the_first_awaiting() {
    let caps = oauth_caps("oauth-two-flows");
    let (first_url, first) = caps.oauth_begin("/callback", "state-a").expect("begin 1");
    let (_second_url, second) = caps
        .oauth_begin("/callback/other", "state-b")
        .expect("begin 2");
    let (hostport, _) = bound_parts(&first_url);

    let waiter = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.oauth_await(first))
    };
    std::thread::sleep(Duration::from_millis(100));
    caps.oauth_end(second).expect("end the second flow");

    // The first flow is still awaiting: its listener answers its callback.
    let (status, _) = hit(&hostport, "/callback?code=still-alive&state=state-a");
    assert!(status.contains("200"), "{status}");
    let params = waiter.join().expect("waiter").expect("flow 1 completes");
    assert!(params.contains(&("code".to_string(), "still-alive".to_string())));
    caps.oauth_end(first).expect("end");
}

// Verifies: gh #629 §2 - the manual fallback routes by identity too: a pasted
// redirect URL is delivered to the flow that bound **that** port, and a paste
// whose state does not match is refused rather than swallowing the code.
#[test]
fn a_pasted_callback_goes_to_the_flow_that_bound_its_port() {
    let caps = oauth_caps("oauth-manual-route");
    let (first_url, first) = caps.oauth_begin("/callback", "state-p1").expect("begin 1");
    // A second flow with its own path, so the route is proven on both facts.
    let (second_url, second) = caps
        .oauth_begin("/callback/other", "state-p2")
        .expect("begin 2");

    let waiter = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.oauth_await(first))
    };
    std::thread::sleep(Duration::from_millis(100));

    // A paste from flow 2's port, with flow 1's state: identity wins, and the
    // state check then refuses it.
    let (second_origin, _second_path) = bound_parts(&second_url);
    let err = caps
        .oauth_deliver_manual(
            vec![
                ("code".to_string(), "wrong-flow".to_string()),
                ("state".to_string(), "state-p1".to_string()),
            ],
            Some(&format!("http://{second_origin}/callback/other")),
        )
        .expect_err("flow 2 does not carry flow 1's state");
    assert!(err.to_string().contains("state"), "{err}");

    // The right paste (flow 1's own port and path) reaches flow 1.
    let (first_origin, _) = bound_parts(&first_url);
    caps.oauth_deliver_manual(
        vec![
            ("code".to_string(), "pasted-code".to_string()),
            ("state".to_string(), "state-p1".to_string()),
        ],
        Some(&format!("http://{first_origin}/callback")),
    )
    .expect("delivers to the flow that bound that port");
    let params = waiter.join().expect("waiter").expect("flow 1 completes");
    assert!(params.contains(&("code".to_string(), "pasted-code".to_string())));
    let _ = caps.oauth_end(first);
    let _ = caps.oauth_end(second);
}

// Verifies: gh #632 - two flows that register the **same** path are still
// distinguishable, because the manual fallback routes by the origin each flow
// bound. It used to route by path alone, so with two `/callback` flows a paste
// went to whichever entry the map yielded first and was then refused as a state
// mismatch: the second sign-in could not be completed by pasting at all. Two
// concurrent logins are exactly what this slice exists for, and both register
// `/callback`.
#[test]
fn two_flows_on_one_path_route_a_paste_by_port() {
    let caps = oauth_caps("gh632-same-path");
    let (first_url, first) = caps.oauth_begin("/callback", "state-x").expect("begin 1");
    let (second_url, second) = caps.oauth_begin("/callback", "state-y").expect("begin 2");
    let (_first_origin, _) = bound_parts(&first_url);
    let (second_origin, _) = bound_parts(&second_url);

    let waiter = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.oauth_await(first))
    };
    std::thread::sleep(Duration::from_millis(100));

    // B's paste lands on B, with A still waiting.
    caps.oauth_deliver_manual(
        vec![
            ("code".to_string(), "b-code".to_string()),
            ("state".to_string(), "state-y".to_string()),
        ],
        Some(&format!("http://{second_origin}/callback")),
    )
    .expect("B's own origin routes its paste");

    // A is untouched: its own callback still completes it.
    let (first_origin, _) = bound_parts(&first_url);
    let (status, _) = hit(&first_origin, "/callback?code=a-code&state=state-x");
    assert!(status.contains("200"), "A is untouched: {status}");
    let params = waiter.join().expect("waiter").expect("A completes");
    assert!(params.contains(&("code".to_string(), "a-code".to_string())));
    let _ = caps.oauth_end(first);
    let _ = caps.oauth_end(second);
}

/// The second host a row can use, and the reason it is not hardcoded.
///
/// A `NetPattern` names a host, not a `host:port` pair, so two rows need two
/// **host strings**. Linux accepts the whole 127.0.0.0/8; macOS accepts
/// `127.0.0.1` and `localhost` only (`EADDRNOTAVAIL` for `127.0.0.2`, which is
/// how CI 47556886808 found the hardcoded pair). `localhost` and `127.0.0.1`
/// are distinct host strings that both resolve to loopback.
fn second_host() -> &'static str {
    for candidate in ["127.0.0.2", "localhost"] {
        if let Ok(listener) = std::net::TcpListener::bind((candidate, 0)) {
            drop(listener);
            return candidate;
        }
    }
    "localhost"
}

/// A 401 server **on a named host**, so two flows can live on two hosts and a
/// row can tell whose admission let a request out.
fn refusing_server_on(host: &str) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind((host, 0)).expect("bind");
    let port = listener.local_addr().expect("addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            let _ = stream.write_all(
                b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            );
        }
    });
    // The **name**, not the resolved address (the lesson `oauth_multihost.rs`'s
    // `host()` records): a grant is keyed by the host string a URL carries, and on
    // macOS `localhost` binds `::1`, so `local_addr()` would turn this URL into
    // `http://[::1]:PORT` and the attached `localhost` pattern would match nothing
    // (CI 47566685517, the second macOS round).
    format!("http://{host}:{port}/token")
}

/// A sandbox with `oauth`, `credentials`, and a **declared but empty** `net`
/// grant, so only a flow's own hosts can carry a request (the shape a provider
/// with discovered endpoints has).
fn oauth_provider_caps(name: &str) -> Arc<Capabilities> {
    let sandbox = Sandbox::new(name);
    Arc::new(sandbox.caps(CapabilityGrants {
        oauth: Some(OAuthSettings {
            redirect_path: "/callback".to_string(),
            timeout_seconds: 10,
        }),
        credentials: true,
        net_declared: true,
        ..CapabilityGrants::default()
    }))
}

// Gh #632's headline, as a user meets it: two sign-ins on one engine, one of them
// ends, and the *other* keeps both its stored credential and its reach. The
// process-wide host set made `oauth_end` (or any flow's cleanup) drop the other
// flow's discovered hosts, so its session then failed an exchange that had
// nothing wrong with it - and the report blamed the provider.
//
// Verifies: gh #632 acceptance (`ending_one_flow_does_not_clear_another_flows_credential`)
// and the reach half of `two_concurrent_flows_get_distinct_ids_and_distinct_paths`:
// B's admission must not reach A's host either.
#[test]
fn ending_one_flow_does_not_clear_another_flows_credential() {
    let caps = oauth_provider_caps("gh632-two-flows");
    let a_host = refusing_server_on(second_host());
    let b_host = refusing_server_on("127.0.0.1");
    let (_a_url, a) = caps.oauth_begin("/callback", "state-a").expect("begin A");
    let (_b_url, b) = caps.oauth_begin("/callback/b", "state-b").expect("begin B");
    caps.oauth_flow_attach(a, [second_host().to_string()])
        .expect("admit A's IdP");
    caps.oauth_flow_attach(b, ["127.0.0.1".to_string()])
        .expect("admit B's IdP");
    // A completed and stored its credential before B was started, in the terms of
    // the row: the store write belongs to the flow that earned it.
    caps.credentials_set("server-a", "token-a")
        .expect("store A's credential");

    caps.oauth_end(b).expect("end B");

    // The credential is A's, and ending B has nothing to say about it.
    assert_eq!(
        caps.credentials_get("server-a")
            .expect("read A's credential"),
        Some("token-a".to_string()),
        "ending a flow never clears another flow's credential"
    );
    // ...and it is still **usable**: A's discovered host is still admitted for A.
    let handle = caps
        .oauth_flow_net_request(a, "GET", &a_host, &[], None)
        .expect("A still reaches the host it discovered");
    let status = caps.net_response_status(handle).expect("status");
    let _ = caps.net_close_response(handle);
    assert_eq!(status, 401, "A's request went out and was answered");
    // B's admission is gone with B, and it never reached A's host.
    assert!(
        caps.oauth_flow_hosts(b).is_empty(),
        "ending B released B's hosts"
    );
    let err = caps
        .oauth_flow_net_request(b, "GET", &a_host, &[], None)
        .expect_err("an ended flow admits nothing");
    assert!(
        err.to_string().contains("permission")
            || err.to_string().contains("not granted")
            || err.to_string().contains("unknown oauth flow"),
        "the ended flow is a denial, not a reachable host: {err}"
    );
    // A's own set never contained B's host, so B's discovery could not widen it.
    assert!(
        !caps
            .oauth_flow_hosts(a)
            .iter()
            .any(|pattern| format!("{pattern:?}").contains("127.0.0.1")),
        "A's reach is A's: {:?}",
        caps.oauth_flow_hosts(a)
    );
    let err = caps
        .oauth_flow_net_request(a, "GET", &b_host, &[], None)
        .expect_err("B's host is not A's");
    assert!(err.to_string().contains("permission"), "{err}");
    caps.oauth_end(a).expect("end A");
}

// Gh #632: `Esc` in one sign-in screen stops that sign-in. It used to call the
// engine-wide `cancel()`, which stopped every flow in the process (and the turn
// with it), so a second window's login died when the first was abandoned.
//
// Verifies: gh #632 acceptance (`cancelling_one_flow_does_not_cancel_another`).
#[test]
fn cancelling_one_flow_does_not_cancel_another() {
    let caps = oauth_caps("gh632-cancel-one");
    let (first_url, first) = caps.oauth_begin("/callback", "state-a").expect("begin A");
    let (_second_url, second) = caps.oauth_begin("/callback/b", "state-b").expect("begin B");
    let (hostport, _) = bound_parts(&first_url);

    let waiter = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.oauth_await(first))
    };
    std::thread::sleep(Duration::from_millis(150));
    caps.oauth_cancel(second).expect("cancel B");

    // A is untouched: its own callback still completes it.
    let (status, _) = hit(&hostport, "/callback?code=still-alive&state=state-a");
    assert!(status.contains("200"), "{status}");
    let params = waiter.join().expect("waiter").expect("flow A completes");
    assert!(params.contains(&("code".to_string(), "still-alive".to_string())));
    let _ = caps.oauth_end(first);
}

// Verifies: gh #632 - a cancelled flow's wait returns, and its listener releases
// the port deterministically (a cancelled login that keeps its socket is how a
// retry ends up "port already in use").
#[test]
fn a_cancelled_flow_releases_its_listener() {
    let caps = oauth_caps("gh632-cancel-release");
    let (redirect, flow) = caps.oauth_begin("/callback", "state-c").expect("begin");
    let (hostport, _) = bound_parts(&redirect);
    let waiter = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.oauth_await(flow))
    };
    std::thread::sleep(Duration::from_millis(150));
    caps.oauth_cancel(flow).expect("cancel");
    let outcome = waiter.join().expect("waiter");
    let err = outcome.expect_err("the wait reports the cancel");
    assert!(err.to_string().contains("cancelled"), "{err}");

    // The listener is gone: the port refuses, and it can be bound again.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let refused = std::net::TcpStream::connect(&hostport).is_err();
        let rebindable = std::net::TcpListener::bind(&hostport).is_ok();
        if refused && rebindable {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "a cancelled flow releases its listener ({hostport})"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // And the registry does not keep the abandoned flow.
    assert!(
        caps.oauth_registry_is_empty(),
        "no entry survives a cancelled flow: scopes {:?}",
        caps.oauth_live_scopes()
    );
}

// Verifies: gh #632 - a completed flow's entry and hosts go when it ends. A table
// that grows per login is the next leak; the completed entry used to survive until
// the *next* `oauth_begin` swept it.
#[test]
fn a_completed_flow_still_leaves_the_registry_empty() {
    let caps = oauth_provider_caps("gh632-no-leak");
    let (redirect, flow) = caps.oauth_begin("/callback", "state-d").expect("begin");
    let (hostport, _) = bound_parts(&redirect);
    caps.oauth_flow_attach(flow, [second_host().to_string()])
        .expect("admit a host");
    let waiter = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.oauth_await(flow))
    };
    std::thread::sleep(Duration::from_millis(150));
    let (status, _) = hit(&hostport, "/callback?code=done&state=state-d");
    assert!(status.contains("200"), "{status}");
    waiter.join().expect("waiter").expect("completes");
    caps.oauth_end(flow).expect("end");
    assert!(
        caps.oauth_registry_is_empty(),
        "nothing survives the flow: scopes {:?}",
        caps.oauth_live_scopes()
    );
}

// Verifies: gh #632's premise - two concurrent flows are addressed by **their own**
// ids and **their own** paths. Everything else in this slice rests on that pair
// being distinct.
#[test]
fn two_concurrent_flows_get_distinct_ids_and_distinct_paths() {
    let caps = oauth_caps("gh632-ids");
    let (first_url, first) = caps.oauth_begin("/callback", "state-1").expect("begin 1");
    let (second_url, second) = caps
        .oauth_begin("/callback/other", "state-2")
        .expect("begin 2");
    assert_ne!(first, second, "ids are per flow");
    let (first_host, first_path) = bound_parts(&first_url);
    let (second_host, second_path) = bound_parts(&second_url);
    assert_ne!(first_host, second_host, "each flow binds its own port");
    assert_ne!(first_path, second_path, "paths are per flow");
    assert_eq!(first_path, "/callback");
    assert_eq!(second_path, "/callback/other");
    // Ending one leaves the other's identity intact (the #629 table, still true).
    caps.oauth_end(first).expect("end 1");
    let (status, _) = hit(&second_host, "/callback/other?code=c2&state=state-2");
    assert!(
        status.contains("200"),
        "flow 2 still accepts its callback: {status}"
    );
    let _ = caps.oauth_end(second);
}

// Verifies: gh #632 - a scoped operation (a token refresh) admits hosts for its own
// lifetime and releases them on drop, and it cannot reach another flow's hosts. The
// process-wide set made a refresh's cleanup drop a sign-in's hosts mid-exchange.
#[test]
fn a_scope_releases_its_hosts_on_drop_and_reaches_only_its_own() {
    let caps = oauth_provider_caps("gh632-scope");
    let a_host = refusing_server_on(second_host());
    let b_host = refusing_server_on("127.0.0.1");
    let (_url, flow) = caps.oauth_begin("/callback", "state-e").expect("begin");
    caps.oauth_flow_attach(flow, [second_host().to_string()])
        .expect("admit the flow's host");

    {
        let scope = caps.oauth_host_scope();
        scope
            .attach(["127.0.0.1".to_string()])
            .expect("admit the refresh's host");
        // Its own host works...
        let handle = scope
            .net_request("GET", &b_host, &[], None)
            .expect("the scope reaches its own host");
        let status = caps.net_response_status(handle).expect("status");
        let _ = caps.net_close_response(handle);
        assert_eq!(status, 401);
        // ...and the flow's does not, through the scope.
        let err = scope
            .net_request("GET", &a_host, &[], None)
            .expect_err("a scope does not inherit a flow's hosts");
        assert!(err.to_string().contains("permission"), "{err}");
        // The flow still reaches its own while the scope is alive.
        let handle = caps
            .oauth_flow_net_request(flow, "GET", &a_host, &[], None)
            .expect("the flow's host is still admitted");
        let _ = caps.net_close_response(handle);
    }
    // Dropped: its hosts are gone, and the flow's are untouched.
    assert!(
        caps.oauth_flow_net_request(flow, "GET", &a_host, &[], None)
            .is_ok(),
        "the scope's drop released only its own hosts"
    );
    let scan = caps.oauth_live_scopes();
    assert_eq!(
        scan,
        vec![flow],
        "only the flow still holds hosts: {scan:?}"
    );
    let _ = caps.oauth_end(flow);
    assert!(caps.oauth_registry_is_empty());
}

// Verifies: NFR-21 across the begin->await window (gh #632). A sign-in is in
// flight from `begin`, and the caller registers a client and discovers the IdP
// before it reaches `oauth_await`; an interrupt that lands in that window must
// end the flow, not leave it sitting out the callback window. Comparing the
// generation read at *await* lost it, which CI 47556886808 caught in both the
// native and the WASM `interrupting_a_blocked_oauth_wait_returns_promptly` rows.
#[test]
fn a_cancel_between_begin_and_await_still_stops_the_flow() {
    let caps = oauth_caps("gh632-cancel-window");
    let (_redirect, flow) = caps.oauth_begin("/callback", "state-g").expect("begin");
    // The turn's interrupt, after the flow exists and before anyone awaits it.
    caps.cancel();
    let start = std::time::Instant::now();
    let err = caps
        .oauth_await(flow)
        .expect_err("a cancel that landed after begin stops this flow");
    assert!(err.to_string().contains("cancelled"), "{err}");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the wait returns promptly instead of sitting out the window: {:?}",
        start.elapsed()
    );
    assert!(
        caps.oauth_registry_is_empty(),
        "the cancelled flow left nothing behind: scopes {:?}",
        caps.oauth_live_scopes()
    );
}

// Verifies: gh #632 with gh #627 - a cancel that landed **before** a sign-in
// started does not stop it, and starting a flow does not have to clear the
// engine-wide latch to achieve that. `oauth_begin` used to clear it, which is
// exactly what let starting flow B re-arm flow A's cancel; the wait now compares
// the cancel **generation**, so a stale cancel is stale and a flow started
// afterwards runs (the rule `drive_cancellable` already follows).
#[test]
fn a_cancel_before_the_flow_started_does_not_stop_it() {
    let caps = oauth_caps("gh632-stale-cancel");
    // The user stopped the previous turn: the engine latch is set and stays set
    // until the next turn boundary.
    caps.cancel();
    let (redirect, flow) = caps.oauth_begin("/callback", "state-f").expect("begin");
    let (hostport, _) = bound_parts(&redirect);
    let waiter = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.oauth_await(flow))
    };
    std::thread::sleep(Duration::from_millis(150));
    let (status, _) = hit(&hostport, "/callback?code=fresh&state=state-f");
    assert!(status.contains("200"), "{status}");
    let params = waiter
        .join()
        .expect("waiter")
        .expect("a stale cancel does not poison a flow that starts afterwards");
    assert!(params.contains(&("code".to_string(), "fresh".to_string())));
    let _ = caps.oauth_end(flow);
}
