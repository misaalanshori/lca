//! Gh #769 part 5: a manifest with `exclusive = true` runs one tool call at a
//! time in one instance, while spec discovery still answers from the declared
//! specs during a running call.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::time::{Duration, Instant};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, WasmExtension};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::ToolCall;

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
    let root = lca_testkit::scratch_path(&format!("lca-exclusive-{tag}"));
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

fn manifest() -> String {
    format!("{MANIFEST}\n[limits]\nexclusive = true\nfuel_per_call = 1000000000000\n")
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

/// Run one async dispatch future to completion on its own runtime.
fn run_tool(handle: Arc<WasmExtension>, call: ToolCall) -> Result<String, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime
        .block_on(handle.execute_tool(&call))
        .map(|result| result.content)
        .map_err(|err| err.to_string())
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

// Verifies: FR-EXT-14, gh #769 part 5 - two concurrent calls from two sessions share one
// instance: the answers are `call 1` then `call 2`, never two fresh `call 1`s.
#[test]
fn two_calls_share_one_instance_one_after_the_other() {
    let mut host = ExtHost::new(limits(), env("two-calls"));
    let extension = Arc::new(host.load(FIXTURE, &manifest()).expect("loads"));
    let mut next = 1;
    for round in 0..6 {
        let barrier = Arc::new(Barrier::new(3));
        let mut workers = Vec::new();
        for _ in 0..2 {
            let handle = extension.clone();
            let barrier = barrier.clone();
            workers.push(std::thread::spawn(move || {
                barrier.wait();
                run_tool(handle, call("call-count")).expect("guest answers")
            }));
        }
        barrier.wait();
        let mut answers: Vec<u64> = workers
            .into_iter()
            .map(|worker| call_number(&worker.join().expect("worker joins")))
            .collect();
        answers.sort();
        assert_eq!(
            answers,
            vec![next, next + 1],
            "round {round}: the two calls serialized on one instance"
        );
        next += 2;
    }
}

// Verifies: gh #769 part 5 - while a call holds the exclusive gate, the tool
// list is answered from the declared specs instead of waiting for the call.
#[test]
fn the_tool_list_is_answered_while_a_call_runs() {
    let mut host = ExtHost::new(limits(), env("list-while-running"));
    let extension = Arc::new(host.load(FIXTURE, &manifest()).expect("loads"));
    let before = extension.tool_specs().expect("warm specs");
    assert!(!before.is_empty(), "the specs were declared");

    let loop_worker = {
        let handle = extension.clone();
        std::thread::spawn(move || run_tool(handle, call("loop")))
    };
    wait_in_flight(&extension);

    let (specs_tx, specs_rx) = mpsc::channel();
    let lister = {
        let handle = extension.clone();
        std::thread::spawn(move || {
            let _ = specs_tx.send(handle.tool_specs().map_err(|err| err.to_string()));
        })
    };
    let listed = specs_rx.recv_timeout(Duration::from_secs(2));
    let specs = match listed {
        Ok(Ok(specs)) => specs,
        Ok(Err(err)) => {
            extension.interrupt();
            let _ = loop_worker.join();
            let _ = lister.join();
            panic!("tool list failed: {err}");
        }
        Err(timeout) => {
            extension.interrupt();
            let _ = loop_worker.join();
            let _ = lister.join();
            panic!("tool list waited behind the running call: {timeout}");
        }
    };
    assert!(
        !specs.is_empty(),
        "the specs were answered from the declared specs"
    );
    extension.interrupt();
    let outcome = loop_worker.join().expect("loop joins");
    assert!(outcome.is_err(), "the loop was interrupted");
    lister.join().expect("lister joins");
}


// Verifies: gh #769 - a nested call to the same exclusive extension is
// refused instead of waiting for itself.
#[test]
fn a_nested_call_to_the_same_exclusive_extension_is_refused_not_awaited() {
    let mut host = ExtHost::new(limits(), env("nested-self"));
    let extension = Arc::new(host.load(FIXTURE, &manifest()).expect("loads"));
    let outer = {
        let h = extension.clone();
        std::thread::spawn(move || run_tool(h, call("loop")))
    };
    wait_in_flight(&extension);
    let (tx, rx) = mpsc::channel();
    let h = extension.clone();
    let nested = ToolCall {
        call_id: "c1/1".into(),
        parent_call_id: Some("c1".into()),
        ..call("ok")
    };
    let inner = std::thread::spawn(move || {
        let _ = tx.send(run_tool(h, nested));
    });
    let answer = rx.recv_timeout(Duration::from_secs(3));
    extension.interrupt();
    let _ = outer.join();
    let _ = inner.join();
    let Ok(result) = answer else {
        panic!("the nested call was not refused in time: {answer:?}");
    };
    let Err(error) = result else {
        panic!("the nested call was not refused: {result:?}");
    };
    assert!(
        error.contains(
            "this extension runs one call at a time, so one of its tools cannot call another of its own tools"
        ),
        "{error}"
    );
}
