//! Gh #771: the `browse` world through the real extension host and its
//! committed `extensions/browse-probe` component.
//!
//! Verifies: FR-PERM-29, FR-PERM-30, FR-PERM-31; gh #771's host acceptance
//! rows (`a_guest_loads_a_page_through_the_host`, `a_crash_stops_running_requests`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, LoadError};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResultStatus};

const MANIFEST: &str = include_str!("../../../extensions/browse-probe/extension.toml");
const FIXTURE: &[u8] = include_bytes!("../../../extensions/browse-probe/fixtures/component.wasm");

struct AllowPrompt;
impl PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-browse-host-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(AllowPrompt)),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        project: root.join("workspace"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    })
}

fn limits() -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 100_000_000,
        log_limit_bytes: 4096,
        cancel_grace: Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

fn call(arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: "probe".to_string(),
        arguments: arguments.to_string(),
        parent_call_id: None,
    }
}

fn manifest_without_browse() -> String {
    let mut out = String::new();
    for line in MANIFEST.lines() {
        if line.trim_start().starts_with("[capabilities.browse]") {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn run_tool(
    handle: &lca_ext_host::WasmExtension,
    call: &ToolCall,
) -> Result<lca_protocol::ToolResult, lca_protocol::DispatchError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(handle.execute_tool(call))
}

fn closed_within(stream: &mut std::net::TcpStream, window: Duration) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let deadline = Instant::now() + window;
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

// Verifies: gh #771 - declaring the `browse` world without
// `[capabilities.browse]` is refused at link time by name, before any store.
#[test]
fn the_browse_world_needs_its_permission() {
    let mut host = ExtHost::new(limits(), env("no-capability"));
    let manifest = manifest_without_browse();
    assert!(
        !manifest.contains("[capabilities.browse]"),
        "the fixture manifest controls this row: {manifest}"
    );
    let err = host
        .load(FIXTURE, &manifest)
        .err()
        .expect("a browse world needs the browse capability");
    assert!(
        matches!(err, LoadError::Link(_)),
        "the refusal is a link failure, not a runtime denial: {err:?}"
    );
    let text = err.to_string();
    assert!(text.contains("`browse` world is refused"), "{text}");
    assert!(text.contains("[capabilities.browse]"), "{text}");
    assert!(text.contains("reason"), "names the fix: {text}");

    // The granted manifest loads and the host links the import.
    let granted = host.load(FIXTURE, MANIFEST).expect("granted probe loads");
    assert!(granted.is_enabled());
}

// Verifies: gh #771 acceptance 1 - a granted guest opens a visited page and
// its request through the host (the user answers the one visit question).
#[test]
fn a_guest_loads_a_page_through_the_host() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let body = "hello from page";
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    });
    let mut host = ExtHost::new(limits(), env("loads-page"));
    let handle = host.load(FIXTURE, MANIFEST).expect("loads");
    let result = run_tool(
        &handle,
        &call(serde_json::json!({
            "mode": "fetch",
            "url": format!("http://{addr}/page")
        })),
    )
    .expect("guest call crosses");
    assert_eq!(result.status, ToolResultStatus::Ok, "{result:?}");
    assert!(
        result.content.contains("status=200 body=hello from page"),
        "the page arrived through the host: {}",
        result.content
    );
    server.join().expect("server joins");
}

// Verifies: gh #771 - after the guest crashes, no page request is still
// running: the host reset stops it and the peer sees the connection close.
#[test]
fn a_crash_stops_running_requests() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (accepted_tx, accepted_rx) = mpsc::channel();
    let (closed_tx, closed_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let _ = accepted_tx.send(());
        let closed = closed_within(&mut stream, Duration::from_secs(5));
        let _ = closed_tx.send(closed);
    });

    let mut host = ExtHost::new(limits(), env("crash"));
    // Restart policy: the crash must stop the request through `classify`'s
    // browse reset, not only because a disable also clears the table.
    let manifest = format!("{MANIFEST}\n[limits]\non_crash = \"restart\"\n");
    let handle = host.load(FIXTURE, &manifest).expect("loads");
    let started = run_tool(
        &handle,
        &call(serde_json::json!({
            "mode": "start",
            "url": format!("http://{addr}/hang")
        })),
    )
    .expect("start returns");
    assert!(
        started.content.starts_with("visit="),
        "request started: {}",
        started.content
    );
    accepted_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the server saw the running request");

    let err = run_tool(&handle, &call(serde_json::json!({ "mode": "crash" })))
        .expect_err("the guest trapped");
    assert!(err.to_string().contains("crashed"), "{err}");
    assert!(
        closed_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the server reports closure"),
        "the crash stopped the running request"
    );
    assert!(
        handle.is_enabled(),
        "the restart policy kept the extension on"
    );
    server.join().expect("server joins");
}
