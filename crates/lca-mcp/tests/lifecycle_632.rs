//! gh #632 slice 1: the managed server lifecycle. A row for the pair that must
//! be unobservable, a row for the landing a rebuild used to destroy, a row for
//! the handshake that used to leak its child, and the source walk that keeps the
//! split-state shape from coming back.
//!
//! The internal half (the generation filter, the closed-row state) lives in
//! `src/native/lifecycle_tests.rs`: those transitions are `pub(crate)`. These
//! rows drive the same machinery the way a user does - `/mcp reconnect`, which is
//! `McpManager::act("reconnect", "")`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::sandbox;
use lca_mcp::config::{EntryKind, ServerEntry, ServerSource};
use lca_mcp::{McpManager, ServerStateKind};

fn fixture() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/echo-mcp-server.py")
        .to_string_lossy()
        .replace('\\', "/")
}

fn python3_available() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

/// One stdio entry running the echo fixture with `args`.
fn entry(name: &str, args: Vec<String>) -> ServerEntry {
    let mut full = vec![fixture()];
    full.extend(args);
    ServerEntry {
        name: name.to_string(),
        kind: EntryKind::Stdio {
            command: "python3".to_string(),
            args: full,
            cwd: None,
            env: Default::default(),
        },
        enabled: true,
        exposure: lca_mcp::config::McpExposure::Direct,
        tool_exposure: Vec::new(),
        description: format!("{name} server."),
        source: ServerSource::User,
    }
}

fn manager(tag: &str, entries: Vec<ServerEntry>) -> McpManager {
    let caps = sandbox(tag, lca_mcp::manifest_grants());
    let user_path = lca_testkit::scratch_path(&format!("lca-mcp-{tag}-mcp.json"));
    let _ = std::fs::remove_file(&user_path);
    McpManager::load(caps, user_path, None, entries)
}

// Verifies: gh #632 §4 - **an observer never sees `Connected` with nothing
// live.** The old row kept `state` and `live` in two fields, so a reader could
// catch `(Connected, None)` - reported as "connected (0 tools)" - in the window
// `rebuild_connecting` opened. This polls the public view through a storm of
// reconnects and insists every observation is a legal state; the deterministic
// half (a closed row is not reported connected) is the unit row
// `a_closed_row_is_not_reported_connected`.
#[test]
fn an_observer_never_sees_connected_with_nothing_live() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let manager = manager("lifecycle-observer", vec![entry("srv", Vec::new())]);
    assert!(
        manager
            .wait_until_settled(std::time::Duration::from_secs(20))
            .is_empty(),
        "the fixture connects"
    );

    let stop = Arc::new(AtomicBool::new(false));
    let bridge = manager.bridge();
    let poller = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut illegal = Vec::new();
            while !stop.load(Ordering::Relaxed) {
                for status in bridge.statuses() {
                    if matches!(status.state, ServerStateKind::Connected) && status.tools == 0 {
                        illegal.push(status.name);
                    }
                }
            }
            illegal
        })
    };
    for _ in 0..12 {
        manager.act("reconnect", "");
        manager.drain_landed();
    }
    let pending = manager.wait_until_settled(std::time::Duration::from_secs(20));
    stop.store(true, Ordering::Relaxed);
    let illegal = poller.join().expect("the observer thread");

    assert!(
        illegal.is_empty(),
        "a reader saw `connected (0 tools)`: {illegal:?}"
    );
    assert!(pending.is_empty(), "every server settled: {pending:?}");
    let states: Vec<_> = manager
        .bridge()
        .statuses()
        .into_iter()
        .map(|status| (status.state, status.tools))
        .collect();
    assert!(
        matches!(&states[0].0, ServerStateKind::Connected) && states[0].1 > 0,
        "and the end state is a legal connected row: {states:?}"
    );
}

// Verifies: gh #632 §1 (**the zombie row**) - a worker that finishes while a
// rebuild is in flight is not destroyed, and no `Connecting` placeholder is left
// whose worker already exited.
///
/// Before the ordering change, `rebuild_connecting` shut the sessions down,
/// dropped the lock, started the workers (which could land), then re-locked and
/// shut *everything* down again - destroying a fast landing - and installed
/// placeholders whose worker had already reported. The server then read
/// `Connecting` forever.
#[test]
fn a_worker_landing_during_a_rebuild_is_not_destroyed() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let manager = manager("lifecycle-zombie", vec![entry("srv", Vec::new())]);
    // Rebuild immediately, repeatedly: the first generation's worker is still in
    // flight for the first few rounds, which is the window.
    for _ in 0..5 {
        manager.act("reconnect", "");
    }
    let pending = manager.wait_until_settled(std::time::Duration::from_secs(20));
    assert!(
        pending.is_empty(),
        "no row is left `Connecting` after its worker exited: {pending:?}"
    );
    let states: Vec<_> = manager
        .bridge()
        .statuses()
        .into_iter()
        .map(|status| status.state)
        .collect();
    assert!(
        matches!(&states[0], ServerStateKind::Connected),
        "the surviving row is connected: {states:?}"
    );
    assert!(
        !manager.bridge().has_connecting(),
        "and nothing is still connecting"
    );
}

// Verifies: gh #632 §3 (**the leak row**) - a handshake that fails kills the
// child it spawned. The fixture answers `initialize` with a JSON-RPC error and
// then stays alive, so a host that merely returns the error leaves a process
// running with pipes nobody reads.
#[cfg(unix)]
#[test]
fn a_failed_handshake_kills_the_child() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let pidfile = lca_testkit::scratch_path("lca-mcp-lifecycle-pid").join("child.pid");
    let _ = std::fs::remove_dir_all(pidfile.parent().unwrap());
    std::fs::create_dir_all(pidfile.parent().unwrap()).expect("mkdir");
    let manager = manager(
        "lifecycle-kill",
        vec![entry(
            "srv",
            vec![
                "--fail-initialize".to_string(),
                "--pidfile".to_string(),
                pidfile.to_string_lossy().into_owned(),
            ],
        )],
    );
    let pending = manager.wait_until_settled(std::time::Duration::from_secs(20));
    assert!(
        pending.is_empty(),
        "the failed handshake settles: {pending:?}"
    );
    let states: Vec<_> = manager
        .bridge()
        .statuses()
        .into_iter()
        .map(|status| status.state)
        .collect();
    assert!(
        matches!(&states[0], ServerStateKind::Failed(_)),
        "the row says the handshake failed: {states:?}"
    );

    let pid: u32 = std::fs::read_to_string(&pidfile)
        .expect("the fixture wrote its pid")
        .trim()
        .parse()
        .expect("a pid");
    // `kill -0` answers "does this pid exist". The child was killed and reaped by
    // the guard, so the answer must be no. Retried briefly: the row lands after
    // the kill, but a slow scheduler should not decide the row.
    let mut alive = true;
    for _ in 0..20 {
        alive = std::process::Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !alive {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        !alive,
        "the child (pid {pid}) outlived the failed handshake"
    );
}

// Verifies: gh #632 §4 (the structural half) - **no code compares `state` and
// `live` separately any more.** The pair could not be written down after §1; this
// walk keeps a future edit from reintroducing the second field (or reading it)
// anywhere in the crate's sources.
#[test]
fn no_code_compares_state_and_live_separately() {
    fn rust_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(!files.is_empty(), "the crate's sources are where expected");
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        // Code, not prose: the doc comments beside `ServerState` name the old
        // pair deliberately (they explain what replaced it).
        let code: String = text
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for banned in [
            "live: Option<LiveServer>",
            ".live.as_ref()",
            "pub(crate) live",
        ] {
            assert!(
                !code.contains(banned),
                "{} still carries `{banned}`: the live handle lives inside \
                 `ServerState::Connected`, so the pair cannot be out of step (gh #632)",
                file.display()
            );
        }
    }
}

// Verifies: gh #632 §1 (**the reconnect storm**) - a burst of reconnects never
// leaves a `connecting` row behind. Each rebuild installs its placeholders
// before spawning, so the last generation's worker is the one that lands; every
// earlier worker is refused **with its child killed**. The slow fixture widens
// the window the old `rebuild_connecting` closed and reopened around its
// shutdown/install pair.
#[test]
fn a_reconnect_storm_always_settles() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let manager = manager(
        "lifecycle-storm",
        vec![entry("srv", vec!["--delay".to_string(), "0.2".to_string()])],
    );
    for _ in 0..20 {
        manager.act("reconnect", "");
    }
    let pending = manager.wait_until_settled(std::time::Duration::from_secs(30));
    assert!(
        pending.is_empty(),
        "every reconnect round settles; these rows were left connecting: {pending:?}"
    );
    let states: Vec<_> = manager
        .bridge()
        .statuses()
        .into_iter()
        .map(|status| status.state)
        .collect();
    assert!(
        matches!(&states[0], ServerStateKind::Connected),
        "and the surviving row is connected: {states:?}"
    );
}

// Verifies: gh #632 §1 (**the version the interface watches**) - a landing moves
// the table's specs version, which is what `Chat::tick` compares to re-read the
// `/mcp` modal's snapshot and ask for the frame that paints it. A read that
// drained the landing first (a paint, the login poll) cannot hide it, because the
// version moves with the row itself.
#[test]
fn a_landing_moves_the_version_the_interface_watches() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let manager = manager(
        "lifecycle-version",
        vec![entry("srv", vec!["--delay".to_string(), "0.3".to_string()])],
    );
    let bridge = manager.bridge();
    let before = bridge.specs_version();
    assert!(
        manager
            .wait_until_settled(std::time::Duration::from_secs(20))
            .is_empty(),
        "the fixture connects"
    );
    assert!(
        bridge.specs_version() > before,
        "the landing moved the version ({before} -> {})",
        bridge.specs_version()
    );
}

// Verifies: gh #736 - shutdown twice, then Drop (which calls shutdown), is safe.
#[test]
fn a_shutdown_manager_can_be_dropped_twice_safely() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let manager = manager("lifecycle-shutdown-twice", vec![entry("srv", Vec::new())]);
    assert!(
        manager
            .wait_until_settled(std::time::Duration::from_secs(20))
            .is_empty(),
        "the fixture connects before shutdown"
    );
    let _ = manager.shutdown();
    let _ = manager.shutdown();
    drop(manager);
}

// Verifies: gh #736 - restarting an unchanged HTTP server uses the stored token;
// no sign-in or dynamic registration is requested again.
#[test]
fn an_http_server_reconnects_with_its_stored_token() {
    let mock = common::mock_server();
    let caps = sandbox("lifecycle-http-token", lca_mcp::manifest_grants());
    let server = common::remote_server(&mock, "/mcp");
    let store = lca_mcp::TokenStore::new(caps.clone(), &server);
    store
        .save(&lca_mcp::StoredToken {
            access_token: "stored-token".to_string(),
            refresh_token: None,
            expires_at_ms: Some(u64::MAX / 2),
            client_id: "stored-client".to_string(),
            client_secret: None,
            scope: None,
            token_url: format!("{}/token", mock.base),
        })
        .expect("seed token");
    mock.guard(Some("stored-token"), None);
    let entry = ServerEntry {
        name: "remote".to_string(),
        kind: EntryKind::Http {
            url: server.url.clone(),
            headers: Default::default(),
            timeout_secs: 10,
            oauth: None,
        },
        enabled: true,
        exposure: lca_mcp::config::McpExposure::Direct,
        tool_exposure: Vec::new(),
        description: String::new(),
        source: ServerSource::User,
    };
    let user_path = lca_testkit::scratch_path("lca-mcp-http-token-mcp.json");
    let _ = std::fs::remove_file(&user_path);
    let manager = McpManager::load(caps, user_path, None, vec![entry]);
    assert!(
        manager
            .wait_until_settled(std::time::Duration::from_secs(20))
            .is_empty(),
        "the HTTP server connects"
    );
    let token_requests = || {
        mock.requests_of("/token")
            .into_iter()
            .filter(|request| request.starts_with("POST /token"))
            .count()
    };
    let register_requests = || {
        mock.requests_of("/register")
            .into_iter()
            .filter(|request| request.starts_with("POST /register"))
            .count()
    };
    let (tokens_before, registers_before) = (token_requests(), register_requests());
    assert_eq!(tokens_before, 0, "no token exchange at connect");
    assert_eq!(registers_before, 0, "no registration at connect");

    manager.shutdown();
    manager.restart();
    assert!(
        manager
            .wait_until_settled(std::time::Duration::from_secs(20))
            .is_empty(),
        "the server reconnects after restart"
    );
    let status = manager.bridge().statuses().into_iter().next().expect("row");
    assert!(
        matches!(status.state, ServerStateKind::Connected),
        "{:?}",
        status.state
    );
    assert_eq!(
        token_requests(),
        tokens_before,
        "no token request on reconnect"
    );
    assert_eq!(
        register_requests(),
        registers_before,
        "no registration on reconnect"
    );
    let mcp_posts = mock.requests_of("POST /mcp");
    assert!(
        mcp_posts
            .iter()
            .any(|request| request.to_ascii_lowercase().contains("bearer stored-token")),
        "the reconnect presented the stored token: {mcp_posts:?}"
    );
}
