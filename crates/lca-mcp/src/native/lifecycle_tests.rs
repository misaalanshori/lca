//! The lifecycle rows' internal half (gh #632 §4): the generations, the landing
//! filter, and the state a closed row reports.
//!
//! These live in the crate because the transition they pin is `pub(crate)`:
//! `land` takes a whole `ManagedServer`, and a `ManagedServer` is never built
//! outside. The integration rows (`tests/lifecycle_632.rs`) drive the same
//! machinery through `/mcp reconnect`, which is what a user does.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use super::*;
use std::sync::Arc;

/// A capability engine over a scratch workspace with `process` granted (the
/// handshake rows spawn the python fixture) and a private state directory.
fn capabilities(tag: &str) -> Arc<lca_tools::Capabilities> {
    struct Allow;
    impl lca_permissions::PermissionPrompt for Allow {
        fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
            lca_permissions::Decision::Always
        }
        fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
            true
        }
    }
    let root = lca_testkit::scratch_path(tag);
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data/tmp/session", "data"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let mut grants = crate::manifest_grants();
    grants.process = true;
    grants.fs_declared = true;
    let prompt: Arc<std::sync::Mutex<dyn lca_permissions::PermissionPrompt>> =
        Arc::new(std::sync::Mutex::new(Allow));
    let store = Arc::new(std::sync::Mutex::new(
        lca_permissions::GrantStore::open(&root.join("grants.json")).expect("grants"),
    ));
    Arc::new(lca_tools::Capabilities::new(
        "mcp-lifecycle",
        grants,
        lca_permissions::ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("data/tmp/session"),
            state_dir: root.join("data"),
        },
        prompt,
        store,
        root.join("project"),
        None,
    ))
}

/// One entry, enabled, with a name.
fn entry(name: &str) -> crate::config::ServerEntry {
    crate::config::ServerEntry {
        name: name.to_string(),
        kind: crate::config::EntryKind::Stdio {
            command: "python3".to_string(),
            args: vec![fixture()],
            cwd: None,
            env: Default::default(),
        },
        enabled: true,
        exposure: crate::config::McpExposure::Direct,
        tool_exposure: Vec::new(),
        description: String::new(),
        source: crate::config::ServerSource::User,
    }
}

fn fixture() -> String {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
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

/// A bridge over `entries`' placeholders for `generation`, with no workers: the
/// table a landing races against.
fn placeholders_bridge(entries: Vec<crate::config::ServerEntry>, generation: u64) -> McpBridge {
    let (rows, _work) = McpBridge::placeholders(entries, generation);
    McpBridge {
        servers: Mutex::new(rows),
        servers_version: std::sync::atomic::AtomicU64::new(0),
        generation: Arc::new(std::sync::atomic::AtomicU64::new(generation)),
        caps: capabilities("native-lifecycle"),
        cancels: crate::cancel::CallCancels::default(),
    }
}

// Verifies: gh #632 §2 (**the row this family is about**) - a landing from a
// previous generation is dropped, so a worker started before `/mcp logout` or an
// exposure change cannot resurrect the session it was built for; the current
// generation's landing is the one that installs.
#[test]
fn a_stale_generation_cannot_land() {
    let bridge = placeholders_bridge(vec![entry("srv")], 2);
    // Generation 1's worker finishes late.
    let stale = ManagedServer {
        entry: entry("srv"),
        state: ServerState::Failed("stale worker".to_string()),
    };
    assert!(
        !bridge.land(1, stale),
        "a generation-1 landing must not install into a generation-2 table"
    );
    let states: Vec<_> = bridge.statuses().into_iter().map(|s| s.state).collect();
    assert!(
        matches!(states[0], ServerStateKind::Connecting),
        "the current generation's placeholder still waits: {states:?}"
    );

    // The current worker lands.
    let current = ManagedServer {
        entry: entry("srv"),
        state: ServerState::Failed("current worker".to_string()),
    };
    assert!(bridge.land(2, current), "its own generation lands");
    let states: Vec<_> = bridge.statuses().into_iter().map(|s| s.state).collect();
    assert!(
        matches!(&states[0], ServerStateKind::Failed(err) if err == "current worker"),
        "and the row is the one that landed: {states:?}"
    );
    assert!(!bridge.has_connecting());
}

// Verifies: gh #632 §1 - **a row whose session was closed is not reported
// connected.** This is the deterministic half of the observer row: the old
// `shutdown()` took the live handle out and left `state = Connected`, which is
// exactly the `(Connected, live: None)` pair a reader could see.
#[test]
fn a_closed_row_is_not_reported_connected() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let caps = capabilities("native-lifecycle-close");
    let entry = entry("srv");
    let config = entry.stdio_config().expect("stdio config");
    let live = connect_one_stdio(&caps, &entry, &config).expect("the fixture connects");
    let mut row = ManagedServer {
        entry,
        state: ServerState::Connected { live },
    };
    assert_eq!(
        row.status().state.kind_name(),
        "connected",
        "the fixture is connected first"
    );
    row.shutdown();
    assert_eq!(
        row.status().state.kind_name(),
        "disabled",
        "a closed row says so instead of claiming a connection it no longer has"
    );
    assert_eq!(row.status().tools, 0);
}

/// The name of a kind, for row messages.
trait KindName {
    fn kind_name(&self) -> &'static str;
}

impl KindName for ServerStateKind {
    fn kind_name(&self) -> &'static str {
        match self {
            ServerStateKind::Connected => "connected",
            ServerStateKind::Disabled => "disabled",
            ServerStateKind::Connecting => "connecting",
            ServerStateKind::Failed(_) => "failed",
            ServerStateKind::NeedsSignIn(_) => "needs-sign-in",
        }
    }
}

// Verifies: gh #632 §2 (**the stale landing's child**) - a generation-1 worker
// that lands after the table moved to generation 2 is refused **and its child is
// killed**. The state half is `a_stale_generation_cannot_land`; this is the leak
// half: a refused row carries a live session, and refusing it by dropping the
// `ManagedServer` on the floor would leave the process running with pipes nobody
// reads.
#[test]
fn a_stale_generation_landing_kills_its_child() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let pidfile = lca_testkit::scratch_path("lca-mcp-stale-landing").join("child.pid");
    let _ = std::fs::remove_dir_all(pidfile.parent().expect("parent"));
    std::fs::create_dir_all(pidfile.parent().expect("parent")).expect("mkdir");
    let caps = capabilities("native-lifecycle-stale");
    let mut stale_entry = entry("srv");
    if let crate::config::EntryKind::Stdio { args, .. } = &mut stale_entry.kind {
        args.push("--pidfile".to_string());
        args.push(pidfile.to_string_lossy().into_owned());
    }
    let config = stale_entry.stdio_config().expect("stdio config");
    let live = connect_one_stdio(&caps, &stale_entry, &config).expect("the fixture connects");
    let stale_row = ManagedServer {
        entry: stale_entry,
        state: ServerState::Connected { live },
    };
    let pid: u32 = std::fs::read_to_string(&pidfile)
        .expect("the fixture wrote its pid")
        .trim()
        .parse()
        .expect("a pid");

    // Generation 2 has already installed its own row for the same name.
    let bridge = placeholders_bridge(vec![entry("srv")], 2);
    {
        let mut rows = bridge.locked_mut();
        rows[0].state = ServerState::NeedsSignIn("server wants a token".to_string());
    }
    assert!(
        !bridge.land(1, stale_row),
        "a generation-1 landing must not install into a generation-2 table"
    );
    let status = bridge.statuses().into_iter().next().expect("one row");
    assert!(
        matches!(&status.state, ServerStateKind::NeedsSignIn(detail) if detail.contains("token")),
        "the newer row survives untouched: {:?}",
        status.state
    );
    // The refused row's child was killed, not leaked.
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
    assert!(!alive, "the stale landing's child process is still running");
}

// Verifies: gh #632 §3 (the queued-call half) - a **disabled** HTTP row refuses
// a call that was resolved from the table before the disable. The live session
// survives the row (there is no process to kill), so without the flag the call
// reaches a server the user just switched off.
#[test]
fn a_disabled_http_session_refuses_a_queued_call() {
    let caps = capabilities("native-http-disabled");
    let live = LiveServer::Http {
        session: Arc::new(Mutex::new(crate::remote::HttpSession::new(
            caps,
            crate::HttpServerConfig {
                name: "remote".to_string(),
                // Port 1 is never contacted: the flag must refuse first.
                url: "http://127.0.0.1:1/mcp".to_string(),
                headers: Default::default(),
                timeout_secs: 5,
                oauth: None,
            },
        ))),
        active: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        specs: Vec::new(),
        calls: Default::default(),
        listing: Vec::new(),
        exposure: lca_protocol::ToolExposure::Direct,
        protocol: "2025-11-25".to_string(),
        resources: false,
        notes: Vec::new(),
    };
    let handle = live.session(&lca_tools::CancelFlag::new());
    live.shutdown();
    let err = handle
        .call("echo", &serde_json::json!({}))
        .expect_err("a disabled row refuses the call");
    assert!(
        err.contains("disabled") && err.contains("not sent"),
        "the refusal names the disable and says nothing was sent: {err}"
    );
}
