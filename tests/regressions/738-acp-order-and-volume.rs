//! Gh #738: the ACP bridge shows the model's words and the tool call before
//! asking permission, limits live output instead of resending it whole, and
//! cleans up its temp directories.
//!
//! Verifies: gh #738 - order and bounded volume through the real `lca acp`
//! binary against a loopback provider.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use lca_testkit::{LoopbackRequest, LoopbackResponse, LoopbackServer, ScratchDir};
use serde_json::{Value, json};

const BUDGET: Duration = Duration::from_secs(120);

fn binary() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let profile = exe.parent()?.parent()?;
    let sibling = profile.join(format!("lca{}", std::env::consts::EXE_SUFFIX));
    if sibling.is_file() {
        return Some(sibling);
    }
    ["target/debug/lca", "target/release/lca"]
        .iter()
        .map(|relative| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative))
        .find(|path| path.is_file())
}

struct World {
    root: ScratchDir,
    home: PathBuf,
    project: PathBuf,
}

impl World {
    fn new(name: &str) -> World {
        let root = ScratchDir::new(name);
        let home = root.join("home");
        let project = root.join("project");
        std::fs::create_dir_all(home.join(".lca")).expect("mkdir home");
        std::fs::create_dir_all(&project).expect("mkdir project");
        let canonical = std::fs::canonicalize(&project).expect("canonical project");
        let grants = json!({
            "version": 1,
            "projects": {
                canonical.to_string_lossy(): {
                    "trusted": true,
                    "net_patterns": ["127.0.0.1"]
                }
            }
        });
        std::fs::write(
            home.join(".lca/grants.json"),
            serde_json::to_vec_pretty(&grants).expect("grants json"),
        )
        .expect("write grants");
        World {
            root,
            home,
            project,
        }
    }
}

fn sse_line(value: &Value) -> String {
    format!("data: {value}\n\n")
}

fn sse_text(text: &str) -> String {
    let mut body = sse_line(&json!({"choices": [{"delta": {"content": text}}]}));
    body.push_str(&sse_line(
        &json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ));
    body.push_str("data: [DONE]\n\n");
    body
}

fn sse_text_then_tool_call(text: &str, name: &str, arguments: &Value) -> String {
    let arguments = serde_json::to_string(arguments).expect("arguments json");
    let mut body = sse_line(&json!({"choices": [{"delta": {"content": text}}]}));
    body.push_str(&sse_line(&json!({
        "choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "id": "call-1",
            "function": {"name": name, "arguments": ""}
        }]}}]
    })));
    body.push_str(&sse_line(&json!({
        "choices": [{"delta": {"tool_calls": [{
            "index": 0,
            "function": {"arguments": arguments}
        }]}}]
    })));
    body.push_str(&sse_line(
        &json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ));
    body.push_str("data: [DONE]\n\n");
    body
}

fn sse_tool_call(name: &str, arguments: &Value) -> String {
    sse_text_then_tool_call("", name, arguments)
}

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen_values: Vec<Value>,
    seen_lines: Vec<String>,
    next_id: u64,
}

impl Client {
    fn spawn(world: &World, server: &LoopbackServer, extra_args: &[&str]) -> Client {
        let mut args: Vec<&str> = vec!["--model", "zen-free"];
        args.extend_from_slice(extra_args);
        args.push("acp");
        let base = format!("{}/v1", server.url());
        let mut child = Command::new(binary().expect("the lca binary is built"))
            .args(&args)
            .current_dir(&world.project)
            .env("HOME", &world.home)
            .env("USERPROFILE", &world.home)
            .env("XDG_DATA_HOME", world.root.join("data"))
            .env("APPDATA", world.root.join("data"))
            .env("LOCALAPPDATA", world.root.join("data"))
            .env("XDG_CONFIG_HOME", world.home.join(".config"))
            .env("OPENAI_BASE_URL", base)
            .env("OPENAI_API_KEY", "test-key")
            .env("OPENAI_MODEL", "test-model")
            .env("LCA_UPDATE_CHECK", "false")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn lca acp");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = Some(child.stdin.take().expect("piped stdin"));
        Client {
            child,
            stdin,
            lines,
            seen_values: Vec::new(),
            seen_lines: Vec::new(),
            next_id: 0,
        }
    }

    fn write(&mut self, value: &Value) {
        let line = serde_json::to_string(value).expect("serialize request");
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{line}").expect("write request");
        stdin.flush().expect("flush request");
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

    fn next(&mut self) -> Value {
        match self.lines.recv_timeout(BUDGET) {
            Ok(line) => {
                let value: Value = serde_json::from_str(&line)
                    .unwrap_or_else(|err| panic!("non-JSON stdout line {line:?}: {err}"));
                self.seen_lines.push(line);
                self.seen_values.push(value.clone());
                value
            }
            Err(RecvTimeoutError::Timeout) => panic!("no ACP record within {BUDGET:?}"),
            Err(RecvTimeoutError::Disconnected) => panic!("stdout closed with no record"),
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

    fn new_session(&mut self, world: &World) -> String {
        let cwd = world.project.to_string_lossy().into_owned();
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

    fn finish(&mut self) -> (std::process::ExitStatus, Vec<Value>) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            match self.child.try_wait().expect("try_wait") {
                Some(status) => break status,
                None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                None => {
                    let _ = self.child.kill();
                    panic!("lca acp did not exit after stdin EOF");
                }
            }
        };
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(2)) {
            if let Ok(value) = serde_json::from_str(&line) {
                self.seen_values.push(value);
            }
        }
        (status, self.seen_values.clone())
    }
}

fn is_update(record: &Value, kind: &str) -> bool {
    record.get("method") == Some(&json!("session/update"))
        && record["params"]["update"]["sessionUpdate"] == json!(kind)
}

fn update_text(update: &Value) -> String {
    let content = &update["content"];
    let text = if content.is_array() {
        &content[0]["content"]["text"]
    } else {
        &content["text"]
    };
    text.as_str().unwrap_or_default().to_string()
}

fn find_log(dir: &Path) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|name| name == "log.jsonl") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                if text.contains("\"t\":\"tool-result\"") {
                    return Some(path);
                }
            }
        }
    }
    None
}

// Verifies: gh #738 - text and the tool call are shown before the permission
// question; the question names the tool call's id; an allowed call reports
// in_progress before its output and before completed.
#[test]
fn the_tool_call_update_precedes_its_permission_request() {
    if binary().is_none() {
        eprintln!("skip: the lca binary is not built in this run (harness-absence rule)");
        return;
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let server = {
        let calls = calls.clone();
        LoopbackServer::start(move |_request: &LoopbackRequest| {
            let nth = calls.fetch_add(1, Ordering::SeqCst);
            let body = if nth == 0 {
                sse_text_then_tool_call(
                    "I will list the files.",
                    "shell",
                    &json!({"command": "echo $HOME"}),
                )
            } else {
                sse_text("done")
            };
            LoopbackResponse::new(200, "text/event-stream", body)
        })
    };
    let world = World::new("reg738-order");
    let mut client = Client::spawn(&world, &server, &[]);
    client.initialize();
    let session_id = client.new_session(&world);
    let prompt = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "list files"}]
        }),
    );
    let permission = client
        .wait_for(|record| record.get("method") == Some(&json!("session/request_permission")));
    let permission_index = client.seen_values.len() - 1;
    let call_id = permission["params"]["toolCall"]["toolCallId"]
        .as_str()
        .expect("toolCallId")
        .to_string();
    assert_ne!(
        permission["id"], permission["params"]["toolCall"]["toolCallId"],
        "the question names the tool call, not the permission id: {permission}"
    );
    let tool_call_index = client
        .seen_values
        .iter()
        .position(|record| {
            is_update(record, "tool_call")
                && record["params"]["update"]["toolCallId"] == json!(call_id)
        })
        .unwrap_or_else(|| panic!("a tool_call with id {call_id}: {:?}", client.seen_values));
    let text_index = client
        .seen_values
        .iter()
        .position(|record| {
            is_update(record, "agent_message_chunk")
                && update_text(&record["params"]["update"]) == "I will list the files."
        })
        .unwrap_or_else(|| panic!("the model text before the call: {:?}", client.seen_values));
    assert!(text_index < permission_index, "text before the question");
    assert!(
        tool_call_index < permission_index,
        "tool_call before the question"
    );
    assert!(text_index < tool_call_index, "text before the tool_call");

    client.write(&json!({
        "jsonrpc": "2.0",
        "id": permission["id"],
        "result": {"outcome": {"outcome": "selected", "optionId": "allow-once"}}
    }));
    let done = client.response(prompt);
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    let updates: Vec<(usize, &Value)> = client
        .seen_values
        .iter()
        .enumerate()
        .filter_map(|(index, record)| {
            (record.get("method") == Some(&json!("session/update")))
                .then_some((index, &record["params"]["update"]))
        })
        .collect();
    let in_progress = updates
        .iter()
        .find(|(_, update)| {
            update["sessionUpdate"] == "tool_call_update"
                && update["toolCallId"] == json!(call_id)
                && update["status"] == "in_progress"
        })
        .map(|(index, _)| *index)
        .unwrap_or_else(|| panic!("an in_progress update for the allowed call: {updates:?}"));
    let completed = updates
        .iter()
        .find(|(_, update)| {
            update["sessionUpdate"] == "tool_call_update"
                && update["toolCallId"] == json!(call_id)
                && update["status"] == "completed"
        })
        .map(|(index, _)| *index)
        .unwrap_or_else(|| panic!("a completed update for the allowed call: {updates:?}"));
    assert!(
        in_progress < completed,
        "in_progress precedes completed: {in_progress} vs {completed}"
    );
    for (index, update) in &updates {
        if update["sessionUpdate"] == "tool_call_update"
            && update["toolCallId"] == json!(call_id)
            && update["content"].is_array()
        {
            assert!(
                in_progress < *index,
                "in_progress precedes the call's output update at {index}"
            );
        }
    }
    let (status, _) = client.finish();
    assert!(status.success(), "clean EOF exits 0");
}

// Verifies: gh #738 - a 1 MB burst of tool output produces less than 3 MB of
// ACP messages, every live content is bounded, and the final update equals the
// logged tool result.
#[test]
fn long_output_is_not_resent_for_every_chunk() {
    if binary().is_none() {
        eprintln!("skip: the lca binary is not built in this run (harness-absence rule)");
        return;
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let server = {
        let calls = calls.clone();
        LoopbackServer::start(move |_request: &LoopbackRequest| {
            let nth = calls.fetch_add(1, Ordering::SeqCst);
            let body = if nth == 0 {
                sse_tool_call("shell", &json!({"command": "cat big.txt"}))
            } else {
                sse_text("done")
            };
            LoopbackResponse::new(200, "text/event-stream", body)
        })
    };
    let world = World::new("reg738-volume");
    let mut big = String::with_capacity(1024 * 1024);
    for line in 0..16_384 {
        big.push_str(&format!(
            "output-line-{line:05}-abcdefghijklmnopqrstuvwxyz0123\n"
        ));
    }
    // Trim to exactly 1 MiB.
    big.truncate(1024 * 1024);
    if let Some(pos) = big.rfind('\n') {
        big.truncate(pos + 1);
    }
    std::fs::write(world.project.join("big.txt"), &big).expect("write big file");

    let mut client = Client::spawn(&world, &server, &["--yolo"]);
    client.initialize();
    let session_id = client.new_session(&world);
    let prompt = client.request(
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "print big"}]
        }),
    );
    let done = client.response(prompt);
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    let total: usize = client.seen_lines.iter().map(|line| line.len() + 1).sum();
    assert!(
        total < 3 * 1024 * 1024,
        "a 1 MB output must stay under 3 MB of messages; got {total} bytes"
    );
    let call_id = "call-1";
    let mut live_checked = 0;
    let mut completed_text = None;
    for record in &client.seen_values {
        if record.get("method") != Some(&json!("session/update")) {
            continue;
        }
        let update = &record["params"]["update"];
        if update["sessionUpdate"] != "tool_call_update" || update["toolCallId"] != json!(call_id) {
            continue;
        }
        if update["status"] == "in_progress" && update["content"].is_array() {
            let text = update_text(update);
            assert!(
                text.len() <= 16 * 1024 + 256,
                "a live update is bounded (first line included): {} bytes",
                text.len()
            );
            live_checked += 1;
        }
        if update["status"] == "completed" {
            completed_text = Some(update_text(update));
        }
    }
    assert!(live_checked >= 1, "at least one live update was sent");
    let completed_text = completed_text.expect("the final completed update");
    let log = find_log(&world.home.join(".lca/sessions")).expect("tool-result log");
    let text = std::fs::read_to_string(log).expect("read log");
    let result = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|value| value["t"] == json!("tool-result"))
        .find_map(|value| value["content"].as_str().map(str::to_string))
        .expect("a tool-result content");
    assert_eq!(
        completed_text, result,
        "the final update carries the same text as the logged result"
    );
    let (status, _) = client.finish();
    assert!(status.success(), "clean EOF exits 0");
}
