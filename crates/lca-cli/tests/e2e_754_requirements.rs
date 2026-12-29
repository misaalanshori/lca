//! Requirements that need a whole run of the binary to prove (gh #754).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;

// Verifies: FR-CORE-1 (one executable that needs no separate language runtime)
#[test]
fn a_turn_needs_no_other_program() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("done"))]));
    let box_ = sandbox("no-other-program");
    let empty = box_.root.join("empty-path");
    std::fs::create_dir_all(&empty).expect("mkdir");
    let path = empty.to_string_lossy().into_owned();
    let output = box_.run_env(Some(&mock), &["-p", "hi"], &[("PATH", path.as_str())]);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("done"),
        "stdout: {}",
        stdout(&output)
    );
}

// Verifies: FR-CFG-3 (no telemetry) and FR-CFG-4 (nothing is sent, so nothing
// needs an opt-in). Everything but the provider is routed to a server that
// counts connections.
#[test]
fn a_turn_talks_to_its_provider_and_to_nobody_else() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("done"))]));
    let others = lca_testkit::LoopbackServer::refusing();
    let proxy = others.url();
    let box_ = sandbox("nobody-else");
    let output = box_.run_env(
        Some(&mock),
        &["-p", "hi"],
        &[
            ("HTTPS_PROXY", proxy.as_str()),
            ("https_proxy", proxy.as_str()),
            ("HTTP_PROXY", proxy.as_str()),
            ("http_proxy", proxy.as_str()),
            ("ALL_PROXY", proxy.as_str()),
            ("all_proxy", proxy.as_str()),
            ("NO_PROXY", "127.0.0.1"),
            ("no_proxy", "127.0.0.1"),
        ],
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(mock.request_count(), 1, "one completion request");
    assert_eq!(others.hits(), 0, "no connection to any other host");
}

// Verifies: FR-CFG-5 (no credentials in the session log)
#[test]
fn a_credential_used_in_a_turn_never_reaches_the_session_log() {
    // Not shaped like a real key, so redaction cannot be what hides it.
    const KEY: &str = "plain-words-754-credential";
    let provider = lca_testkit::LoopbackServer::start(|_| {
        lca_testkit::LoopbackResponse::new(200, "text/event-stream", sse_text("done"))
    });
    let box_ = sandbox("credential-log");
    box_.approve_loopback_net(serde_json::json!({}));
    let base = format!("{}/v1", provider.url());
    let output = box_.run_env(
        None,
        &["-p", "hi"],
        &[
            ("OPENAI_BASE_URL", base.as_str()),
            ("OPENAI_API_KEY", KEY),
            ("OPENAI_MODEL", "test-model"),
        ],
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let bearer = format!("Bearer {KEY}");
    assert!(
        provider
            .requests()
            .iter()
            .any(|request| request.header("authorization") == Some(bearer.as_str())),
        "the turn used the key"
    );
    let log = find_session_log(&box_.state_dir()).expect("a session log");
    for entry in std::fs::read_dir(log.parent().expect("session folder")).expect("read") {
        let path = entry.expect("entry").path();
        if path.is_file() {
            let bytes = std::fs::read(&path).expect("read");
            assert!(
                !String::from_utf8_lossy(&bytes).contains(KEY),
                "{} contains the key",
                path.display()
            );
        }
    }
}
