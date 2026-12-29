//! The shared loopback HTTP server (gh #753): a late client is answered, a
//! silent client does not block the next one, requests arrive whole, and
//! dropping the server releases its thread and port.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::io::{Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs as _};
use std::time::{Duration, Instant};

use lca_testkit::{LoopbackResponse, LoopbackServer};

fn connect(server: &LoopbackServer) -> TcpStream {
    let addr = format!("127.0.0.1:{}", server.port())
        .to_socket_addrs()
        .expect("resolve")
        .next()
        .expect("one address");
    TcpStream::connect(addr).expect("connect")
}

fn read_to_end(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).expect("read answer");
    String::from_utf8_lossy(&bytes).into_owned()
}

#[test]
fn the_testkit_server_answers_a_client_that_sends_late() {
    let server = LoopbackServer::start(|_| LoopbackResponse::text("late answer"));
    let mut stream = connect(&server);
    std::thread::sleep(Duration::from_millis(50));
    stream
        .write_all(b"GET /late HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n")
        .expect("send late request");
    let answer = read_to_end(&mut stream);
    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
    assert!(answer.ends_with("late answer"), "{answer}");
}

#[test]
fn a_silent_client_does_not_hold_up_the_next_one() {
    let server = LoopbackServer::start(|_| LoopbackResponse::text("answered"));
    let _silent = connect(&server);
    let started = Instant::now();
    let mut second = connect(&server);
    second
        .write_all(b"GET /second HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n")
        .expect("send second request");
    let answer = read_to_end(&mut second);
    assert!(answer.ends_with("answered"), "{answer}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the second client waited {:?}",
        started.elapsed()
    );
}

#[test]
fn a_request_arrives_with_its_method_headers_and_body() {
    let server = LoopbackServer::start(|_| LoopbackResponse::text("ok"));
    let mut stream = connect(&server);
    let body = "x".repeat(20_000);
    let head = format!(
        "POST /a?b=1 HTTP/1.1\r\nhost: 127.0.0.1\r\nX-Mixed-Case: value\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).expect("send head");
    stream
        .write_all(body.as_bytes())
        .expect("send body in second write");
    let _ = read_to_end(&mut stream);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path(), "/a");
    assert_eq!(request.header("x-mixed-case"), Some("value"));
    assert_eq!(request.body, body.as_bytes());
}

#[test]
fn a_refusing_server_counts_connections_and_answers_nothing() {
    let server = LoopbackServer::refusing();
    let mut stream = connect(&server);
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let mut buffer = [0u8; 16];
    let read = stream.read(&mut buffer);
    assert!(
        matches!(read, Ok(0) | Err(_)),
        "refusing server answered: {read:?}"
    );
    assert_eq!(server.hits(), 1);
    assert!(server.requests().is_empty());
}

#[test]
fn dropping_the_server_frees_its_thread_and_port() {
    let server = LoopbackServer::start(|_| LoopbackResponse::text("bye"));
    let port = server.port();
    let addr = format!("127.0.0.1:{port}")
        .to_socket_addrs()
        .expect("resolve")
        .next()
        .expect("one address");
    let started = Instant::now();
    drop(server);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "drop took {:?}",
        started.elapsed()
    );
    let refused = TcpStream::connect_timeout(&addr, Duration::from_millis(500));
    assert!(refused.is_err(), "the port is still accepting connections");
}
