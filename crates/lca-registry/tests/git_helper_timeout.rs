//! Gh #631: a git fetch that outlives its ceiling must not leave the
//! transport helper behind.
//!
//! The helper (`git-remote-http`) is a *grandchild* of the `git` this crate
//! spawns, so `Child::kill` cannot reach it: it kept the connection, the
//! credential in its environment, and the pipes. The evidence asserted here is
//! the helper's own socket - nothing but that process holds the other end, so
//! the connection reaching EOF *is* the pid being gone, and it works on every
//! platform without reading `/proc` or `tasklist`.
//!
//! One row per file: the row drives a real `git` and its own loopback server,
//! and the process-wide bits it touches (the temp directory's `lca-git-<pid>-*`
//! names) must belong to it alone.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::io::Read as _;
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// A listener that accepts and never answers: the clone connects, then hangs
/// inside the transport helper waiting for response headers, which is exactly
/// the shape the timeout exists for.
fn silent_server() -> (TcpListener, std::net::SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
    let address = listener.local_addr().expect("the bound address");
    listener
        .set_nonblocking(true)
        .expect("poll the listener instead of blocking on it");
    (listener, address)
}

/// Wait for the clone to connect, then for the process behind the connection to
/// die. The second wait is the assertion: `Ok(0)` is EOF, which only the helper
/// closing its end can produce once we never write.
fn wait_for_eof(stream: &TcpStream, patience: Duration) {
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .expect("a read timeout");
    let mut byte = [0u8; 1];
    let deadline = Instant::now() + patience;
    loop {
        match (&*stream).read(&mut byte) {
            Ok(0) => return, // EOF: the helper is gone
            Ok(_) => {}      // the server never writes
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset => return,
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                assert!(
                    Instant::now() < deadline,
                    "the transport helper still holds the connection {patience:?} after the timeout"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => panic!("read the helper's connection: {err}"),
        }
    }
}

// Verifies: gh #631 - a timed-out fetch stops the whole tree it started. The
// clone is given 400 ms against a server that never answers; the resolver
// reports the timeout, and the socket the helper opened reaches EOF (the helper
// is dead) instead of staying open the way an orphaned `git-remote-http` would.
#[test]
fn a_timed_out_git_fetch_does_not_leave_a_helper_running() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skip: git is not installed");
        return;
    }
    let (listener, address) = silent_server();
    let source = format!("git+http://{address}/pack.git");

    // Five seconds, not four hundred milliseconds: the ceiling has to outlive
    // git's own start-up *and* the helper's spawn, and on a cold Windows runner
    // that is slower than one might guess (measured: the 400 ms version killed
    // the clone before it ever connected, and the row failed on a server that
    // had accepted nothing).
    let ceiling = Duration::from_secs(5);
    let resolver = std::thread::spawn(move || {
        lca_registry::resolve_git_within(&source, ceiling)
            .map(|_| ())
            .map_err(|err| err.to_string())
    });

    // The clone is alive and hanging: accept the connection it opened.
    let mut stream = None;
    let accept_deadline = Instant::now() + Duration::from_secs(15);
    while stream.is_none() {
        match listener.accept() {
            Ok((accepted, _)) => stream = Some(accepted),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < accept_deadline,
                    "the clone never connected to the loopback server"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => panic!("accept the clone's connection: {err}"),
        }
    }
    let stream = stream.expect("the clone connected");

    let err = resolver
        .join()
        .expect("the resolver thread")
        .expect_err("a server that never answers cannot produce a package");
    assert!(
        err.contains("timed out"),
        "the failure names the ceiling: {err}"
    );

    // The helper held the other end of this socket. EOF now, or it never died.
    wait_for_eof(&stream, Duration::from_secs(10));
}
