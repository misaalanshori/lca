//! Gh #769 part 4: a manifest's `cancel_grace_ms` lets a cancelled call finish
//! and keep its instance, while a guest that never returns is stopped when the
//! grace ends.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::net::TcpListener;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{CallError, ExtHost, ExtensionLimits, HostEnvironment, WasmExtension};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResultStatus};

const FIXTURE: &[u8] = include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");
const MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-cancel-grace-{tag}"));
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
        prompt: Arc::new(Mutex::new(Allow)),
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
        fuel_per_call: u64::MAX,
        log_limit_bytes: 4096,
        cancel_grace: Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

fn manifest(grace_ms: u64) -> String {
    format!(
        "{MANIFEST}\n[limits]\nfuel_per_call = 1000000000000\ncancel_grace_ms = {grace_ms}\n\n[capabilities.net-local]\naddresses = [\"127.0.0.1\"]\n"
    )
}

fn call(mode: &str) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: "conformance".to_string(),
        arguments: format!(r#"{{"mode":"{mode}"}}"#),
        parent_call_id: None,
    }
}

fn call_number(content: &str) -> u64 {
    content
        .strip_prefix("call ")
        .unwrap_or_else(|| panic!("not a call count: {content}"))
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("not a call count: {content}"))
}

fn wait_in_flight(handle: &WasmExtension) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while handle.in_flight() == 0 {
        assert!(
            Instant::now() < deadline,
            "the call never reached the guest"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

// Verifies: FR-EXT-13, gh #769 part 4 - a guest that returns when its blocking import is
// cancelled finishes inside its grace, checks its instance back in, and the
// next call sees the state it kept (`call 2`).
#[test]
fn a_guest_that_returns_in_time_keeps_its_state() {
    let mut host = ExtHost::new(limits(), env("keeps-state"));
    let extension = host.load(FIXTURE, &manifest(1500)).expect("loads");
    let first = extension.execute(&call("call-count")).expect("counts");
    assert_eq!(call_number(&first.content), 1);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let (accepted_tx, accepted_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        accepted_tx.send(()).expect("signal accept");
        let _ = stop_rx.recv_timeout(Duration::from_secs(5));
        drop(stream);
    });

    let polite = {
        let handle = extension.clone();
        let url = format!("http://127.0.0.1:{port}/hang");
        std::thread::spawn(move || {
            let call = ToolCall {
                call_id: "polite".to_string(),
                name: "conformance".to_string(),
                arguments: serde_json::json!({ "mode": "polite", "url": url }).to_string(),
                parent_call_id: None,
            };
            handle.execute(&call)
        })
    };
    accepted_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the guest reached the server");
    extension.interrupt();
    let outcome = polite
        .join()
        .expect("polite returns")
        .expect("guest answers");
    let _ = stop_tx.send(());
    server.join().expect("server joins");
    assert_eq!(outcome.status, ToolResultStatus::Ok, "{}", outcome.content);
    assert_eq!(outcome.content, "stopped", "the guest reacted and returned");

    extension.turn_started();
    let second = extension
        .execute(&call("call-count"))
        .expect("counts again");
    assert_eq!(
        call_number(&second.content),
        2,
        "the instance and its state survived the cancel"
    );
}

// Verifies: gh #769 part 4 - a guest that ignores the cancel (a spin loop) is
// stopped when the grace ends, and the trap is counted.
#[test]
fn a_guest_that_does_not_return_is_stopped_after_the_grace() {
    let mut host = ExtHost::new(limits(), env("stops-loop"));
    let extension = host.load(FIXTURE, &manifest(300)).expect("loads");
    let traps_before = extension.interrupt_traps();
    let worker = {
        let handle = extension.clone();
        std::thread::spawn(move || handle.execute(&call("loop")))
    };
    wait_in_flight(&extension);
    let started = Instant::now();
    extension.interrupt();
    let err = worker
        .join()
        .expect("loop returns")
        .expect_err("stopped after grace");
    let elapsed = started.elapsed();
    assert!(matches!(err, CallError::Cancelled), "got {err:?}");
    assert!(
        elapsed >= Duration::from_millis(250),
        "the grace was given before interrupting: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "but the guest was stopped promptly after it: {elapsed:?}"
    );
    assert!(
        extension.interrupt_traps() > traps_before,
        "the grace-end bump trapped the guest"
    );
}
