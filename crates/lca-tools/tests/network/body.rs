//! Gh #629 §1: a body read never leaves the handle busy.
//!
//! Split out of `network.rs` for gate 11's ceiling; the harness and the
//! sandbox live in `network/harness.rs` as before.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::Arc;
use std::time::Duration;

use lca_protocol::CapabilityError;
use lca_tools::Capabilities;

use super::harness::*;

// ---------------------------------------------------------------------------
// Gh #629 §1: a body read never leaves the handle busy
// ---------------------------------------------------------------------------

/// A sandbox pointed at `base`, with the loopback grant and short clocks.
fn short_clock_caps(name: &str, base: &str, read: Duration) -> Capabilities {
    let sandbox = Sandbox::new(name);
    let caps = sandbox.caps(local_grants(&["127.0.0.1"]));
    caps.set_body_read_timeout(Some(read));
    caps.set_http_header_timeout(Some(Duration::from_secs(5)));
    let _ = base;
    caps
}

// Verifies: gh #629 §1 - THE defect. A body read that times out used to
// `return Err` before writing the state back, leaving the handle
// `ResponseBody::Busy` for the rest of the session ("handle N is being read
// already"). The second read must **attempt**, and it must still deliver the
// body the server had not sent yet.
#[test]
fn a_body_read_that_times_out_does_not_leave_the_handle_busy() {
    let (base, server) = stalling_server("first-", "second", Duration::from_millis(600));
    let caps = short_clock_caps("timeout-not-busy", &base, Duration::from_millis(150));
    let handle = caps
        .net_request("GET", &format!("{base}/probe"), &[], None)
        .expect("request");

    let first = caps.net_read_body(handle, 64).expect("the first chunk");
    assert_eq!(
        String::from_utf8_lossy(first.as_deref().unwrap_or_default()),
        "first-"
    );
    let err = caps
        .net_read_body(handle, 64)
        .expect_err("the stall outlasts the read clock");
    assert!(matches!(err, CapabilityError::Timeout(_)), "{err:?}");
    assert!(
        err.to_string().contains("still readable"),
        "the copy says the handle survives: {err}"
    );

    // Give the server the rest of its pause, then read again: this must not be
    // the "being read already" refusal.
    std::thread::sleep(Duration::from_millis(700));
    let mut rest = Vec::new();
    loop {
        let chunk = caps
            .net_read_body(handle, 64)
            .unwrap_or_else(|err| panic!("the second read must attempt, got {err}"));
        match chunk {
            Some(bytes) => rest.extend_from_slice(&bytes),
            None => break,
        }
    }
    assert_eq!(
        String::from_utf8_lossy(&rest),
        "second",
        "the body continued where the timed-out read left it"
    );
    caps.net_close_response(handle).expect("close");
    server.join().expect("server");
}

// Verifies: gh #629 §1 - the "nothing read is lost" half: every chunk is
// handed to the caller as it arrives, so a timeout between chunks costs a
// retry, never bytes.
#[test]
fn a_timed_out_read_keeps_the_bytes_already_handed_back() {
    let (base, server) = stalling_server("kept-", "also-kept", Duration::from_millis(600));
    let caps = short_clock_caps("timeout-partial", &base, Duration::from_millis(150));
    let handle = caps
        .net_request("GET", &format!("{base}/probe"), &[], None)
        .expect("request");

    let first = caps
        .net_read_body(handle, 64)
        .expect("the first chunk arrives before the stall")
        .expect("a chunk");
    assert_eq!(String::from_utf8_lossy(&first), "kept-");
    let _ = caps
        .net_read_body(handle, 64)
        .expect_err("the second chunk is still stalled");

    std::thread::sleep(Duration::from_millis(700));
    let mut rest = Vec::new();
    while let Some(bytes) = caps.net_read_body(handle, 64).expect("resumed") {
        rest.extend_from_slice(&bytes);
    }
    assert_eq!(
        String::from_utf8_lossy(&rest),
        "also-kept",
        "the bytes read before the timeout plus these are the whole body"
    );
    caps.net_close_response(handle).expect("close");
    server.join().expect("server");
}

// Verifies: gh #629 §1 - a **stream** failure is terminal, and terminal is a
// named state (`Failed`), not `Busy`: the read that sees it reports the
// stream's error, and the read after that reports the same reason instead of
// refusing.
#[test]
fn a_body_read_that_errors_does_not_leave_the_handle_busy() {
    let (base, server) = truncating_server(64, "short");
    let caps = short_clock_caps("error-not-busy", &base, Duration::from_secs(5));
    let handle = caps
        .net_request("GET", &format!("{base}/probe"), &[], None)
        .expect("request");

    let first = caps.net_read_body(handle, 64).expect("the partial body");
    assert_eq!(first.as_deref(), Some(b"short".as_slice()));

    let err = caps
        .net_read_body(handle, 64)
        .expect_err("the promised tail never arrives");
    let text = err.to_string();
    assert!(
        !text.contains("being read already"),
        "the failure path must not leave the handle busy: {text}"
    );
    assert!(
        text.contains("reading the response"),
        "the stream's own error is what the read reports: {text}"
    );
    // And it is kept: the next read reports the same reason, not a wedge.
    let again = caps
        .net_read_body(handle, 64)
        .expect_err("the recorded failure is sticky");
    assert_eq!(again.to_string(), text);
    caps.net_close_response(handle).expect("close");
    server.join().expect("server");
}

// Verifies: gh #629 §1 - a cancelled read releases the body **live**. The
// cancel belongs to the caller's turn, not to the stream, so a read that the
// user interrupted is still readable afterwards.
#[test]
fn a_cancelled_body_read_does_not_leave_the_handle_busy() {
    let (base, server) =
        stalling_server("before-cancel-", "after-cancel", Duration::from_millis(400));
    let caps = Arc::new(short_clock_caps(
        "cancel-not-busy",
        &base,
        Duration::from_secs(30),
    ));
    let handle = caps
        .net_request("GET", &format!("{base}/probe"), &[], None)
        .expect("request");

    let first = caps.net_read_body(handle, 64).expect("first chunk");
    assert_eq!(
        String::from_utf8_lossy(first.as_deref().unwrap_or_default()),
        "before-cancel-"
    );

    // A read waiting on the stall, cancelled from this thread.
    let reading = {
        let caps = caps.clone();
        std::thread::spawn(move || caps.net_read_body(handle, 64))
    };
    std::thread::sleep(Duration::from_millis(50));
    caps.cancel();
    let err = reading
        .join()
        .expect("the read thread")
        .expect_err("the cancel stops the wait");
    assert!(
        err.to_string().contains("cancelled"),
        "the caller's cancel is what it reports: {err}"
    );

    // The stream is untouched: the next read continues.
    let mut rest = Vec::new();
    while let Some(bytes) = caps.net_read_body(handle, 64).expect("still readable") {
        rest.extend_from_slice(&bytes);
    }
    assert_eq!(String::from_utf8_lossy(&rest), "after-cancel");
    caps.net_close_response(handle).expect("close");
    server.join().expect("server");
}

// Verifies: gh #629 §1 - the exchange has a header deadline. A peer that
// accepts and never answers is a failure the caller can see, not a thread
// held forever.
#[test]
fn an_exchange_with_a_silent_peer_times_out() {
    let (base, done, server) = silent_peer();
    let sandbox = Sandbox::new("silent-peer");
    let caps = sandbox.caps(local_grants(&["127.0.0.1"]));
    caps.set_http_header_timeout(Some(Duration::from_millis(120)));

    let err = caps
        .net_request("GET", &format!("{base}/hang"), &[], None)
        .expect_err("the peer never answers");
    assert!(matches!(err, CapabilityError::Timeout(_)), "{err:?}");
    assert!(
        err.to_string().contains("no response headers"),
        "the copy names the clock that expired: {err}"
    );

    let _ = done.send(());
    server.join().expect("server");
}
