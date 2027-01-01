//! GitHub #1, live: a scripted stdio client drives `lca acp` end to end
//! against the loopback mock provider: initialize negotiation, session/new →
//! streaming prompt updates with a real tool call → terminal idle update,
//! cancel mid-tool-call, resume/list, the permission allow/deny round trip,
//! and the error/framing surface.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

// Gh #716: trust flags reach the editor session's grant store.
#[path = "e2e_acp/trust.rs"]
mod trust;
// Gh #786: configured MCP servers offer their tools in an editor session.
#[path = "e2e_acp/mcp.rs"]
mod mcp;

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Mock, Reply, Sandbox, rt, sandbox, sse_text, sse_tool_call, start_mock};
use serde_json::{Value, json};

const BUDGET: Duration = Duration::from_secs(120);

fn sse_text_chunks(chunks: &[&str]) -> String {
    let mut body = String::new();
    for chunk in chunks {
        body.push_str(&format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{chunk}\"}}}}]}}\n\n"
        ));
    }
    body.push_str("data: [DONE]\n\n");
    body
}

/// A scripted ACP client over the real binary's pipes.
struct AcpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: Arc<Mutex<String>>,
    seen: Vec<Value>,
    next_id: u64,
}

impl AcpClient {
    fn spawn(box_: &Sandbox, mock: &Mock, extra_args: &[&str]) -> AcpClient {
        Self::spawn_env(box_, mock, extra_args, &[])
    }

    fn spawn_env(
        box_: &Sandbox,
        mock: &Mock,
        extra_args: &[&str],
        envs: &[(&str, &str)],
    ) -> AcpClient {
        let mut args: Vec<&str> = vec!["--model", "zen-free"];
        args.extend_from_slice(extra_args);
        args.push("acp");
        let mut command = Command::new(env!("CARGO_BIN_EXE_lca"));
        command
            .args(&args)
            .current_dir(box_.project())
            .env("HOME", &box_.home)
            .env("USERPROFILE", &box_.home)
            .env("XDG_DATA_HOME", &box_.data)
            .env("APPDATA", &box_.data)
            .env("LOCALAPPDATA", &box_.data)
            .env("XDG_CONFIG_HOME", box_.home.join(".config"))
            .env("OPENAI_BASE_URL", mock.url())
            .env("OPENAI_API_KEY", "test-key")
            .env("OPENAI_MODEL", "test-model")
            .env("LCA_UPDATE_CHECK", "false")
            .stdin(Stdio::piped());
        for (key, value) in envs {
            command.env(key, value);
        }
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn lca acp");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr_pipe = child.stderr.take().expect("piped stderr");
        let stderr = Arc::new(Mutex::new(String::new()));
        let stderr_sink = stderr.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr_pipe);
            let mut buffer = String::new();
            while let Ok(n) = reader.read_line(&mut buffer) {
                if n == 0 {
                    break;
                }
                stderr_sink
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .push_str(&buffer);
                buffer.clear();
            }
        });
        let stdin = Some(child.stdin.take().expect("piped stdin"));
        AcpClient {
            child,
            stdin,
            lines,
            stderr,
            seen: Vec::new(),
            next_id: 0,
        }
    }

    fn stderr_text(&self) -> String {
        self.stderr
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn write(&mut self, value: &Value) {
        let line = serde_json::to_string(value).expect("serialize request");
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{line}").expect("write request");
        stdin.flush().expect("flush request");
    }

    fn write_raw(&mut self, text: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        stdin.write_all(text.as_bytes()).expect("write raw");
        stdin.flush().expect("flush raw");
    }

    fn request(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
        id
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.write(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }));
    }

    fn next(&mut self) -> Value {
        match self.lines.recv_timeout(BUDGET) {
            Ok(line) => {
                let value: Value = serde_json::from_str(&line)
                    .unwrap_or_else(|err| panic!("non-JSON stdout line {line:?}: {err}"));
                assert_eq!(
                    value.get("jsonrpc"),
                    Some(&json!("2.0")),
                    "every stdout line is a JSON-RPC message: {value}"
                );
                assert!(
                    self.seen.len() < 4096,
                    "the stream should settle; stderr: {}",
                    self.stderr_text()
                );
                self.seen.push(value.clone());
                value
            }
            Err(RecvTimeoutError::Timeout) => {
                panic!(
                    "no ACP record within {BUDGET:?}; stderr: {}",
                    self.stderr_text()
                )
            }
            Err(RecvTimeoutError::Disconnected) => {
                panic!(
                    "stdout closed with no record; stderr: {}",
                    self.stderr_text()
                )
            }
        }
    }

    fn wait_for(&mut self, mut wanted: impl FnMut(&Value) -> bool) -> Value {
        loop {
            let record = self.next();
            if wanted(&record) {
                return record;
            }
        }
    }

    fn response(&mut self, id: u64) -> Value {
        self.wait_for(|record| record.get("method").is_none() && record["id"] == json!(id))
    }

    fn initialize(&mut self) -> Value {
        let id = self.request(
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": {}}),
        );
        self.response(id)
    }

    fn new_session(&mut self, box_: &Sandbox) -> String {
        let cwd = box_.project().to_string_lossy().into_owned();
        let id = self.request("session/new", json!({"cwd": cwd, "mcpServers": []}));
        let response = self.response(id);
        assert!(
            response.get("error").is_none(),
            "session/new succeeds: {response}"
        );
        response["result"]["sessionId"]
            .as_str()
            .expect("session id")
            .to_string()
    }

    fn finish(&mut self) -> (ExitStatus, Vec<Value>) {
        self.finish_within(Duration::from_secs(30))
    }

    fn finish_within(&mut self, budget: Duration) -> (ExitStatus, Vec<Value>) {
        drop(self.stdin.take());
        let deadline = Instant::now() + budget;
        let status = loop {
            match self.child.try_wait().expect("try_wait") {
                Some(status) => break status,
                None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                None => {
                    let _ = self.child.kill();
                    panic!(
                        "lca acp did not exit after stdin EOF; stderr: {}",
                        self.stderr_text()
                    );
                }
            }
        };
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(2)) {
            let value: Value = serde_json::from_str(&line)
                .unwrap_or_else(|err| panic!("tail stdout line {line:?}: {err}"));
            self.seen.push(value);
        }
        (status, self.seen.clone())
    }
}

// Verifies: #1 acceptance 1 - `initialize` negotiates protocolVersion 1,
// reports the agent capabilities and info, advertises no auth methods, and
// refuses an unknown major with a JSON-RPC error naming the mismatch.
#[test]
fn initialize_negotiates_protocol_version_1_and_refuses_an_unknown_major() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![]));
    let box_ = sandbox("acp-initialize");
    let mut client = AcpClient::spawn(&box_, &mock, &[]);

    let response = client.initialize();
    let result = &response["result"];
    assert_eq!(
        result["protocolVersion"], 1,
        "version one is echoed: {response}"
    );
    assert_eq!(result["agentInfo"]["name"], "lca");
    assert_eq!(result["agentInfo"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(result["authMethods"], json!([]));
    assert_eq!(result["agentCapabilities"]["loadSession"], false);
    assert_eq!(
        result["agentCapabilities"]["sessionCapabilities"]["list"],
        json!({})
    );
    assert_eq!(
        result["agentCapabilities"]["sessionCapabilities"]["resume"],
        json!({})
    );

    let bad = client.request("initialize", json!({"protocolVersion": 2}));
    let error = client.response(bad);
    assert_eq!(error["error"]["code"], -32602, "invalid params: {error}");
    let message = error["error"]["message"].as_str().expect("message");
    assert!(
        message.contains('2') && message.contains('1'),
        "the refusal names the requested and supported versions: {message}"
    );

    let (status, records) = client.finish();
    assert!(
        status.success(),
        "clean EOF exits 0; stderr: {}",
        client.stderr_text()
    );
    assert!(
        records.iter().all(|record| record["jsonrpc"] == "2.0"),
        "stdout carried JSON-RPC records only"
    );
}

// Verifies: #1 acceptance 2 - session/new → session/prompt streams the echoed
// user message, agent text chunks, a real tool call row and completion, then
// a terminal idle update with the stop reason and the matching response.
#[test]
fn session_new_prompt_streams_deltas_tool_calls_and_a_terminal_idle_update() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"echo hi"}"#)),
        Reply::Sse(sse_text_chunks(&["tool ", "done"])),
    ]));
    let box_ = sandbox("acp-prompt");
    box_.approve_loopback_net(json!({}));
    let mut client = AcpClient::spawn(&box_, &mock, &["--yolo"]);

    client.initialize();
    let session_id = client.new_session(&box_);
    assert!(!session_id.is_empty(), "the LCA session id is the ACP id");

    let prompt_id = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "run a tool"}]
        }),
    );
    let response = client.response(prompt_id);
    assert_eq!(response["result"]["stopReason"], "end_turn", "{response}");
    assert!(
        response.get("error").is_none(),
        "a completed turn is a successful response: {response}"
    );

    let updates: Vec<&Value> = client
        .seen
        .iter()
        .filter(|record| record.get("method") == Some(&json!("session/update")))
        .collect();
    assert!(
        updates.iter().any(|record| {
            record["params"]["sessionId"] == json!(session_id)
                && record["params"]["update"]["sessionUpdate"] == "user_message_chunk"
                && record["params"]["update"]["content"]["text"] == "run a tool"
        }),
        "the accepted user message is echoed: {updates:?}"
    );
    let mut text = String::new();
    for record in &updates {
        if record["params"]["update"]["sessionUpdate"] == "agent_message_chunk" {
            text.push_str(
                record["params"]["update"]["content"]["text"]
                    .as_str()
                    .unwrap_or_default(),
            );
        }
    }
    assert_eq!(
        text, "tool done",
        "delta chunks reassemble to the answer: {text:?}"
    );

    let tool_call = updates
        .iter()
        .find(|record| record["params"]["update"]["sessionUpdate"] == "tool_call")
        .unwrap_or_else(|| panic!("a tool_call update: {updates:?}"));
    assert_eq!(tool_call["params"]["update"]["name"], "shell");
    assert_eq!(tool_call["params"]["update"]["kind"], "execute");
    assert_eq!(tool_call["params"]["update"]["status"], "pending");
    assert_eq!(tool_call["params"]["update"]["title"], "echo hi");
    let call_id = tool_call["params"]["update"]["toolCallId"]
        .as_str()
        .expect("tool call id");
    assert!(
        updates.iter().any(|record| {
            let update = &record["params"]["update"];
            update["sessionUpdate"] == "tool_call_update"
                && update["toolCallId"] == json!(call_id)
                && update["status"] == "completed"
                && update["content"][0]["content"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("hi")
        }),
        "the tool result settles the same call: {updates:?}"
    );
    let idle = updates
        .iter()
        .find(|record| record["params"]["update"]["sessionUpdate"] == "state_update")
        .unwrap_or_else(|| panic!("a terminal idle update: {updates:?}"));
    assert_eq!(idle["params"]["sessionId"], json!(session_id));
    assert_eq!(idle["params"]["update"]["state"], "idle");
    assert_eq!(idle["params"]["update"]["stopReason"], "end_turn");

    let (status, _) = client.finish();
    assert!(
        status.success(),
        "clean EOF exits 0; stderr: {}",
        client.stderr_text()
    );
}

// Verifies: #1 acceptance 3 - `session/cancel` during a running tool call
// aborts the turn through the same cancellation path as Ctrl+C, reports the
// cancelled stop reason in both the idle update and prompt response, and the
// next prompt still works.
#[test]
fn session_cancel_mid_tool_call_aborts_to_idle_and_the_next_prompt_works() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"sleep 20"}"#)),
        Reply::Sse(sse_text("after cancel")),
    ]));
    let box_ = sandbox("acp-cancel");
    box_.approve_loopback_net(json!({}));
    let mut client = AcpClient::spawn(&box_, &mock, &["--yolo"]);

    client.initialize();
    let session_id = client.new_session(&box_);
    let first = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "sleep please"}]
        }),
    );
    let tool_call = client.wait_for(|record| {
        record.get("method") == Some(&json!("session/update"))
            && record["params"]["update"]["sessionUpdate"] == "tool_call"
    });
    assert_eq!(tool_call["params"]["update"]["name"], "shell");

    client.notify("session/cancel", json!({"sessionId": session_id}));
    let cancelled = client.response(first);
    assert_eq!(
        cancelled["result"]["stopReason"], "cancelled",
        "the prompt response carries the cancelled stop reason: {cancelled}"
    );
    let idle = client
        .seen
        .iter()
        .find(|record| {
            record.get("method") == Some(&json!("session/update"))
                && record["params"]["update"]["sessionUpdate"] == "state_update"
                && record["params"]["update"]["stopReason"] == "cancelled"
        })
        .unwrap_or_else(|| panic!("an idle update with cancelled: {:?}", client.seen));
    assert_eq!(idle["params"]["update"]["state"], "idle");

    let before_second = client.seen.len();
    let second = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "try again"}]
        }),
    );
    let next = client.response(second);
    assert_eq!(next["result"]["stopReason"], "end_turn", "{next}");
    let text = client.seen[before_second..]
        .iter()
        .filter_map(|record| {
            let update = record.get("params")?.get("update")?;
            (record.get("method") == Some(&json!("session/update"))
                && update["sessionUpdate"] == "agent_message_chunk")
                .then(|| {
                    update["content"]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string()
                })
        })
        .collect::<Vec<_>>()
        .join("");
    assert_eq!(
        text, "after cancel",
        "the next prompt streams its own answer"
    );

    let (status, _) = client.finish();
    assert!(
        status.success(),
        "clean EOF exits 0; stderr: {}",
        client.stderr_text()
    );
    assert!(
        !client.stderr_text().to_lowercase().contains("panic"),
        "no panic on stderr: {}",
        client.stderr_text()
    );
}

// Verifies: #1 acceptance 4 - a prior session is listed and reattached with
// `session/resume`, the next prompt appends to the same log, and an unknown id
// is refused by name.
#[test]
fn session_resume_reattaches_a_prior_session_and_session_list_lists_it() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text("first answer")),
        Reply::Sse(sse_text("second answer")),
    ]));
    let box_ = sandbox("acp-resume");
    box_.approve_loopback_net(json!({}));

    let mut first = AcpClient::spawn(&box_, &mock, &["--yolo"]);
    first.initialize();
    let session_id = first.new_session(&box_);
    let prompt = first.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "remember alpha"}]
        }),
    );
    assert_eq!(first.response(prompt)["result"]["stopReason"], "end_turn");
    let (status, _) = first.finish();
    assert!(
        status.success(),
        "first process exits 0; stderr: {}",
        first.stderr_text()
    );

    let mut second = AcpClient::spawn(&box_, &mock, &["--yolo"]);
    second.initialize();
    let project = box_.project().to_string_lossy().into_owned();
    let list_id = second.request("session/list", json!({"cwd": project}));
    let list = second.response(list_id);
    assert!(
        list["result"]["sessions"]
            .as_array()
            .expect("sessions array")
            .iter()
            .any(|session| session["sessionId"] == json!(session_id)
                && session["cwd"] == json!(project)),
        "session/list includes the prior session: {list}"
    );

    let missing_id = second.request(
        "session/resume",
        json!({"sessionId": "no-such-session", "cwd": project, "mcpServers": []}),
    );
    let missing = second.response(missing_id);
    assert_eq!(missing["error"]["code"], -32002, "{missing}");
    assert!(
        missing["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("no-such-session")),
        "the refusal names the unknown id: {missing}"
    );

    let resume_id = second.request(
        "session/resume",
        json!({"sessionId": session_id, "cwd": project, "mcpServers": []}),
    );
    let resumed = second.response(resume_id);
    assert!(resumed.get("error").is_none(), "resume succeeds: {resumed}");
    let prompt = second.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "continue beta"}]
        }),
    );
    assert_eq!(second.response(prompt)["result"]["stopReason"], "end_turn");
    let (status, _) = second.finish();
    assert!(
        status.success(),
        "second process exits 0; stderr: {}",
        second.stderr_text()
    );

    let log = find_log(&box_.state_dir(), &session_id).expect("the session log");
    let text = std::fs::read_to_string(log).expect("read log");
    assert!(
        text.contains("remember alpha"),
        "first turn is in the log: {text}"
    );
    assert!(
        text.contains("continue beta"),
        "resumed turn appended: {text}"
    );
}

fn find_log(state_dir: &std::path::Path, session_id: &str) -> Option<std::path::PathBuf> {
    let mut stack = vec![state_dir.join("sessions")];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().and_then(|name| name.to_str()) == Some(session_id) {
                    let candidate = path.join("log.jsonl");
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
                stack.push(path);
            }
        }
    }
    None
}

// Verifies: #1 acceptance 5 - a permission-gated tool call surfaces
// `session/request_permission` with named allow/deny options, an unknown
// option is refused by name while the request stays pending, and the client's
// allow and deny answers reach the model's tool result path.
#[test]
fn a_permission_gated_tool_call_surfaces_a_request_permission_and_honors_allow_and_deny() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"echo $HOME"}"#)),
        Reply::Sse(sse_text("allowed done")),
        Reply::Sse(sse_tool_call("shell", r#"{"command":"echo $HOME"}"#)),
        Reply::Sse(sse_text("denied done")),
    ]));
    let box_ = sandbox("acp-permission");
    box_.approve_loopback_net(json!({}));
    let mut client = AcpClient::spawn(&box_, &mock, &[]);

    client.initialize();
    let session_id = client.new_session(&box_);

    let first = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "ask once"}]
        }),
    );
    let permission = client
        .wait_for(|record| record.get("method") == Some(&json!("session/request_permission")));
    assert_eq!(permission["params"]["sessionId"], json!(session_id));
    assert_eq!(permission["params"]["toolCall"]["status"], "pending");
    assert!(
        permission["params"]["toolCall"]["title"]
            .as_str()
            .is_some_and(|title| title.contains("echo $HOME")),
        "the request names the action: {permission}"
    );
    let options = permission["params"]["options"]
        .as_array()
        .expect("options array");
    let kinds: Vec<&str> = options
        .iter()
        .filter_map(|option| option["kind"].as_str())
        .collect();
    assert_eq!(kinds, vec!["allow_once", "allow_always", "reject_once"]);
    assert!(
        options
            .iter()
            .all(|option| option["name"].is_string() && option["optionId"].is_string())
    );
    let permission_id = permission["id"].clone();

    // A malformed/unknown option is refused by name and leaves the ask open.
    client.write(&json!({
        "jsonrpc": "2.0",
        "id": permission_id.clone(),
        "result": {"outcome": {"outcome": "selected", "optionId": "make-it-so"}}
    }));
    let refused = client.wait_for(|record| {
        record.get("method").is_none()
            && record["id"] == permission_id
            && record.get("error").is_some()
    });
    assert!(
        refused["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("make-it-so")),
        "the unknown option is named: {refused}"
    );

    client.write(&json!({
        "jsonrpc": "2.0",
        "id": permission_id,
        "result": {"outcome": {"outcome": "selected", "optionId": "allow-once"}}
    }));
    let first_done = client.response(first);
    assert_eq!(
        first_done["result"]["stopReason"], "end_turn",
        "{first_done}"
    );
    assert!(
        client.seen.iter().any(|record| {
            let update = &record["params"]["update"];
            record.get("method") == Some(&json!("session/update"))
                && update["sessionUpdate"] == "tool_call_update"
                && update["status"] == "completed"
        }),
        "the allowed call completed: {:?}",
        client.seen
    );
    assert!(
        client.seen.iter().any(|record| {
            let update = &record["params"]["update"];
            record.get("method") == Some(&json!("session/update"))
                && update["sessionUpdate"] == "agent_message_chunk"
                && update["content"]["text"] == "allowed done"
        }),
        "the model saw the allowed tool result: {:?}",
        client.seen
    );

    // Second turn: deny the same shape and check the refusal reached the model.
    let second = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "ask twice"}]
        }),
    );
    let permission = client.wait_for(|record| {
        record.get("method") == Some(&json!("session/request_permission"))
            && record["params"]["toolCall"]["title"]
                .as_str()
                .is_some_and(|title| title.contains("echo $HOME"))
            && record["id"] != permission_id
    });
    client.write(&json!({
        "jsonrpc": "2.0",
        "id": permission["id"],
        "result": {"outcome": {"outcome": "selected", "optionId": "reject-once"}}
    }));
    let second_done = client.response(second);
    assert_eq!(
        second_done["result"]["stopReason"], "end_turn",
        "{second_done}"
    );
    assert!(
        client.seen.iter().any(|record| {
            let update = &record["params"]["update"];
            record.get("method") == Some(&json!("session/update"))
                && update["sessionUpdate"] == "tool_call_update"
                && update["status"] == "failed"
        }),
        "the denied call settled as failed: {:?}",
        client.seen
    );

    let (status, _) = client.finish();
    assert!(
        status.success(),
        "clean EOF exits 0; stderr: {}",
        client.stderr_text()
    );
    let log = find_log(&box_.state_dir(), &session_id).expect("session log");
    let text = std::fs::read_to_string(log).expect("read log");
    assert!(
        text.contains("\"decision\":\"denied\"") && text.contains("\"decision\":\"once\""),
        "the session log records both permission answers: {text}"
    );
}

// Verifies: #1 acceptance 1/error surface - an unknown method answers
// Method not found, malformed JSON answers a parse error naming the failure,
// auth methods are refused by name, and blank lines produce no records.
#[test]
fn an_unknown_method_and_invalid_json_answer_json_rpc_errors_and_auth_methods_are_refused() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![]));
    let box_ = sandbox("acp-errors");
    let mut client = AcpClient::spawn(&box_, &mock, &[]);

    let unknown = client.request("no/such/method", json!({}));
    let response = client.response(unknown);
    assert_eq!(response["error"]["code"], -32601, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("no/such/method")),
        "the unknown method is named: {response}"
    );

    for method in ["auth/login", "auth/logout"] {
        let id = client.request(method, json!({}));
        let response = client.response(id);
        assert_eq!(response["error"]["code"], -32601, "{response}");
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains(method)),
            "the auth refusal names {method}: {response}"
        );
    }

    client.write_raw("\n\r\n{not json\n");
    let parse_error = client
        .wait_for(|record| record.get("error").is_some() && record["error"]["code"] == -32700);
    assert_eq!(parse_error["id"], Value::Null);
    assert!(
        parse_error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("parse error")),
        "the parse error names the failure: {parse_error}"
    );

    // A request split across two writes still becomes one line/response.
    let id = 77;
    client.write_raw(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"initialize\","
    ));
    client.write_raw("\"params\":{\"protocolVersion\":1}}\n");
    let split =
        client.wait_for(|record| record.get("method").is_none() && record["id"] == json!(id));
    assert_eq!(split["result"]["protocolVersion"], 1);

    let (status, records) = client.finish();
    assert!(
        status.success(),
        "clean EOF exits 0; stderr: {}",
        client.stderr_text()
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record["id"].is_null() && record.get("error").is_some())
            .count(),
        1,
        "only the malformed line earned a null-id parse error; blank lines were ignored"
    );
}

// Verifies: gh #715 - ACP editor updates carry masked live output; the raw
// credential never crosses the JSON-RPC stream.
#[test]
fn acp_stream_masks_live_output() {
    let secret = "sk-proj-1234567890abcdef";
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"cat env.txt"}"#)),
        Reply::Sse(sse_text("done")),
    ]));
    let box_ = sandbox("acp-715-live");
    box_.approve_loopback_net(json!({}));
    std::fs::write(
        box_.project().join("env.txt"),
        format!("before OPENAI_API_KEY={secret} after\n"),
    )
    .expect("fixture");
    let mut client = AcpClient::spawn(&box_, &mock, &["--yolo"]);
    client.initialize();
    let session_id = client.new_session(&box_);
    let prompt_id = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "print env"}]
        }),
    );
    let response = client.response(prompt_id);
    assert_eq!(response["result"]["stopReason"], "end_turn", "{response}");
    let seen = format!("{:?}", client.seen);
    assert!(
        !seen.contains(secret),
        "raw credential reached the ACP stream: {seen}"
    );
    assert!(
        seen.contains("OPENAI_API_KEY=<redacted>"),
        "ACP carried the masked live output: {seen}"
    );
    let (status, _) = client.finish();
    assert!(status.success(), "stderr: {}", client.stderr_text());
}

// Verifies: gh #777 - the fourth `allow_public_sites` option is offered only
// for a public-site question; an ordinary shell question carries the three
// original options. (The public-site option's id/name/kind is unit-pinned in
// `acp/permission.rs`; here the real wire for a non-public question is checked.)
#[test]
fn the_option_is_offered_for_public_sites_only() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("shell", r#"{"command":"echo $HOME"}"#)),
        Reply::Sse(sse_text("done")),
    ]));
    let box_ = sandbox("acp-777-public-sites-option");
    box_.approve_loopback_net(json!({}));
    let mut client = AcpClient::spawn(&box_, &mock, &[]);
    client.initialize();
    let session_id = client.new_session(&box_);
    let prompt = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "ask once"}]
        }),
    );
    let permission = client
        .wait_for(|record| record.get("method") == Some(&json!("session/request_permission")));
    let options = permission["params"]["options"]
        .as_array()
        .expect("options array");
    let ids: Vec<&str> = options
        .iter()
        .filter_map(|option| option["optionId"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["allow-once", "allow-always", "reject-once"],
        "a shell question has no allow_public_sites option: {permission}"
    );
    assert!(
        !ids.contains(&"allow_public_sites"),
        "no public-sites option for a non-public question"
    );
    client.write(&json!({
        "jsonrpc": "2.0",
        "id": permission["id"],
        "result": {"outcome": {"outcome": "selected", "optionId": "reject-once"}}
    }));
    let done = client.response(prompt);
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    let (status, _) = client.finish();
    assert!(status.success(), "stderr: {}", client.stderr_text());
}

// Verifies: gh #738 - every closed connection leaves no ACP temp directory
// behind, including when a turn (a 30 s sleep) was running at the disconnect.
#[test]
fn a_closed_connection_removes_its_temp_directory() {
    let runtime = rt();
    let sleep_calls = (0..10)
        .map(|_| Reply::Sse(sse_tool_call("shell", r#"{"command":"sleep 30"}"#)))
        .collect::<Vec<_>>();
    let mock = runtime.block_on(start_mock(sleep_calls));
    let box_ = sandbox("acp-temp-cleanup");
    box_.approve_loopback_net(json!({}));
    for round in 0..50 {
        let mut client = AcpClient::spawn(&box_, &mock, &["--yolo"]);
        client.initialize();
        let session_id = client.new_session(&box_);
        if round % 5 == 0 {
            let _prompt = client.request(
                "session/prompt",
                json!({
                    "sessionId": session_id,
                    "prompt": [{"type": "text", "text": "sleep"}]
                }),
            );
            client.wait_for(|record| {
                record.get("method") == Some(&json!("session/update"))
                    && record["params"]["update"]["sessionUpdate"] == "tool_call"
            });
            std::thread::sleep(Duration::from_millis(80));
        }
        let started = Instant::now();
        let (status, _) = client.finish_within(Duration::from_secs(5));
        assert!(
            status.success(),
            "round {round}: clean EOF exits 0; stderr: {}",
            client.stderr_text()
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "round {round}: exited within 5 s"
        );
    }
    let tmp = box_.state_dir().join("tmp");
    if tmp.is_dir() {
        let leftovers: Vec<String> = std::fs::read_dir(&tmp)
            .expect("read tmp")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("acp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "no ACP temp entries left after 50 connections: {leftovers:?}"
        );
    }
}

// Verifies: gh #738 - a permission question asked outside a tool call (an
// ungranted provider host) brings its own `tool_call` update with the
// permission id, and the request itself carries no `kind` or `rawInput`.
#[test]
fn a_question_outside_a_tool_call_brings_its_own_call() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![]));
    let box_ = sandbox("acp-question-outside");
    box_.approve_loopback_net(json!({}));
    let base = format!("http://uncovered.example:{}/v1", mock.addr.port());
    let mut client = AcpClient::spawn_env(&box_, &mock, &[], &[("OPENAI_BASE_URL", base.as_str())]);
    client.initialize();
    let session_id = client.new_session(&box_);
    let prompt = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "hello"}]
        }),
    );
    let permission = client
        .wait_for(|record| record.get("method") == Some(&json!("session/request_permission")));
    let call_id = permission["params"]["toolCall"]["toolCallId"]
        .as_str()
        .expect("toolCallId")
        .to_string();
    assert_eq!(
        permission["id"].as_str(),
        Some(call_id.as_str()),
        "the question's own call uses the permission id: {permission}"
    );
    assert!(
        permission["params"]["toolCall"].get("kind").is_none()
            && permission["params"]["toolCall"].get("rawInput").is_none(),
        "the request carries only changed toolCall fields: {permission}"
    );
    assert!(
        client.seen.iter().any(|record| {
            let update = &record["params"]["update"];
            record.get("method") == Some(&json!("session/update"))
                && record["params"]["sessionId"] == json!(session_id)
                && update["sessionUpdate"] == "tool_call"
                && update["toolCallId"] == json!(call_id)
                && update["kind"] == "other"
                && update["status"] == "pending"
        }),
        "a tool_call update with the same id came before the question: {:?}",
        client.seen
    );
    client.write(&json!({
        "jsonrpc": "2.0",
        "id": permission["id"],
        "result": {"outcome": {"outcome": "selected", "optionId": "reject-once"}}
    }));
    let _ = client.response(prompt);
    let (status, _) = client.finish();
    assert!(
        status.success(),
        "clean EOF exits 0; stderr: {}",
        client.stderr_text()
    );
}
