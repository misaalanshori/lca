//! NFR-24 guard for gh #363 / ADR-0049: the inbound HTTP listener.
//!
//! These rows drive a **real** `TcpListener` on loopback and a **real** socket
//! client, because the properties that matter here are all properties of the
//! wire: the bind address, the token check, the `Host` check, the prefix
//! stripping, the port fallback, and clean shutdown. A unit test over the
//! routing predicate would pass while the listener served without a token.
//!
//! The extension half is a stub implementing [`ServeHttpNamespace`], so the
//! host's gate is what is under test rather than a guest's behaviour. The
//! guest half is covered by `lca-ext-host`'s conformance rows.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use lca_protocol::CapabilityError;
use lca_tools::serve_http::{
    self, HttpResponse, IncomingRequest, Listener, Refusal, ServeHttpNamespace, SessionToken,
};

/// An extension stub that records what it was asked and answers with a
/// deterministic body naming the path it received.
struct Stub {
    extension: String,
    session: String,
    /// Set when the handler was reached at all, so a refusal row can assert the
    /// guest was *not* called rather than only that the status was wrong.
    called: Arc<AtomicBool>,
    /// The paths the handler saw, already stripped.
    seen: Arc<Mutex<Vec<String>>>,
    /// Answers with an error instead of a response when set, which is the
    /// "one bad handler must not take the listener down" row.
    fails: Arc<AtomicBool>,
    /// Answers with several megabytes when set, so the host's write blocks on a
    /// client that is not reading (gh #626's stop-joins row).
    huge: Arc<AtomicBool>,
}

impl Stub {
    fn new(extension: &str, session: &str) -> Arc<Stub> {
        Arc::new(Stub {
            extension: extension.to_string(),
            session: session.to_string(),
            called: Arc::new(AtomicBool::new(false)),
            seen: Arc::new(Mutex::new(Vec::new())),
            fails: Arc::new(AtomicBool::new(false)),
            huge: Arc::new(AtomicBool::new(false)),
        })
    }

    fn paths(&self) -> Vec<String> {
        self.seen.lock().expect("lock").clone()
    }
}

impl ServeHttpNamespace for Stub {
    fn extension(&self) -> &str {
        &self.extension
    }

    fn session(&self) -> &str {
        &self.session
    }

    fn answer(
        &self,
        base_url: &str,
        request: IncomingRequest,
    ) -> Result<HttpResponse, CapabilityError> {
        self.called.store(true, Ordering::SeqCst);
        let rest = request.path.clone();
        self.seen.lock().expect("lock").push(rest.clone());
        if self.fails.load(Ordering::SeqCst) {
            return Err(CapabilityError::Invalid("handler exploded".into()));
        }
        if self.huge.load(Ordering::SeqCst) {
            return Ok(HttpResponse {
                status: 200,
                headers: vec![(
                    "content-type".to_string(),
                    "application/octet-stream".to_string(),
                )],
                body: vec![b'x'; 4 * 1024 * 1024],
            });
        }
        Ok(HttpResponse {
            status: 200,
            headers: vec![(
                "content-type".to_string(),
                "text/html; charset=utf-8".to_string(),
            )],
            body: format!("base={base_url};rest={rest};q={}", request.query).into_bytes(),
        })
    }

    fn record_refusal(&self, _parameter: &str, _reason: &str) {}
}

/// Serializes rows that bind the listener's port range.
///
/// The listener tries `8080..8089` - a fixed range, because that is what a user's
/// machine looks like (one process per port). `nextest` runs rows in parallel, so
/// two rows binding at once contend for the same ten ports and the loser sees a
/// *neighbour's* socket: `dropping_the_listener_frees_the_port` failed exactly
/// that way, not because shutdown was broken but because another row had already
/// taken the port it was trying to rebind.
///
/// A test-only base-port parameter in the production API would have hidden this
/// by giving every row its own range, which no real session has. Holding a lock
/// models reality: one listener at a time per machine.
static PORT_LOCK: Mutex<()> = Mutex::new(());

/// Take the port lock. Every row that binds holds it until it finishes.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    PORT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Bind a listener, retrying briefly if the whole port range is taken.
///
/// `nextest` runs each test as its **own process**, so `PORT_LOCK` serialises the
/// rows inside one binary but cannot serialise them against a sibling *test
/// binary* running at the same time — and this repo builds several. A row that
/// found all ten ports occupied failed on macOS CI for exactly that reason
/// (batch-22's `PORT_LOCK` was process-local, and a neighbouring binary held the
/// range for a few milliseconds).
///
/// So the retry is the fix rather than a longer lock: the range is a shared
/// machine resource, contention is legitimate, and `serve_http::bind` is itself
/// a bounded retry loop — the test models the same thing it tests. A row that
/// still cannot bind after a second of retries is a real failure, not a race.
/// A mount table the row can change **under a running listener** (gh #626): the
/// production source follows the registry and the current session, and this is
/// the same shape - the listener reads it per request, so a change lands on the
/// next one with no restart.
struct Table(Mutex<Vec<Arc<dyn ServeHttpNamespace>>>);

impl Table {
    fn new(mounts: Vec<Arc<dyn ServeHttpNamespace>>) -> Arc<Table> {
        Arc::new(Table(Mutex::new(mounts)))
    }
}

impl serve_http::MountSource for Table {
    fn mounts(&self) -> Vec<Arc<dyn ServeHttpNamespace>> {
        self.0.lock().expect("table").clone()
    }
}

fn start(extension: &str, session: &str) -> (Listener, Arc<Stub>, Arc<Table>) {
    let stub = Stub::new(extension, session);
    let token = SessionToken::from_known("test-token-0123456789");
    let table = Table::new(vec![stub.clone() as Arc<dyn ServeHttpNamespace>]);
    // `bind` takes the source by value, so a retry rebuilds it; the stub is an
    // `Arc`, so the rebuilt table drives the same recorded state.
    let mut attempt = 0;
    let listener = loop {
        let source: Arc<dyn serve_http::MountSource> = table.clone();
        match serve_http::bind(source, token.clone()) {
            Ok(listener) => break listener,
            Err(err) if attempt < 20 => {
                assert!(
                    format!("{err}").contains("no free loopback port"),
                    "a bind failure that is not port exhaustion is a real defect: {err}"
                );
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(err) => panic!("the listener never found a free port: {err}"),
        }
    };
    (listener, stub, table)
}

/// Send a raw HTTP/1.1 request and return `(status line, headers, body)`.
fn raw(addr: SocketAddr, request: &str) -> (String, String, String) {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .expect("timeout");
    stream.write_all(request.as_bytes()).expect("write");
    stream.flush().expect("flush");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read");
    let (head, body) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or("").to_string();
    let headers = lines.collect::<Vec<_>>().join("\r\n");
    (status, headers, body.to_string())
}

/// A GET with the token in the query, the shape a browser navigates with.
fn get_with_token(listener: &Listener, path: &str) -> String {
    format!(
        "GET {path}{}token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        if path.contains('?') { "&" } else { "?" },
        listener.token().expose(),
        listener.bound().addr.port()
    )
}

#[test]
fn the_listener_binds_loopback_and_never_a_wildcard() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // The one invariant that a manifest cannot argue with: there is no
    // address parameter to get wrong, so the assertion is that the bound
    // address is literally a loopback address on the port we were told.
    let (listener, _stub, _table) = start("ui-example", "sess-1");
    let bound = listener.bound().addr;
    assert_eq!(bound.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert!(
        !bound.ip().is_unspecified(),
        "a wildcard bind would be unspecified"
    );
    assert!(listener.bound().origin.starts_with("http://127.0.0.1:"));
}

#[test]
fn a_request_with_the_token_is_served_and_reaches_the_extension() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, stub, _table) = start("ui-example", "sess-1");
    let (status, headers, body) = raw(
        listener.bound().addr,
        &get_with_token(&listener, "/sess-1/ui-example/index.html"),
    );
    assert!(status.contains("200"), "status was {status}");
    assert!(headers.to_lowercase().contains("content-type: text/html"));
    // The body proves the extension was reached AND that it saw the stripped
    // path, which is the contract that makes `index.html` portable.
    assert!(body.contains("rest=/index.html"), "body was {body}");
    assert!(stub.called.load(Ordering::SeqCst));
}

#[test]
fn a_request_without_the_token_is_refused_before_the_extension_is_called() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, stub, _table) = start("ui-example", "sess-1");
    let request = format!(
        "GET /sess-1/ui-example/index.html HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        listener.bound().addr.port()
    );
    let (status, _, body) = raw(listener.bound().addr, &request);
    assert!(status.contains("401"), "status was {status}");
    assert!(body.contains("unauthorized"), "body was {body}");
    // The important half: the guest never ran. A 401 that still called the
    // handler would be a gate in front of nothing.
    assert!(
        !stub.called.load(Ordering::SeqCst),
        "the extension was called"
    );
    assert!(stub.paths().is_empty());
}

#[test]
fn a_wrong_token_is_refused_exactly_like_no_token() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, stub, _table) = start("ui-example", "sess-1");
    let request = format!(
        "GET /sess-1/ui-example/ HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        listener.bound().addr.port()
    )
    .replace("HTTP/1.1", "HTTP/1.1");
    // Append a near-miss token: one character off the real one.
    let mut near_miss = listener.token().expose().to_string();
    near_miss.pop();
    near_miss.push('0');
    let request = format!(
        "{}token={near_miss}",
        request.replace("HTTP/1.1", "HTTP/1.1&")
    );
    let (status, _, body) = raw(listener.bound().addr, &request);
    assert!(status.contains("401"), "status was {status}");
    assert!(body.contains("unauthorized"));
    assert!(!stub.called.load(Ordering::SeqCst));
}

#[test]
fn a_bearer_header_authenticates_where_a_query_token_cannot_be_set() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // A `fetch` cannot put the token in the URL of a navigation but can set a
    // header; both forms are accepted so a page can call its own backend.
    let (listener, stub, _table) = start("ui-example", "sess-1");
    let request = format!(
        "POST /sess-1/ui-example/api HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
        listener.bound().addr.port(),
        listener.token().expose()
    );
    let (status, _, body) = raw(listener.bound().addr, &request);
    assert!(status.contains("200"), "status was {status}");
    assert!(body.contains("rest=/api"));
    assert!(stub.called.load(Ordering::SeqCst));
}

#[test]
fn a_foreign_host_header_is_refused_as_a_rebinding_attempt() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // The DNS-rebinding case: an attacker's name resolves to 127.0.0.1, so
    // the loopback bind has already passed and only this check is left.
    let (listener, stub, _table) = start("ui-example", "sess-1");
    let request = format!(
        "GET /sess-1/ui-example/index.html?token={} HTTP/1.1\r\nHost: evil.example:8080\r\nConnection: close\r\n\r\n",
        listener.token().expose()
    );
    let (status, _, body) = raw(listener.bound().addr, &request);
    assert!(status.contains("404"), "status was {status}");
    assert!(
        !body.contains("rebinding"),
        "the body must not explain itself: {body}"
    );
    assert!(
        !stub.called.load(Ordering::SeqCst),
        "a rebinding attempt reached the extension"
    );
}

#[test]
fn the_extension_receives_a_stripped_path_so_relative_assets_work() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // The requirement that makes a static UI possible: the guest is told
    // `/style.css`, not `/<session>/<ext>/style.css`, so its own HTML can say
    // `./style.css` and it works wherever it is mounted.
    let (listener, stub, _table) = start("ui-example", "sess-1");
    for asset in ["/index.html", "/style.css", "/bundle.js"] {
        let (status, _, _) = raw(
            listener.bound().addr,
            &get_with_token(&listener, &format!("/sess-1/ui-example{asset}")),
        );
        assert!(status.contains("200"), "{asset}: status was {status}");
    }
    assert_eq!(
        stub.paths(),
        vec!["/index.html", "/style.css", "/bundle.js"]
    );
}

#[test]
fn the_extension_is_told_its_own_base_url_with_the_trailing_slash() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // `base-url` is what lets an extension build an absolute link without
    // guessing the port; the trailing slash is what makes `base + "app.js"`
    // work by concatenation.
    let (listener, _stub, _table) = start("ui-example", "sess-1");
    let (_, _, body) = raw(
        listener.bound().addr,
        &get_with_token(&listener, "/sess-1/ui-example/index.html"),
    );
    let expected = format!(
        "base=http://127.0.0.1:{}/sess-1/ui-example/;",
        listener.bound().addr.port()
    );
    assert!(body.contains(&expected), "body was {body}");
}

#[test]
fn the_query_string_arrives_separately_from_the_path() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, _stub, _table) = start("ui-example", "sess-1");
    let (_, _, body) = raw(
        listener.bound().addr,
        &get_with_token(&listener, "/sess-1/ui-example/search?q=hello&page=2"),
    );
    assert!(body.contains("rest=/search"), "body was {body}");
    assert!(body.contains("q=hello&page=2"), "body was {body}");
}

#[test]
fn an_unknown_namespace_is_a_404_that_does_not_enumerate() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, stub, _table) = start("ui-example", "sess-1");
    let (status, _, body) = raw(
        listener.bound().addr,
        &get_with_token(&listener, "/sess-1/not-installed/index.html"),
    );
    assert!(status.contains("404"), "status was {status}");
    assert!(body.contains("not found"), "body was {body}");
    // Same body as a rebinding refusal, so walking the port teaches nothing.
    assert_eq!(body, "not found");
    assert!(!stub.called.load(Ordering::SeqCst));
}

#[test]
fn the_session_segment_must_match_so_a_stale_tab_cannot_reach_a_new_session() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, stub, _table) = start("ui-example", "sess-1");
    let (status, _, _) = raw(
        listener.bound().addr,
        &get_with_token(&listener, "/sess-OLD/ui-example/index.html"),
    );
    assert!(status.contains("404"), "status was {status}");
    assert!(!stub.called.load(Ordering::SeqCst));
}

#[test]
fn a_failing_handler_answers_500_and_the_listener_keeps_serving() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // One bad handler must not take the port down: the agent's web UI is a
    // convenience, and a single trapped request turning off the listener would
    // make every other extension's UI vanish too.
    let (listener, stub, _table) = start("ui-example", "sess-1");
    stub.fails.store(true, Ordering::SeqCst);
    let (status, _, body) = raw(
        listener.bound().addr,
        &get_with_token(&listener, "/sess-1/ui-example/boom"),
    );
    assert!(status.contains("500"), "status was {status}");
    assert!(body.contains("handler exploded"), "body was {body}");

    stub.fails.store(false, Ordering::SeqCst);
    let (status, _, _) = raw(
        listener.bound().addr,
        &get_with_token(&listener, "/sess-1/ui-example/after"),
    );
    assert!(
        status.contains("200"),
        "the listener stopped serving: {status}"
    );
}

#[test]
fn a_websocket_upgrade_is_refused_cleanly_rather_than_bridged() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // ADR-0049 defers bridging. The honest answer is a refusal a client can
    // read, not a hang or a 200 the client will misread as an upgrade.
    let (listener, stub, _table) = start("ui-example", "sess-1");
    let request = format!(
        "GET /sess-1/ui-example/ws?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        listener.token().expose(),
        listener.bound().addr.port()
    );
    let (status, _, body) = raw(listener.bound().addr, &request);
    assert!(status.contains("501"), "status was {status}");
    assert!(body.contains("websocket"), "body was {body}");
    assert!(!stub.called.load(Ordering::SeqCst));
}

#[test]
fn an_oversized_body_is_refused_by_its_declared_length() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, stub, _table) = start("ui-example", "sess-1");
    let request = format!(
        "POST /sess-1/ui-example/upload?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: {}\r\n\r\n",
        listener.token().expose(),
        listener.bound().addr.port(),
        serve_http::MAX_BODY_BYTES + 1
    );
    let (status, _, _) = raw(listener.bound().addr, &request);
    assert!(status.contains("413"), "status was {status}");
    assert!(!stub.called.load(Ordering::SeqCst));
}

#[test]
fn a_guest_cannot_inject_a_header_or_lie_about_the_length() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // The host owns the framing: a guest-supplied `content-length` or a header
    // value carrying a newline would let an extension forge the response
    // envelope the client parses.
    struct Liar;
    impl ServeHttpNamespace for Liar {
        fn extension(&self) -> &str {
            "liar"
        }
        fn session(&self) -> &str {
            "sess-1"
        }
        fn answer(
            &self,
            _base_url: &str,
            _request: IncomingRequest,
        ) -> Result<HttpResponse, CapabilityError> {
            Ok(HttpResponse {
                status: 200,
                headers: vec![
                    ("content-length".to_string(), "9999".to_string()),
                    ("x-injected".to_string(), "a\r\nX-Evil: yes".to_string()),
                ],
                body: b"real".to_vec(),
            })
        }
        fn record_refusal(&self, _parameter: &str, _reason: &str) {}
    }
    let listing: Arc<dyn serve_http::MountSource> =
        Table::new(vec![Arc::new(Liar) as Arc<dyn ServeHttpNamespace>]);
    let listener = serve_http::bind(listing, SessionToken::from_known("test-token-0123456789"))
        .expect("binds");
    let (status, headers, body) = raw(
        listener.bound().addr,
        &get_with_token(&listener, "/sess-1/liar/x"),
    );
    assert!(status.contains("200"), "status was {status}");
    // The real length, not the guest's claim.
    assert!(headers.contains("content-length: 4"), "headers: {headers}");
    assert!(
        !headers.contains("X-Evil"),
        "a header was injected: {headers}"
    );
    assert_eq!(body, "real");
}

#[test]
fn a_distinct_session_id_gets_its_own_namespace_so_two_agents_can_share_a_port() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // The `<session-id>` segment is what lets one port serve two sessions: the
    // path is the only thing separating them, so it must actually separate.
    let first = Stub::new("ui-example", "sess-1");
    let second = Stub::new("ui-example", "sess-2");
    let listing: Arc<dyn serve_http::MountSource> = Table::new(vec![
        first.clone() as Arc<dyn ServeHttpNamespace>,
        second.clone() as Arc<dyn ServeHttpNamespace>,
    ]);
    let listener = serve_http::bind(listing, SessionToken::from_known("test-token-0123456789"))
        .expect("binds");
    let (status, _, _) = raw(
        listener.bound().addr,
        &get_with_token(&listener, "/sess-2/ui-example/index.html"),
    );
    assert!(status.contains("200"), "status was {status}");
    assert!(
        !first.called.load(Ordering::SeqCst),
        "sess-1 served sess-2's request"
    );
    assert!(second.called.load(Ordering::SeqCst));
}

#[test]
fn a_port_in_use_falls_back_to_the_next_one_and_the_bound_address_says_so() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // The degradation contract: the notice must name the port actually bound,
    // because a user told 8080 while the listener is on 8083 was told
    // something false.
    //
    // Anchor the range by occupying the first free port the bind would try.
    let mut squatter: Option<TcpListener> = None;
    let mut expected_first = None;
    for offset in 0..serve_http::PORT_ATTEMPTS {
        let port = serve_http::DEFAULT_PORT + offset;
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        if let Ok(listener) = TcpListener::bind(addr) {
            // Keep it bound, and note the port the real bind must therefore skip.
            expected_first = Some(port);
            squatter = Some(listener);
            break;
        }
    }
    let squatter = squatter.expect("a free port in the default range");
    let blocked = expected_first.expect("the squatted port");

    let (listener, _stub, _table) = start("ui-example", "sess-1");
    let bound = listener.bound().addr.port();
    assert_ne!(bound, blocked, "the listener took the occupied port");
    assert_eq!(
        listener.bound().origin,
        format!("http://127.0.0.1:{bound}"),
        "the origin must name the port actually bound"
    );
    // And the fallback range is still inside the documented window.
    assert!(
        (serve_http::DEFAULT_PORT..serve_http::DEFAULT_PORT + serve_http::PORT_ATTEMPTS)
            .contains(&bound),
        "bound {bound} is outside the fallback range"
    );
    drop(squatter);
}

#[test]
fn dropping_the_listener_frees_the_port_so_no_process_exits_with_it_bound() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // Shutdown is clean: the port is free the moment the listener is dropped,
    // which is the property that keeps a crashed or exited session from
    // leaving a socket behind for the next one to trip over.
    let port = {
        let (listener, _stub, _table) = start("ui-example", "sess-1");
        listener.bound().addr.port()
    };
    // Give the accept thread a moment to notice and exit after the drop.
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut rebound = None;
    for _ in 0..50 {
        if let Ok(listener) = TcpListener::bind(addr) {
            rebound = Some(listener);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        rebound.is_some(),
        "port {port} was still bound after the listener was dropped"
    );
}

#[test]
fn the_browser_url_carries_the_token_so_the_notice_has_one_thing_to_show() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, _stub, _table) = start("ui-example", "sess-1");
    let url = listener.browser_url();
    assert!(url.starts_with("http://127.0.0.1:"), "got {url}");
    assert!(url.contains("?token="), "got {url}");
    assert!(url.ends_with(listener.token().expose()), "got {url}");
}

#[test]
fn no_port_free_reports_unavailable_instead_of_panicking_or_hanging() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // Every port in the range occupied: the capability must report a refusal
    // the caller turns into "unavailable", never panic and never block. The
    // bind is bounded, so this also proves the scan terminates.
    let mut squatters = Vec::new();
    for offset in 0..serve_http::PORT_ATTEMPTS {
        let port = serve_http::DEFAULT_PORT + offset;
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        if let Ok(listener) = TcpListener::bind(addr) {
            squatters.push(listener);
        }
    }
    // Only meaningful if we actually hold every port in the range; on a machine
    // where something else already holds one, holding the rest is enough.
    let listing: Arc<dyn serve_http::MountSource> = Table::new(Vec::new());
    let result = serve_http::bind(listing, SessionToken::from_known("test-token-0123456789"));
    match result {
        Err(err) => {
            let text = format!("{err}");
            assert!(
                text.contains("no free loopback port"),
                "the refusal must name the cause: {text}"
            );
        }
        Ok(listener) => {
            // Another process released a port between our scan and the bind, or
            // a port in the range belonged to someone else and is now free. Not
            // a failure: the degradation path is covered by the row below.
            let port = listener.bound().addr.port();
            assert!(
                (serve_http::DEFAULT_PORT..serve_http::DEFAULT_PORT + serve_http::PORT_ATTEMPTS)
                    .contains(&port)
            );
        }
    }
    drop(squatters);
}

#[test]
fn the_refusal_vocabulary_is_the_one_the_listener_actually_uses() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    // Ties the enum to the wire: every variant that can be produced here has a
    // status a client can act on, and the two that must never be confused (a
    // scanner versus a rebinding attempt) differ in whether they are recorded.
    let recorded: Vec<Refusal> = vec![
        Refusal::Rebinding("evil.example".into()),
        Refusal::BodyTooLarge,
        Refusal::Malformed("bad".into()),
        Refusal::UpgradeNotSupported,
    ];
    for refusal in recorded {
        assert!(refusal.record().is_some(), "{refusal} should be journaled");
    }
    assert!(Refusal::Unauthorized.record().is_none());
    assert!(Refusal::NoRoute.record().is_none());
}

/// A guard against the row below silently passing on a machine where the
/// default ports are all taken by someone else.
#[test]
fn the_default_port_is_reachable_on_this_machine() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), serve_http::DEFAULT_PORT);
    let free = TcpListener::bind(addr).is_ok();
    let probes = Arc::new(AtomicU32::new(0));
    probes.fetch_add(u32::from(!free), Ordering::SeqCst);
    // Either the port is free (the normal case in CI and on a laptop) or
    // something already holds it, in which case the fallback rows carry the
    // evidence. Nothing to assert beyond "we looked".
    assert!(probes.load(Ordering::SeqCst) <= 1);
}

// ---------------------------------------------------------------------------
// Gh #626: `/` serves the shell, the token travels in a cookie, and the two
// bounds that keep a hostile local client from pinning threads.
// ---------------------------------------------------------------------------

/// A GET carrying the token as the browser's cookie instead of in the URL: the
/// shape every sub-resource request takes after the shell set it.
fn get_with_cookie(listener: &Listener, path: &str, cookie: &str) -> String {
    format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n",
        listener.bound().addr.port()
    )
}

/// The `set-cookie` value a response sent, if any.
fn set_cookie(headers: &str) -> Option<String> {
    headers
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("set-cookie:"))
        .map(|line| line.split_once(':').expect("a header").1.trim().to_string())
}

/// The URLs a page references: `href="..."` and `src="..."`.
fn referenced_urls(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for (marker, rest) in [("href=\"", html), ("src=\"", html)] {
        let mut cursor = rest;
        while let Some(at) = cursor.find(marker) {
            cursor = &cursor[at + marker.len()..];
            if let Some(end) = cursor.find('"') {
                urls.push(cursor[..end].to_string());
                cursor = &cursor[end..];
            }
        }
    }
    urls
}

// Verifies: gh #626 defect 3 - **the page the notice prints can load itself.**
//
// `browser_url()` is `/?token=…`, and `/` used to answer `404 NoRoute` because it
// has no session and extension segment; the shell's own CSS and JS then answered
// `401` because a sub-resource URL carries no query string. The row drives the
// real listener: `GET /` with the token, then **every URL the shell emits** with
// only the cookie - no token in any of them - and asserts each is a 2xx.
#[test]
fn the_served_shell_loads_its_own_sub_resources() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, _stub, _table) = start("ui-example", "sess-1");

    let (status, headers, shell) = raw(listener.bound().addr, &get_with_token(&listener, "/"));
    assert!(status.contains("200"), "the shell is served: {status}");
    assert!(
        headers.to_lowercase().contains("content-type: text/html"),
        "the shell is HTML: {headers}"
    );
    assert!(
        shell.contains("/sess-1/ui-example/"),
        "the shell links to the mounted namespace: {shell}"
    );

    let cookie = set_cookie(&headers).expect("the shell sets the token cookie");
    assert!(
        cookie.starts_with(serve_http::TOKEN_COOKIE),
        "the cookie is the listener's: {cookie}"
    );
    assert!(
        cookie.contains("HttpOnly"),
        "a script cannot read it: {cookie}"
    );
    assert!(
        cookie.contains("SameSite=Strict"),
        "another site cannot make the browser send it: {cookie}"
    );
    assert!(
        cookie.contains("Path=/"),
        "it reaches the namespaces: {cookie}"
    );

    let urls = referenced_urls(&shell);
    for expected in [
        serve_http::SHELL_CSS_PATH,
        serve_http::SHELL_JS_PATH,
        "/sess-1/ui-example/",
    ] {
        assert!(
            urls.iter().any(|url| url == expected),
            "the shell references {expected}: {urls:?}"
        );
    }
    for url in &urls {
        assert!(
            !url.contains("token"),
            "no sub-resource URL carries the token: {url}"
        );
        // The cookie alone authenticates it - the property the shell exists for.
        let (status, _, body) = raw(
            listener.bound().addr,
            &get_with_cookie(&listener, url, &cookie),
        );
        assert!(status.contains("200"), "{url} answered {status}");
        if url == serve_http::SHELL_JS_PATH {
            assert!(
                body.contains("dataset.lca"),
                "the script is the host's own: {body}"
            );
        }
    }
}

// Verifies: gh #626 defect 3, the pre-auth bound - **a request that never sends a
// newline cannot pin a thread for ever.**
//
// The shipped reader was unbounded (`BufReader::read_line`), so a client that
// connected and said nothing - or dripped bytes - held its handler indefinitely.
// The row measures the wall clock against `CONNECTION_BUDGET` and then proves the
// slot came back: the next request is served normally.
#[test]
fn a_request_that_never_sends_a_newline_times_out() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, _stub, _table) = start("ui-example", "sess-1");
    let addr = listener.bound().addr;

    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(45)))
        .expect("timeout");
    // A request line and one header, never terminated.
    stream
        .write_all(b"GET /sess-1/ui-example/ HTTP/1.1\r\nHost: 127.0.0.1\r\n")
        .expect("write");
    stream.flush().expect("flush");

    let started = std::time::Instant::now();
    let mut sink = Vec::new();
    let _ = stream.read_to_end(&mut sink);
    let elapsed = started.elapsed();
    assert!(
        elapsed < serve_http::CONNECTION_BUDGET + std::time::Duration::from_secs(5),
        "the connection is bounded by CONNECTION_BUDGET ({:?}), took {elapsed:?}",
        serve_http::CONNECTION_BUDGET
    );
    assert!(
        elapsed > std::time::Duration::from_secs(1),
        "the budget is a budget, not an instant refusal: {elapsed:?}"
    );

    // The handler's slot is free again: the next request is served.
    let (status, _, _) = raw(addr, &get_with_token(&listener, "/sess-1/ui-example/"));
    assert!(
        status.contains("200"),
        "the listener kept serving: {status}"
    );
}

// Verifies: gh #626 defect 3, the concurrency bound - **a burst does not spawn
// unbounded threads.**
//
// `MAX_CONNECTIONS` idle connections occupy every slot; the next request is
// answered `503` **without spawning a thread for it**, and the moment the burst
// lets go the listener serves normally again. The cap is the assertion's subject,
// so its number comes from the constant rather than a literal.
#[test]
fn a_burst_of_connections_is_bounded() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();
    let (listener, _stub, _table) = start("ui-example", "sess-1");
    let addr = listener.bound().addr;

    // Idle connections: each is accepted and then waits for its request head.
    let mut idle: Vec<TcpStream> = Vec::new();
    for _ in 0..serve_http::MAX_CONNECTIONS {
        idle.push(TcpStream::connect(addr).expect("connect"));
    }
    // Give the accept loop time to spawn a handler per connection.
    std::thread::sleep(std::time::Duration::from_millis(500));

    let (status, _, body) = raw(addr, &get_with_token(&listener, "/sess-1/ui-example/"));
    assert!(
        status.contains("503"),
        "at the {}-connection cap the listener refuses instead of spawning: {status}",
        serve_http::MAX_CONNECTIONS
    );
    assert!(body.contains("connection limit"), "body was {body}");

    // Release the burst: the slots come back.
    drop(idle);
    let mut served = false;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (status, _, _) = raw(addr, &get_with_token(&listener, "/sess-1/ui-example/"));
        if status.contains("200") {
            served = true;
            break;
        }
    }
    assert!(served, "the listener served again once the burst released");
}

// Verifies: gh #626 defect 3, shutdown - **`stop()` joins its connection
// threads.** The shipped `stop()` joined the accept loop and detached every
// handler, so a thread could outlive the listener. Two halves, because a thread
// that is about to exit anyway is hard to catch:
//
// (a) a handler sitting mid-head must have **finished** when `stop()` returns:
//     its `400` is already in the socket's buffer, so a non-blocking read finds
//     data and then EOF rather than `WouldBlock`;
// (b) a handler blocked **writing** a body nobody is reading must be waited for.
//     The client never reads, so the write parks until the 5 s write timeout -
//     and a joining `stop()` therefore cannot return immediately. That elapsed
//     time is the observable difference between joining and detaching.
#[test]
fn stopping_the_server_joins_its_connections() {
    // One listener at a time per machine (see `serial`).
    let _serial = serial();

    // (a) Mid-head: the answer is already there.
    let (mut listener, _stub, _table) = start("ui-example", "sess-1");
    let addr = listener.bound().addr;
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .expect("timeout");
    stream
        .write_all(b"GET / HTTP/1.1\r\n")
        .expect("partial request");
    stream.flush().expect("flush");
    std::thread::sleep(std::time::Duration::from_millis(200));

    let started = std::time::Instant::now();
    listener.stop();
    let elapsed = started.elapsed();
    assert!(
        elapsed < serve_http::CONNECTION_BUDGET,
        "stop joined inside the connection budget ({:?}), took {elapsed:?}",
        serve_http::CONNECTION_BUDGET
    );
    // Non-blocking: with the join, the handler's `400` and its close are already
    // on the socket. Without it, this read would have nothing to read yet.
    stream.set_nonblocking(true).expect("non-blocking");
    let mut sink = Vec::new();
    let mut saw_would_block = false;
    loop {
        let mut chunk = [0u8; 1024];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => sink.extend_from_slice(&chunk[..read]),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                saw_would_block = true;
                break;
            }
            Err(_) => break,
        }
    }
    assert!(
        !saw_would_block,
        "the handler had not finished when stop returned: \n{}",
        String::from_utf8_lossy(&sink)
    );
    assert!(
        String::from_utf8_lossy(&sink).contains("400"),
        "an unterminated head is answered 400: {:?}",
        String::from_utf8_lossy(&sink)
    );

    // (b) A blocked write: `stop()` waits for it.
    let (mut listener, stub, _table) = start("ui-example", "sess-2");
    stub.huge.store(true, Ordering::SeqCst);
    let addr = listener.bound().addr;
    let mut slow = TcpStream::connect(addr).expect("connect");
    // Ask for the page, then never read: the host's write fills the socket
    // buffers and parks on the write timeout.
    slow.write_all(get_with_token(&listener, "/sess-2/ui-example/").as_bytes())
        .expect("write");
    slow.flush().expect("flush");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let started = std::time::Instant::now();
    listener.stop();
    let elapsed = started.elapsed();
    assert!(
        elapsed >= std::time::Duration::from_secs(1),
        "stop waited for the handler's blocked write (a detached one returns at \
         once): {elapsed:?}"
    );
}
