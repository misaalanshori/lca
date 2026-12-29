//! Gh #767: a stop flag drops the in-flight exchange, which closes the HTTP
//! connection instead of leaving an abandoned thread blocked on a read.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_tools::{CancelFlag, Capabilities, CapabilityGrants};

struct Ask;
impl PermissionPrompt for Ask {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Denied
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn caps(name: &str, url: &str) -> Capabilities {
    let root = lca_testkit::scratch_path(&format!("lca-net-stop-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let host = url
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or("127.0.0.1")
        .to_string();
    Capabilities::new(
        "net-stop",
        CapabilityGrants {
            net_declared: true,
            adhoc_net: vec![lca_permissions::parse_net_pattern(&host).expect("pattern")],
            ..CapabilityGrants::default()
        },
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Ask)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    )
}

/// Wait until the peer socket reports EOF, with a deadline; returns whether it
/// closed inside the window.
fn closed_within(stream: &mut std::net::TcpStream, window: Duration) -> bool {
    let deadline = Instant::now() + window;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    while Instant::now() < deadline {
        let mut buf = [0u8; 64];
        match stream.read(&mut buf) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => return true,
        }
    }
    false
}

// Verifies: gh #767 - stopping a request before the server answers the head
// drops the exchange and the server sees the connection close.
#[test]
fn a_stopped_request_closes_the_connection_before_the_head() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let url = format!("http://{addr}/mcp");
    let (seen_tx, seen_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        seen_tx.send(()).expect("signal");
        closed_within(&mut stream, Duration::from_secs(3))
    });
    let caps = caps("before-head", &url);
    let stop = CancelFlag::new();
    let stop_for_call = stop.clone();
    let url_for_call = url.clone();
    let caller = std::thread::spawn(move || {
        caps.net_request_until("POST", &url_for_call, &[], Some(b"{}"), &stop_for_call)
    });
    seen_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("server saw the request");
    let started = Instant::now();
    stop.cancel();
    let outcome = caller.join().expect("caller");
    let err = outcome.expect_err("the stopped request returns an error");
    assert!(
        err.to_string().contains("request stopped"),
        "the stop is named: {err}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        server.join().expect("server"),
        "the stopped request closed its connection"
    );
}

// Verifies: gh #767 - stopping a body read closes the connection of a server
// that sent headers and then went silent.
#[test]
fn a_stopped_read_closes_the_connection_of_a_silent_body() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let url = format!("http://{addr}/mcp");
    let (headers_sent, headers_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: 1000000\r\n\r\n",
            )
            .expect("write head");
        headers_sent.send(()).expect("signal");
        closed_within(&mut stream, Duration::from_secs(3))
    });
    let caps = caps("silent-body", &url);
    let handle = caps
        .net_request("POST", &url, &[], Some(b"{}"))
        .expect("head arrives");
    headers_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("head sent");
    let stop = CancelFlag::new();
    let stop_for_read = stop.clone();
    let reader = std::thread::spawn(move || {
        let outcome = caps.net_read_body_until(handle, 4096, &stop_for_read);
        let _ = caps.net_close_response(handle);
        outcome
    });
    std::thread::sleep(Duration::from_millis(100));
    stop.cancel();
    let outcome = reader.join().expect("reader");
    let err = outcome.expect_err("the stopped read returns an error");
    assert!(
        err.to_string().contains("request stopped"),
        "the stop is named: {err}"
    );
    assert!(
        server.join().expect("server"),
        "the stopped body read closed its connection"
    );
}
