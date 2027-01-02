//! The headless agent component under wasmtime (gh #690): a real host
//! instantiates `lca_web.wasm`, drives `lca:embed/session`, and answers the
//! `io`, `siblings` and `output` imports.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Engine, Store};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxView, WasiView};

mod world {
    wasmtime::component::bindgen!({ path: "../lca-web-io/wit", world: "agent" });
}

use world::exports::lca::embed::session::Options;
use world::lca::embed::{io, output, siblings};

const AGENT_WASM: &str = "wasm32-wasip2/debug/lca_web.wasm";

fn artifact_or_skip(row: &str) -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root");
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let path = target.join(AGENT_WASM);
    if path.is_file() {
        return Some(path);
    }
    let reason = format!(
        "{row}: the component is missing at {}; build it with `cargo build --target wasm32-wasip2 -p lca-web --features scripted-provider`",
        path.display()
    );
    if std::env::var("LCA_REQUIRE_WASM").is_ok() {
        panic!("LCA_REQUIRE_WASM is set and {reason}");
    }
    eprintln!("skip: {reason}");
    None
}

struct SharedState {
    next_id: u64,
    pending: VecDeque<io::Event>,
    outputs: Vec<String>,
    submitted: Vec<io::Op>,
    permission_answers: VecDeque<io::Decision>,
    exec_output: Vec<u8>,
}

struct HostShared {
    state: Mutex<SharedState>,
    changed: Condvar,
}

impl HostShared {
    fn new() -> Arc<HostShared> {
        Arc::new(HostShared {
            state: Mutex::new(SharedState {
                next_id: 0,
                pending: VecDeque::new(),
                outputs: Vec::new(),
                submitted: Vec::new(),
                permission_answers: VecDeque::new(),
                exec_output: b"host command output\n".to_vec(),
            }),
            changed: Condvar::new(),
        })
    }

    fn push_event(&self, event: io::Event) {
        self.state.lock().unwrap().pending.push_back(event);
        self.changed.notify_all();
    }

    fn outputs(&self) -> Vec<String> {
        self.state.lock().unwrap().outputs.clone()
    }

    fn permission_asks(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .submitted
            .iter()
            .filter_map(|op| match op {
                io::Op::AskPermission(action) => Some(action.clone()),
                _ => None,
            })
            .collect()
    }

    fn wait_for_output(&self, predicate: impl Fn(&[String]) -> bool) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut state = self.state.lock().unwrap();
        loop {
            if predicate(&state.outputs) {
                return state.outputs.clone();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                panic!("timed out waiting for output; got: {:?}", state.outputs);
            }
            let (guard, _) = self.changed.wait_timeout(state, left).unwrap();
            state = guard;
        }
    }
}

struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    shared: Arc<HostShared>,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl io::Host for HostState {
    fn submit(&mut self, op: io::Op) -> u64 {
        let mut state = self.shared.state.lock().unwrap();
        state.next_id += 1;
        let id = state.next_id;
        state.submitted.push(op.clone());
        match &op {
            io::Op::AskPermission(_) => {
                let decision = state
                    .permission_answers
                    .pop_front()
                    .unwrap_or(io::Decision::Deny);
                state
                    .pending
                    .push_back(io::Event::Completed((id, io::Outcome::Decided(decision))));
            }
            io::Op::Exec(_) => {
                let bytes = state.exec_output.clone();
                state.pending.push_back(io::Event::ExecOutput((id, bytes)));
                state.pending.push_back(io::Event::Completed((
                    id,
                    io::Outcome::ExecEnded(io::ExecEnd::Exited(0)),
                )));
            }
            io::Op::HttpStart(_) => {
                state.pending.push_back(io::Event::Completed((
                    id,
                    io::Outcome::Failed("no network in this host".to_string()),
                )));
            }
            io::Op::HttpRead(_) => {
                state
                    .pending
                    .push_back(io::Event::Completed((id, io::Outcome::HttpChunk(None))));
            }
        }
        self.shared.changed.notify_all();
        id
    }

    fn abort(&mut self, _id: u64) {}

    fn wait(&mut self, timeout_ms: Option<u32>) -> Vec<io::Event> {
        let mut state = self.shared.state.lock().unwrap();
        if state.pending.is_empty() {
            let wait = timeout_ms.unwrap_or(50);
            if wait > 0 {
                let (guard, _) = self
                    .shared
                    .changed
                    .wait_timeout(state, Duration::from_millis(u64::from(wait)))
                    .unwrap();
                state = guard;
            }
        }
        let mut out = Vec::new();
        while out.len() < 256 {
            let Some(event) = state.pending.pop_front() else {
                break;
            };
            out.push(event);
        }
        out
    }
}

impl siblings::Host for HostState {
    fn start(&mut self, _package: String) -> Result<u32, String> {
        Err("siblings are not loaded in this host".to_string())
    }

    fn post(&mut self, _sibling: u32, _frame: Vec<u8>) {}

    fn terminate(&mut self, _sibling: u32) {}
}

impl output::Host for HostState {
    fn emit(&mut self, envelope_json: String) {
        self.shared
            .state
            .lock()
            .unwrap()
            .outputs
            .push(envelope_json);
        self.shared.changed.notify_all();
    }
}

enum Command {
    Version(Sender<String>),
    Open {
        options: Options,
        resume: Option<String>,
        reply: Sender<Result<String, String>>,
    },
    Send {
        turn: u32,
        prompt: String,
        reply: Sender<Result<String, String>>,
    },
    Close(Sender<()>),
}

struct Agent {
    root: PathBuf,
    shared: Arc<HostShared>,
    commands: Sender<Command>,
}

impl Agent {
    fn start(tag: &str, component: PathBuf) -> Agent {
        let root = lca_protocol::temp_root().join(format!(
            "lca-web-component-{tag}-{}",
            lca_protocol::instance_id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["project", "data", "home", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        let shared = HostShared::new();
        let (commands, inbox) = mpsc::channel();
        let (ready, ready_inbox) = mpsc::channel();
        let thread_root = root.clone();
        let thread_shared = shared.clone();
        let thread_component = component.clone();
        std::thread::spawn(move || {
            run_agent(thread_root, thread_component, thread_shared, inbox, ready);
        });
        ready_inbox
            .recv_timeout(Duration::from_secs(300))
            .expect("the agent thread compiled and instantiated the component");
        let _ = component;
        Agent {
            root,
            shared,
            commands,
        }
    }

    fn version(&self) -> String {
        let (reply, inbox) = mpsc::channel();
        self.commands.send(Command::Version(reply)).unwrap();
        inbox.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    fn options(&self) -> Options {
        Options {
            cwd: "/project".to_string(),
            data_dir: "/data".to_string(),
            provider: "scripted".to_string(),
            model: String::new(),
            trust_workspace: true,
            allow_hosts: Vec::new(),
            config: Vec::new(),
            executor: false,
        }
    }

    fn open(&self, options: Options, resume: Option<String>) -> Result<String, String> {
        let (reply, inbox) = mpsc::channel();
        self.commands
            .send(Command::Open {
                options,
                resume,
                reply,
            })
            .unwrap();
        inbox.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    fn send(&self, turn: u32, prompt: &str) -> Result<String, String> {
        let (reply, inbox) = mpsc::channel();
        self.commands
            .send(Command::Send {
                turn,
                prompt: prompt.to_string(),
                reply,
            })
            .unwrap();
        inbox.recv_timeout(Duration::from_secs(30)).unwrap()
    }

    fn send_async(&self, turn: u32, prompt: &str) -> Receiver<Result<String, String>> {
        let (reply, inbox) = mpsc::channel();
        self.commands
            .send(Command::Send {
                turn,
                prompt: prompt.to_string(),
                reply,
            })
            .unwrap();
        inbox
    }

    fn close(&self) {
        let (reply, inbox) = mpsc::channel();
        self.commands.send(Command::Close(reply)).unwrap();
        inbox.recv_timeout(Duration::from_secs(10)).unwrap();
    }

    fn write_script(&self, script: &serde_json::Value) {
        std::fs::write(
            self.root.join("data/scripted.json"),
            serde_json::to_string(script).unwrap(),
        )
        .unwrap();
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn compiled_component(component_path: &Path) -> (Engine, Arc<Component>) {
    static COMPILED: std::sync::OnceLock<(Engine, Arc<Component>)> = std::sync::OnceLock::new();
    let (engine, component) = COMPILED.get_or_init(|| {
        let bytes = std::fs::read(component_path).expect("read component");
        let mut config = wasmtime::Config::new();
        config.wasm_component_model(true);
        config.parallel_compilation(true);
        config.cranelift_opt_level(wasmtime::OptLevel::None);
        let engine = Engine::new(&config).expect("engine");
        // Nextest runs each row in its own process: share the one compiled
        // copy through a content-keyed file in the temp root so the other
        // rows deserialize in milliseconds instead of compiling 17 MB again.
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        let cache_dir = lca_protocol::temp_root();
        let _ = std::fs::create_dir_all(&cache_dir);
        let cache_name = format!(
            "lca-web-component-{}-{:016x}.bin",
            bytes.len(),
            hasher.finish()
        );
        let cache = cache_dir.join(&cache_name);
        let lock = cache_dir.join(format!("{cache_name}.lock"));
        let component = loop {
            if let Ok(cached) = std::fs::read(&cache) {
                // SAFETY: the cache is written by `Component::serialize` from
                // this same test binary's engine configuration, in a private
                // temp dir keyed by the component bytes' hash.
                #[allow(unsafe_code)]
                if let Ok(component) = unsafe { Component::deserialize(&engine, &cached) } {
                    break Arc::new(component);
                }
                let _ = std::fs::remove_file(&cache);
            }
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock)
            {
                Ok(_) => {
                    let component = Component::new(&engine, &bytes).expect("component compiles");
                    if let Ok(serialized) = component.serialize() {
                        let staging = cache_dir
                            .join(format!("{cache_name}.tmp-{}", lca_protocol::instance_id()));
                        if std::fs::write(&staging, &serialized).is_ok() {
                            let _ = std::fs::rename(&staging, &cache);
                        }
                    }
                    let _ = std::fs::remove_file(&lock);
                    break Arc::new(component);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Ok(meta) = std::fs::metadata(&lock)
                        && meta
                            .modified()
                            .ok()
                            .and_then(|time| time.elapsed().ok())
                            .is_some_and(|age| age > Duration::from_secs(600))
                    {
                        let _ = std::fs::remove_file(&lock);
                        continue;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(_) => {
                    break Arc::new(Component::new(&engine, &bytes).expect("component compiles"));
                }
            }
        };
        (engine, component)
    });
    (engine.clone(), component.clone())
}

fn run_agent(
    root: PathBuf,
    component_path: PathBuf,
    shared: Arc<HostShared>,
    inbox: Receiver<Command>,
    ready: Sender<()>,
) {
    let (engine, component) = compiled_component(&component_path);
    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).expect("wasi links");
    world::Agent::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
        .expect("lca:embed links");

    let mut wasi = WasiCtx::builder();
    wasi.preopened_dir(&root, "/", FsPerms::ReadWrite)
        .expect("preopen root");
    wasi.env("HOME", "/home");
    wasi.env("TMPDIR", "/tmp");
    wasi.allow_blocking_current_thread(true);
    let mut store = Store::new(
        &engine,
        HostState {
            wasi: wasi.build(),
            table: ResourceTable::new(),
            shared,
        },
    );
    let instance = world::Agent::instantiate(&mut store, component.as_ref(), &linker)
        .expect("the component instantiates");
    let session = instance.lca_embed_session();
    let _ = ready.send(());
    while let Ok(command) = inbox.recv() {
        match command {
            Command::Version(reply) => {
                let version = session.call_version(&mut store).expect("version");
                let _ = reply.send(version);
            }
            Command::Open {
                options,
                resume,
                reply,
            } => {
                let result = session
                    .call_open(&mut store, &options, resume.as_deref())
                    .expect("open does not trap");
                let _ = reply.send(result);
            }
            Command::Send {
                turn,
                prompt,
                reply,
            } => {
                let result = session
                    .call_send(&mut store, turn, &prompt)
                    .expect("send does not trap");
                let _ = reply.send(result);
            }
            Command::Close(reply) => {
                session.call_close(&mut store).expect("close does not trap");
                let _ = reply.send(());
            }
        }
    }
}

fn json_lines(outputs: &[String]) -> Vec<serde_json::Value> {
    outputs
        .iter()
        .map(|line| serde_json::from_str(line).expect("each envelope is JSON"))
        .collect()
}

fn rows_with_type(outputs: &[String], kind: &str) -> Vec<serde_json::Value> {
    json_lines(outputs)
        .into_iter()
        .filter(|row| row["type"] == kind)
        .collect()
}

fn session_log(root: &Path) -> String {
    fn walk(dir: &Path, out: &mut String) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.file_name().is_some_and(|name| name == "log.jsonl")
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                out.push_str(&text);
            }
        }
    }
    let mut out = String::new();
    walk(&root.join("data/sessions"), &mut out);
    out
}

// Verifies: gh #690 - a scripted turn streams the documented envelope.
#[test]
fn a_scripted_turn_streams_the_documented_envelope() {
    let row = "a_scripted_turn_streams_the_documented_envelope";
    let Some(component) = artifact_or_skip(row) else {
        return;
    };
    let agent = Agent::start(row, component);
    agent.write_script(&serde_json::json!({
        "turns": [[{"text": "Hel"}, {"text": "lo"}]]
    }));
    let id = agent.open(agent.options(), None).expect("open");
    assert!(!id.is_empty(), "open answers the session id");
    assert_eq!(agent.version(), env!("CARGO_PKG_VERSION"));
    let outcome = agent.send(1, "hi").expect("turn ran");
    let outcome: serde_json::Value = serde_json::from_str(&outcome).expect("outcome json");
    assert_eq!(outcome["status"], "ok");
    assert_eq!(outcome["stop_reason"], "stop");
    let rows = json_lines(&agent.shared.outputs());
    let kinds: Vec<&str> = rows
        .iter()
        .map(|row| row["type"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(kinds.first(), Some(&"session-start"));
    assert!(kinds.contains(&"turn-start"));
    let deltas: Vec<&str> = rows
        .iter()
        .filter(|row| row["type"] == "text-delta")
        .map(|row| row["delta"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(deltas, vec!["Hel", "lo"]);
    assert!(kinds.contains(&"turn-end"));
    assert!(kinds.contains(&"message-start"));
    assert!(kinds.contains(&"message-end"));
    agent.close();
}

// Verifies: gh #690 - a denied write is recorded and the turn continues.
#[test]
fn a_denied_write_is_recorded_and_the_turn_continues() {
    let row = "a_denied_write_is_recorded_and_the_turn_continues";
    let Some(component) = artifact_or_skip(row) else {
        return;
    };
    let agent = Agent::start(row, component);
    agent.write_script(&serde_json::json!({
        "turns": [
            [{"tool": {"name": "write", "arguments": {"path": "/escape.txt", "content": "nope"}}}],
            [{"text": "continued after denial"}]
        ]
    }));
    agent.open(agent.options(), None).expect("open");
    let outcome = agent.send(1, "try to write outside").expect("turn ran");
    let outcome: serde_json::Value = serde_json::from_str(&outcome).expect("outcome json");
    assert_eq!(outcome["status"], "ok");
    assert_eq!(outcome["stop_reason"], "stop");
    let outputs = agent.shared.outputs();
    let results = rows_with_type(&outputs, "tool-result");
    assert!(
        results.iter().any(|result| result["status"] == "denied"),
        "the denied tool call closed with status denied: {results:?}"
    );
    let deltas: Vec<String> = rows_with_type(&outputs, "text-delta")
        .into_iter()
        .filter_map(|row| row["delta"].as_str().map(str::to_string))
        .collect();
    assert!(deltas.iter().any(|delta| delta == "continued after denial"));
    assert!(
        agent
            .shared
            .permission_asks()
            .iter()
            .any(|action| action.contains("write")),
        "the host was asked about the outside write"
    );
    let log = session_log(&agent.root);
    assert!(
        log.contains("\"t\":\"permission\"") && log.contains("denied"),
        "the denial is recorded in the session log:\n{log}"
    );
    assert!(!agent.root.join("escape.txt").exists());
    agent.close();
}

// Verifies: gh #690 - a cancel during a pause ends the turn and the session
// accepts another.
#[test]
fn a_cancel_during_a_pause_ends_the_turn_and_the_session_accepts_another() {
    let row = "a_cancel_during_a_pause_ends_the_turn_and_the_session_accepts_another";
    let Some(component) = artifact_or_skip(row) else {
        return;
    };
    let agent = Agent::start(row, component);
    agent.write_script(&serde_json::json!({
        "turns": [
            [{"text": "before"}, {"pause_ms": 5000}, {"text": "after"}],
            [{"text": "second answer"}]
        ]
    }));
    agent.open(agent.options(), None).expect("open");
    let reply = agent.send_async(1, "start a long turn");
    agent
        .shared
        .wait_for_output(|outputs| outputs.iter().any(|line| line.contains("before")));
    agent.shared.push_event(io::Event::Cancel(1));
    let cancelled = reply
        .recv_timeout(Duration::from_secs(15))
        .expect("the cancelled turn returned")
        .expect("a cancelled turn is still a run");
    let cancelled: serde_json::Value = serde_json::from_str(&cancelled).expect("outcome json");
    assert_eq!(cancelled["stop_reason"], "cancelled", "{cancelled}");
    let second = agent.send(2, "try again").expect("second turn ran");
    let second: serde_json::Value = serde_json::from_str(&second).expect("outcome json");
    assert_eq!(second["stop_reason"], "stop", "{second}");
    let outputs = agent.shared.outputs();
    assert!(
        rows_with_type(&outputs, "text-delta")
            .iter()
            .any(|row| row["delta"] == "second answer"),
        "the next turn ran after the cancel"
    );
    agent.close();
}

// Verifies: gh #690 - a cancel for a finished turn does not affect the next
// one.
#[test]
fn a_late_cancel_for_a_finished_turn_does_not_affect_the_next_one() {
    let row = "a_late_cancel_for_a_finished_turn_does_not_affect_the_next_one";
    let Some(component) = artifact_or_skip(row) else {
        return;
    };
    let agent = Agent::start(row, component);
    agent.write_script(&serde_json::json!({
        "turns": [
            [{"text": "first answer"}],
            [{"pause_ms": 20}, {"text": "next answer"}]
        ]
    }));
    agent.open(agent.options(), None).expect("open");
    let first = agent.send(1, "first").expect("first turn ran");
    let first: serde_json::Value = serde_json::from_str(&first).expect("outcome json");
    assert_eq!(first["stop_reason"], "stop");
    agent.shared.push_event(io::Event::Cancel(1));
    let next = agent.send(2, "second").expect("second turn ran");
    let next: serde_json::Value = serde_json::from_str(&next).expect("outcome json");
    assert_eq!(next["stop_reason"], "stop", "{next}");
    assert!(
        rows_with_type(&agent.shared.outputs(), "text-delta")
            .iter()
            .any(|row| row["delta"] == "next answer"),
        "the next turn was not cancelled by the finished turn's cancel"
    );
    agent.close();
}

// Verifies: gh #690 - a resumed session sends the earlier turns: the second
// prompt is appended to the same session and the provider answers it.
#[test]
fn a_resumed_session_sends_the_earlier_turns() {
    let row = "a_resumed_session_sends_the_earlier_turns";
    let Some(component) = artifact_or_skip(row) else {
        return;
    };
    let agent = Agent::start(row, component);
    agent.write_script(&serde_json::json!({
        "turns": [[{"text": "first reply"}], [{"text": "second reply"}]]
    }));
    let id = agent.open(agent.options(), None).expect("open");
    agent.send(1, "remember quokka").expect("first turn ran");
    agent.close();
    agent.write_script(&serde_json::json!({
        "turns": [[{"text": "second reply"}]]
    }));
    let resumed = agent
        .open(agent.options(), Some(id.clone()))
        .expect("resume");
    assert_eq!(resumed, id, "resume reopens the same session");
    let outcome = agent.send(1, "what did I say?").expect("resumed turn ran");
    let outcome: serde_json::Value = serde_json::from_str(&outcome).expect("outcome json");
    assert_eq!(outcome["stop_reason"], "stop");
    let log = session_log(&agent.root);
    assert!(
        log.contains("remember quokka") && log.contains("what did I say?"),
        "both the earlier and the resumed prompt are in the same session log:\n{log}"
    );
    assert!(
        rows_with_type(&agent.shared.outputs(), "text-delta")
            .iter()
            .any(|row| row["delta"] == "second reply"),
        "the resumed provider answered"
    );
    agent.close();
}

// Verifies: gh #690 - a reply of 1,000 deltas arrives complete and in order.
#[test]
fn a_thousand_deltas_arrive_in_order() {
    let row = "a_thousand_deltas_arrive_in_order";
    let Some(component) = artifact_or_skip(row) else {
        return;
    };
    let agent = Agent::start(row, component);
    let steps: Vec<serde_json::Value> = (0..1000)
        .map(|index| serde_json::json!({"text": format!("{index},")}))
        .collect();
    agent.write_script(&serde_json::json!({"turns": [steps]}));
    agent.open(agent.options(), None).expect("open");
    let outcome = agent.send(1, "stream a long reply").expect("turn ran");
    let outcome: serde_json::Value = serde_json::from_str(&outcome).expect("outcome json");
    assert_eq!(outcome["status"], "ok");
    let outputs = agent.shared.outputs();
    let deltas: Vec<String> = rows_with_type(&outputs, "text-delta")
        .into_iter()
        .filter_map(|row| row["delta"].as_str().map(str::to_string))
        .collect();
    let expected: Vec<String> = (0..1000).map(|index| format!("{index},")).collect();
    assert_eq!(deltas.len(), 1000, "all 1,000 deltas arrived");
    assert_eq!(deltas, expected, "deltas stayed in order");
    agent.close();
}

// Verifies: gh #690 - `version` answers the built version, and the fixed open
// and send errors plus an unknown resume id are the documented ones.
#[test]
fn version_errors_and_unknown_resume_follow_the_contract() {
    let row = "version_errors_and_unknown_resume_follow_the_contract";
    let Some(component) = artifact_or_skip(row) else {
        return;
    };
    let agent = Agent::start(row, component);
    agent.write_script(&serde_json::json!({"turns": [[{"text": "ok"}]]}));
    assert_eq!(agent.version(), env!("CARGO_PKG_VERSION"));
    let mut missing_provider = agent.options();
    missing_provider.provider = "nope".to_string();
    let error = agent
        .open(missing_provider, None)
        .expect_err("an unknown provider refuses open");
    assert_eq!(error, "no provider named nope is loaded");
    agent.open(agent.options(), None).expect("first open");
    let error = agent
        .open(agent.options(), None)
        .expect_err("a second open refuses");
    assert_eq!(error, "a session is already open");
    agent.close();
    let error = agent.send(1, "hi").expect_err("send needs a session");
    assert_eq!(error, "no session is open");
    let error = agent
        .open(agent.options(), Some("nope-session".to_string()))
        .expect_err("an unknown resume id refuses");
    assert!(
        error.contains("nope-session") && error.contains("missing"),
        "the session store's own text is returned: {error}"
    );
}
