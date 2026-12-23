//! Gh #673: `--offline` / `LCA_OFFLINE=1` reaches `lca update` and the TUI
//! `/extensions` hub.
//!
//! Two receipts: the update command refuses before any request (a loopback
//! proxy sentinel sees zero connections), and a real pane opens `/extensions`
//! against a loopback catalog sentinel with zero requests - warm cache lists
//! cached rows marked stale and refuses install before touching tree/grants;
//! cold cache under `LCA_OFFLINE=1` says installed-only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

#[cfg(unix)]
use std::io::{Read as _, Write as _};
#[cfg(unix)]
use std::net::TcpListener;

/// A loopback HTTP sentinel: counts every accepted connection. With a body it
/// answers 200 (a catalog document); with none it closes immediately (a proxy
/// sentinel whose only job is to record that a request tried to leave).
struct Sentinel {
    url: String,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Sentinel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Sentinel {
    fn start(body: Option<String>) -> Sentinel {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind sentinel");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let hits_thread = hits.clone();
        let stop_thread = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        hits_thread.fetch_add(1, Ordering::SeqCst);
                        if let Some(body) = body.as_deref() {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                            let mut buf = [0u8; 2048];
                            let _ = stream.read(&mut buf);
                            let head = format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(body.as_bytes());
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Sentinel {
            url: format!("http://{addr}/catalog.toml"),
            hits,
            stop,
            thread: Some(thread),
        }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

fn offline_catalog(name: &str) -> String {
    format!(
        "[version]\nformat = 1\n\n[[extension]]\nname = \"{name}\"\nversion = \"1.0.0\"\nabi = \"0.7\"\ncategory = \"tool\"\ndescription = \"sentinel row\"\noci_ref = \"ghcr.io/example/{name}:abi-0.7\"\ncapabilities = []\n"
    )
}

// Verifies: gh #673 - `lca --offline update` and `LCA_OFFLINE=1 lca update`
// (including `--check`) refuse with usage exit code 2 and the actionable copy
// before any network request; a proxy sentinel records zero connections.
#[test]
fn offline_update_refuses_before_network_for_flag_and_env() {
    let proxy = Sentinel::start(None);
    let sandbox = sandbox("offline-update-673");
    let proxy_url = proxy.url.replace("/catalog.toml", "");
    for (args, env_key) in [
        (vec!["--offline", "update", "--check"], None),
        (vec!["update", "--check"], Some(("LCA_OFFLINE", "1"))),
    ] {
        let mut extra: Vec<(&str, &str)> = vec![
            ("HTTPS_PROXY", proxy_url.as_str()),
            ("https_proxy", proxy_url.as_str()),
            ("HTTP_PROXY", proxy_url.as_str()),
            ("http_proxy", proxy_url.as_str()),
            ("ALL_PROXY", proxy_url.as_str()),
            ("all_proxy", proxy_url.as_str()),
            ("NO_PROXY", ""),
            ("no_proxy", ""),
        ];
        if let Some(pair) = env_key {
            extra.push(pair);
        }
        let output = sandbox.run_env(None, &args, &extra);
        assert_eq!(
            output.status.code(),
            Some(2),
            "offline update refuses with usage status; stderr: {}\nstdout: {}",
            stderr(&output),
            stdout(&output)
        );
        let err = stderr(&output);
        assert!(
            err.contains("--offline") && err.contains("run without --offline"),
            "the refusal names offline mode and the way to proceed: {err}"
        );
        assert!(
            !stdout(&output).contains("update available"),
            "nothing was fetched or reported: {}",
            stdout(&output)
        );
    }
    assert_eq!(
        proxy.hits(),
        0,
        "offline update must make zero network connections"
    );
}

#[cfg(unix)]
fn wait_history(session: &Tmux, needle: &str, timeout: Duration) -> String {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let pane = session.capture_with_history();
        if pane.contains(needle) {
            return pane;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "`{needle}` never appeared in history:\n{pane}"
        );
        std::thread::sleep(Duration::from_millis(120));
    }
}

#[cfg(unix)]
fn write_local_catalog_config(sandbox: &Sandbox, url: &str, cache: Option<&str>) {
    std::fs::create_dir_all(sandbox.state_dir()).expect("mkdir state");
    let config = format!(
        "[[extensions.catalogs]]\nid = \"local\"\nname = \"Local sentinel\"\nurl = \"{url}\"\n"
    );
    std::fs::write(sandbox.state_dir().join("config.toml"), config).expect("write config");
    if let Some(body) = cache {
        let dir = sandbox.state_dir().join("catalogs");
        std::fs::create_dir_all(&dir).expect("mkdir catalog cache");
        std::fs::write(dir.join("local.toml"), body).expect("write local cache");
    }
}

// Verifies: gh #673 - in a real pane under `--offline` a warm cached catalog
// row appears without dialing the configured sentinel, the notice marks rows
// stale, and approving an install refuses before resolve/install or any grants
// write.
#[cfg(unix)]
#[test]
fn an_offline_hub_reads_its_cache_and_refuses_remote_installs() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("unused"))]));
    let body = offline_catalog("cached-ext");
    let sentinel = Sentinel::start(Some(body.clone()));
    let sandbox = sandbox("offline-hub-673-warm");
    sandbox.approve_loopback_net(serde_json::json!({}));
    write_local_catalog_config(&sandbox, &sentinel.url, Some(&body));
    let grants_before = std::fs::read(sandbox.state_dir().join("grants.json")).expect("grants");

    let session = Tmux::new("gh673-offline-warm");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--offline"]);
    session.wait_for("openai-compatible/test-model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["/extensions", "Enter"]);
    session.wait_for("cached-ext", Duration::from_secs(20));
    assert_eq!(sentinel.hits(), 0, "offline hub made zero catalog requests");

    session.send(&["cached-ext"]);
    session.wait_for("filter: ", Duration::from_secs(10));
    session.send(&["Enter"]);
    session.wait_for("Approve and install?", Duration::from_secs(10));
    session.send(&["y"]);
    // The refusal lands in the transcript; close the hub so it is visible.
    std::thread::sleep(Duration::from_millis(250));
    session.send(&["Escape"]);
    session.wait_for_gone("filter: ", Duration::from_secs(15));
    let pane = wait_history(
        &session,
        "could not install cached-ext",
        Duration::from_secs(15),
    );
    assert!(
        pane.contains("run without --offline"),
        "the refusal names the mode and the way out:\n{pane}"
    );
    let history = wait_history(
        &session,
        "offline - catalogs were not refreshed",
        Duration::from_secs(10),
    );
    assert!(
        history.contains("cached rows may be stale"),
        "warm offline hub marks cached rows stale:\n{history}"
    );
    assert_eq!(sentinel.hits(), 0, "install approval stayed offline");
    assert!(
        !sandbox.state_dir().join("extensions/cached-ext").exists(),
        "refused install wrote no extension tree"
    );
    assert_eq!(
        std::fs::read(sandbox.state_dir().join("grants.json")).expect("grants"),
        grants_before,
        "refused install left grants untouched"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, Duration::from_secs(15));
}

// Verifies: gh #673 - `LCA_OFFLINE=1` behaves exactly like `--offline`: with a
// cold cache the hub still makes zero requests and reports installed-only.
#[cfg(unix)]
#[test]
fn the_lca_offline_env_silences_a_cold_hub_fetch() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("unused"))]));
    let sentinel = Sentinel::start(Some(offline_catalog("cold-ext")));
    let sandbox = sandbox("offline-hub-673-cold");
    sandbox.approve_loopback_net(serde_json::json!({}));
    write_local_catalog_config(&sandbox, &sentinel.url, None);

    let session = Tmux::new("gh673-offline-cold");
    session.spawn(&sandbox, Some(&mock), true, &[("LCA_OFFLINE", "1")], &[]);
    session.wait_for("openai-compatible/test-model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["/extensions", "Enter"]);
    let pane = wait_history(
        &session,
        "offline - catalogs were not refreshed",
        Duration::from_secs(20),
    );
    assert!(
        pane.contains("showing installed only"),
        "cold offline hub says installed-only:\n{pane}"
    );
    assert_eq!(
        sentinel.hits(),
        0,
        "LCA_OFFLINE=1 made zero catalog requests"
    );
    session.send(&["Escape"]);
    session.wait_for_gone("filter: ", Duration::from_secs(15));
    session.wait_for_input_ready(Duration::from_secs(20));
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, Duration::from_secs(15));
}
