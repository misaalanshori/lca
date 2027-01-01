//! `lca acp`: the Agent Client Protocol stdio server (gh #1, `docs/acp.md`).
//!
//! The protocol is newline-delimited JSON-RPC 2.0 on stdin/stdout. Stdout
//! carries protocol messages only; diagnostics go to stderr. This module is a
//! transport over the embedding SDK (`lca-sdk`) rather than a reuse of the
//! headless or `--mode rpc` front-ends: the former prints the headless
//! envelope, the latter speaks LCA's own `type`-keyed command loop.

mod frame;
mod mapping;
mod permission;
mod turn_writer;
mod worker;

use lca_core::TurnOutcome;
use lca_tools::CancelFlag;
use serde_json::Value;
use std::io::{BufWriter, Read as _, Write as _};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub(crate) use lca_protocol::sync::lock;

use permission::PermissionBridge;
use worker::{SessionOptions, WorkerCmd};

/// The one ACP protocol version this server implements.
pub(crate) const PROTOCOL_VERSION: u64 = 1;

/// JSON-RPC standard error codes used by the ACP surface.
pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const INVALID_REQUEST: i64 = -32600;
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;
pub(crate) const INTERNAL_ERROR: i64 = -32603;
pub(crate) const RESOURCE_NOT_FOUND: i64 = -32002;

/// One JSON-RPC request error.
pub(crate) type RpcError = (i64, String);

/// One event on the protocol loop's single input queue: a stdin frame, a
/// worker turn completion, or EOF.
pub(crate) enum Event {
    /// A complete stdin line (or the reader's I/O/UTF-8 error).
    Line(frame::Line),
    /// End of stdin.
    Eof,
    /// A turn finished; the loop emits the idle update and prompt response.
    Done {
        /// Which session ended.
        session_id: String,
        /// The turn's outcome.
        outcome: TurnOutcome,
        /// The last surfaced error event, when any.
        error: Option<String>,
    },
}

/// The one stdout writer: complete compact JSON lines, flushed per line.
pub(crate) struct Out {
    writer: Mutex<BufWriter<Box<dyn std::io::Write + Send>>>,
}

impl Out {
    fn new() -> Arc<Out> {
        Arc::new(Out {
            writer: Mutex::new(BufWriter::new(Box::new(std::io::stdout()))),
        })
    }

    /// Write one complete protocol line.
    pub(crate) fn line(&self, line: String) {
        let mut out = lock(&self.writer);
        let _ = out.write_all(line.as_bytes());
        let _ = out.write_all(b"\n");
        let _ = out.flush();
    }
}

#[cfg(test)]
/// A writer the unit rows can read back, so a request line is asserted directly.
struct Capture(std::sync::Arc<Mutex<Vec<u8>>>);

#[cfg(test)]
impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        lock(&self.0).extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn capture_out() -> (Arc<Out>, std::sync::Arc<Mutex<Vec<u8>>>) {
    let bytes = std::sync::Arc::new(Mutex::new(Vec::new()));
    let out = Arc::new(Out {
        writer: Mutex::new(BufWriter::new(Box::new(Capture(bytes.clone())))),
    });
    (out, bytes)
}

/// Serialize one string as a JSON string literal (quoted and escaped).
pub(crate) fn json_str(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

fn json_value(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

/// `lca acp`: serve ACP over stdin/stdout until stdin closes.
///
/// Returns 0 on a clean EOF. Startup itself has no session; configuration and
/// provider failures surface as JSON-RPC errors on `session/new`.
pub fn acp(
    model_override: Option<&str>,
    yolo: bool,
    allow_host: &[String],
    flags: &crate::CliFlags,
) -> i32 {
    let options = Arc::new(SessionOptions {
        data_dir: crate::data_dir(),
        flags: flags.clone(),
        model_override: model_override.map(str::to_string),
        yolo,
        allow_host: allow_host.to_vec(),
    });
    let temp_owner = crate::paths::claim_acp_temp(&options.data_dir);
    let out = Out::new();
    let (events_tx, event_rx) = std::sync::mpsc::channel::<Event>();
    let worker = match worker::spawn(events_tx.clone(), out.clone()) {
        Ok(handle) => handle,
        Err(err) => {
            eprintln!("error: {err}");
            return crate::exit::INTERNAL;
        }
    };

    let reader_events = events_tx.clone();
    let reader = std::thread::Builder::new()
        .name("lca-acp-reader".to_string())
        .spawn(move || read_lines(reader_events));
    if let Err(err) = reader {
        eprintln!("error: cannot start the ACP reader thread: {err}");
        return crate::exit::INTERNAL;
    }
    drop(events_tx);

    let mut server = Server {
        options,
        worker_tx: worker.commands,
        out,
        sessions: Vec::new(),
    };

    while let Ok(event) = event_rx.recv() {
        match event {
            Event::Line(line) => server.on_line(line),
            Event::Eof => break,
            Event::Done {
                session_id,
                outcome,
                error,
            } => server.on_turn_done(&session_id, outcome, error),
        }
    }
    for state in &server.sessions {
        if let Some(active) = &state.active {
            active.cancel.cancel();
        }
        state.bridge.close();
    }
    drop(server);
    let _ = worker
        .finished
        .recv_timeout(std::time::Duration::from_secs(2));
    drop(temp_owner);
    crate::exit::OK
}

/// Read stdin byte chunks through the LF framer into the event queue.
fn read_lines(tx: std::sync::mpsc::Sender<Event>) {
    let mut stdin = std::io::stdin().lock();
    let mut framer = frame::Framer::new();
    let mut buf = [0u8; 8192];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) => {
                if let Some(last) = framer.finish() {
                    let _ = tx.send(Event::Line(last));
                }
                let _ = tx.send(Event::Eof);
                break;
            }
            Ok(read) => {
                for line in framer.push(&buf[..read]) {
                    if tx.send(Event::Line(line)).is_err() {
                        return;
                    }
                }
            }
            Err(err) => {
                let _ = tx.send(Event::Line(Err(format!("cannot read stdin: {err}"))));
                let _ = tx.send(Event::Eof);
                break;
            }
        }
    }
}

struct SessionState {
    id: String,
    bridge: Arc<PermissionBridge>,
    active: Option<ActiveTurn>,
}

struct ActiveTurn {
    request_id: Option<Value>,
    cancel: CancelFlag,
}

struct Server {
    options: Arc<SessionOptions>,
    worker_tx: std::sync::mpsc::Sender<WorkerCmd>,
    out: Arc<Out>,
    sessions: Vec<SessionState>,
}

impl Server {
    fn send(&self, line: String) {
        self.out.line(line);
    }

    fn send_error(&self, id: Value, code: i64, message: String) {
        self.send(error_response(id, code, message));
    }

    fn on_line(&mut self, line: frame::Line) {
        match line {
            Ok(text) => self.handle_text(&text),
            Err(err) => self.send_error(Value::Null, PARSE_ERROR, format!("parse error: {err}")),
        }
    }

    fn handle_text(&mut self, text: &str) {
        let value: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(err) => {
                self.send_error(Value::Null, PARSE_ERROR, format!("parse error: {err}"));
                return;
            }
        };
        let Some(object) = value.as_object() else {
            self.send_error(
                Value::Null,
                INVALID_REQUEST,
                "invalid request: expected a JSON-RPC object".to_string(),
            );
            return;
        };
        let id = object.get("id").cloned();
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            self.send_error(
                id.unwrap_or(Value::Null),
                INVALID_REQUEST,
                "invalid request: `jsonrpc` must be `2.0`".to_string(),
            );
            return;
        }
        if let Some(method) = object.get("method").and_then(Value::as_str) {
            let params = object.get("params").cloned().unwrap_or(Value::Null);
            let request_id = id.clone();
            match self.dispatch(method, &params, request_id.clone()) {
                Ok(Some(result)) => {
                    if let Some(id) = request_id {
                        self.send(success_response(id, result));
                    }
                }
                Ok(None) => {}
                Err((code, message)) => {
                    if let Some(id) = request_id {
                        self.send_error(id, code, message);
                    }
                }
            }
            return;
        }
        if object.contains_key("id") {
            self.handle_permission_response(&value);
            return;
        }
        self.send_error(
            Value::Null,
            INVALID_REQUEST,
            "invalid request: expected `method`".to_string(),
        );
    }

    fn handle_permission_response(&mut self, value: &Value) {
        let Some(object) = value.as_object() else {
            return;
        };
        let Some(id) = object.get("id").and_then(Value::as_str) else {
            // This server mints string permission ids; a numeric id cannot
            // match one, and a response gets no response of its own.
            return;
        };
        let owner = self
            .sessions
            .iter()
            .find(|state| state.bridge.has_pending(id))
            .map(|state| state.bridge.clone());
        match owner {
            Some(bridge) => {
                if let Err(reason) = bridge.answer(id, value) {
                    self.send_error(Value::String(id.to_string()), INVALID_PARAMS, reason);
                }
            }
            None => self.send_error(
                Value::String(id.to_string()),
                INVALID_PARAMS,
                format!("no pending permission request with id `{id}`"),
            ),
        }
    }

    fn dispatch(
        &mut self,
        method: &str,
        params: &Value,
        id: Option<Value>,
    ) -> Result<Option<String>, RpcError> {
        match method {
            "initialize" => initialize(params).map(Some),
            "session/new" => self.session_new(params),
            "session/resume" => self.session_resume(params),
            "session/list" => self.session_list(params),
            "session/prompt" => self.session_prompt(params, id),
            "session/cancel" => self.session_cancel(params),
            "auth/login" | "auth/logout" | "authenticate" | "logout" => Err((
                METHOD_NOT_FOUND,
                format!(
                    "method `{method}` is not supported: lca acp advertises no authMethods (a local subprocess launch is trusted)"
                ),
            )),
            _ => Err((METHOD_NOT_FOUND, format!("method not found: {method}"))),
        }
    }

    fn any_active(&self) -> bool {
        self.sessions.iter().any(|state| state.active.is_some())
    }

    fn session_new(&mut self, params: &Value) -> Result<Option<String>, RpcError> {
        let Some(params_object) = params.as_object() else {
            return Err(invalid_params(
                "session/new needs a params object with `cwd`",
            ));
        };
        let cwd = validated_cwd(params_object, "session/new")?;
        check_mcp_servers(params_object)?;
        check_additional_directories(params_object)?;
        if self.any_active() {
            return Err((
                INTERNAL_ERROR,
                "cannot create a session while a turn is running; send session/cancel first"
                    .to_string(),
            ));
        }
        let bridge = Arc::new(PermissionBridge::new(self.out.clone(), None));
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        self.worker_tx
            .send(WorkerCmd::New {
                cwd,
                options: self.options.clone(),
                bridge: bridge.clone(),
                reply: reply_tx,
            })
            .map_err(|_| (INTERNAL_ERROR, "the session worker is gone".to_string()))?;
        match reply_rx.recv_timeout(std::time::Duration::from_secs(120)) {
            Ok(Ok(id)) => {
                self.sessions.push(SessionState {
                    id: id.clone(),
                    bridge,
                    active: None,
                });
                Ok(Some(format!(r#"{{"sessionId":{}}}"#, json_str(&id))))
            }
            Ok(Err(message)) => Err((INTERNAL_ERROR, message)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err((
                INTERNAL_ERROR,
                "the session worker did not answer in time".to_string(),
            )),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err((
                INTERNAL_ERROR,
                "the session worker stopped before answering".to_string(),
            )),
        }
    }

    fn session_resume(&mut self, params: &Value) -> Result<Option<String>, RpcError> {
        let Some(params_object) = params.as_object() else {
            return Err(invalid_params(
                "session/resume needs a params object with `sessionId` and `cwd`",
            ));
        };
        let id = param_str(params_object, "sessionId", "session/resume")?.to_string();
        let cwd = validated_cwd(params_object, "session/resume")?;
        check_mcp_servers(params_object)?;
        check_additional_directories(params_object)?;
        if self.sessions.iter().any(|state| state.id == id) {
            return Err(invalid_params(format!(
                "session `{id}` is already open; send prompts to it or cancel it first"
            )));
        }
        if self.any_active() {
            return Err((
                INTERNAL_ERROR,
                "cannot resume a session while a turn is running; send session/cancel first"
                    .to_string(),
            ));
        }
        let bridge = Arc::new(PermissionBridge::new(self.out.clone(), Some(id.clone())));
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        self.worker_tx
            .send(WorkerCmd::Resume {
                id,
                cwd,
                options: self.options.clone(),
                bridge: bridge.clone(),
                reply: reply_tx,
            })
            .map_err(|_| (INTERNAL_ERROR, "the session worker is gone".to_string()))?;
        match reply_rx.recv_timeout(std::time::Duration::from_secs(120)) {
            Ok(Ok(resumed)) => {
                self.sessions.push(SessionState {
                    id: resumed,
                    bridge,
                    active: None,
                });
                Ok(Some("{}".to_string()))
            }
            Ok(Err(message)) => Err((RESOURCE_NOT_FOUND, message)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err((
                INTERNAL_ERROR,
                "the session worker did not answer in time".to_string(),
            )),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err((
                INTERNAL_ERROR,
                "the session worker stopped before answering".to_string(),
            )),
        }
    }

    fn session_list(&self, params: &Value) -> Result<Option<String>, RpcError> {
        let cwd = match params {
            Value::Null => None,
            Value::Object(object) => {
                match object.get("cursor") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(cursor)) if cursor.is_empty() => {}
                    Some(Value::String(_)) => {
                        return Err(invalid_params(
                            "session/list cursor pagination is not supported by lca acp yet",
                        ));
                    }
                    Some(_) => {
                        return Err(invalid_params("session/list `cursor` must be a string"));
                    }
                }
                match object.get("cwd") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(text)) => {
                        let path = PathBuf::from(text);
                        if !path.is_absolute() {
                            return Err(invalid_params(
                                "session/list `cwd` must be an absolute path",
                            ));
                        }
                        Some(path)
                    }
                    Some(_) => {
                        return Err(invalid_params("session/list `cwd` must be a string"));
                    }
                }
            }
            _ => {
                return Err(invalid_params("session/list params must be an object"));
            }
        };
        let store = lca_session::SessionStore::new(self.options.data_dir.clone());
        let mut sessions = String::from(r#"{"sessions":["#);
        let mut first = true;
        let mut push = |sessions: &mut String, id: &str, cwd: &str, title: &str| {
            if !first {
                sessions.push(',');
            }
            first = false;
            sessions.push_str(&format!(
                r#"{{"sessionId":{},"cwd":{},"title":{}}}"#,
                json_str(id),
                json_str(cwd),
                json_str(title)
            ));
        };
        if let Some(cwd) = cwd {
            let listed = store
                .list_sessions(&cwd)
                .map_err(|err| (INTERNAL_ERROR, format!("cannot list sessions: {err}")))?;
            let cwd_text = cwd.to_string_lossy().into_owned();
            for summary in listed {
                let title = summary.display_title();
                push(&mut sessions, &summary.id, &cwd_text, &title);
            }
        } else {
            let all = store
                .all_session_ids()
                .map_err(|err| (INTERNAL_ERROR, format!("cannot list sessions: {err}")))?;
            for (project_key_dir, id) in all {
                let Some(summary) = store.summary_in(&project_key_dir, &id) else {
                    continue;
                };
                let Ok(handle) = store.session_in(&project_key_dir, &id) else {
                    continue;
                };
                let Ok(meta) = store.meta(&handle) else {
                    continue;
                };
                let title = summary.display_title();
                push(&mut sessions, &summary.id, &meta.working_dir, &title);
            }
        }
        sessions.push_str("]}");
        Ok(Some(sessions))
    }

    fn session_prompt(
        &mut self,
        params: &Value,
        request_id: Option<Value>,
    ) -> Result<Option<String>, RpcError> {
        let Some(params_object) = params.as_object() else {
            return Err(invalid_params(
                "session/prompt needs a params object with `sessionId` and `prompt`",
            ));
        };
        let session_id = param_str(params_object, "sessionId", "session/prompt")?.to_string();
        let input = prompt_text(params_object.get("prompt"))?;
        let cancel = CancelFlag::new();
        {
            let Some(state) = self
                .sessions
                .iter_mut()
                .find(|state| state.id == session_id)
            else {
                return Err((
                    RESOURCE_NOT_FOUND,
                    format!("unknown session `{session_id}`"),
                ));
            };
            if state.active.is_some() {
                return Err((
                    INTERNAL_ERROR,
                    format!(
                        "session `{session_id}` already has a turn running; send session/cancel first"
                    ),
                ));
            }
            state.active = Some(ActiveTurn {
                request_id,
                cancel: cancel.clone(),
            });
            state.bridge.set_active_cancel(Some(cancel.clone()));
        }
        let update = format!(
            r#"{{"sessionUpdate":"user_message_chunk","content":{{"type":"text","text":{}}}}}"#,
            json_str(&input)
        );
        self.send(mapping::session_update(&session_id, update));
        if self
            .worker_tx
            .send(WorkerCmd::Prompt {
                session_id: session_id.clone(),
                input,
                cancel,
            })
            .is_err()
        {
            if let Some(state) = self
                .sessions
                .iter_mut()
                .find(|state| state.id == session_id)
            {
                state.active = None;
                state.bridge.set_active_cancel(None);
            }
            return Err((INTERNAL_ERROR, "the session worker is gone".to_string()));
        }
        Ok(None)
    }

    fn session_cancel(&mut self, params: &Value) -> Result<Option<String>, RpcError> {
        let Some(params_object) = params.as_object() else {
            return Err(invalid_params(
                "session/cancel needs a params object with `sessionId`",
            ));
        };
        let session_id = param_str(params_object, "sessionId", "session/cancel")?.to_string();
        let Some(state) = self
            .sessions
            .iter_mut()
            .find(|state| state.id == session_id)
        else {
            return Err((
                RESOURCE_NOT_FOUND,
                format!("unknown session `{session_id}`"),
            ));
        };
        if let Some(active) = &state.active {
            active.cancel.cancel();
            state.bridge.cancel_pending();
        }
        // An idle cancel is a harmless no-op: no update, no error.
        Ok(Some("{}".to_string()))
    }

    fn on_turn_done(&mut self, session_id: &str, outcome: TurnOutcome, error: Option<String>) {
        let Some(active) = self
            .sessions
            .iter_mut()
            .find(|state| state.id == session_id)
            .and_then(|state| {
                let active = state.active.take()?;
                state.bridge.set_active_cancel(None);
                Some(active)
            })
        else {
            return;
        };
        let stop = mapping::stop_reason(&outcome);
        let error = error.or_else(|| outcome.error.clone());
        let mut idle = format!(
            r#"{{"sessionUpdate":"state_update","state":"idle","stopReason":{}}}"#,
            json_str(stop)
        );
        if let Some(message) = error {
            idle.pop();
            idle.push_str(r#","_meta":{"error":"#);
            idle.push_str(&json_str(&message));
            idle.push('}');
            idle.push('}');
        }
        self.send(mapping::session_update(session_id, idle));
        if let Some(id) = active.request_id {
            let result = format!(r#"{{"stopReason":{}}}"#, json_str(stop));
            self.send(success_response(id, result));
        }
    }
}

/// Build a JSON-RPC error for invalid params.
fn invalid_params(message: impl Into<String>) -> RpcError {
    (INVALID_PARAMS, message.into())
}

fn param_str<'a>(
    object: &'a serde_json::Map<String, Value>,
    key: &str,
    what: &str,
) -> Result<&'a str, RpcError> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| invalid_params(format!("{what} needs a non-empty string `{key}`")))
}

fn validated_cwd(
    object: &serde_json::Map<String, Value>,
    method: &str,
) -> Result<PathBuf, RpcError> {
    let cwd = param_str(object, "cwd", method)?;
    let path = PathBuf::from(cwd);
    if !path.is_absolute() {
        return Err(invalid_params(format!(
            "{method}: `cwd` must be an absolute path"
        )));
    }
    if !path.is_dir() {
        return Err(invalid_params(format!(
            "{method}: cwd is not a directory: {}",
            path.display()
        )));
    }
    Ok(path)
}

fn check_mcp_servers(object: &serde_json::Map<String, Value>) -> Result<(), RpcError> {
    match object.get("mcpServers") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(servers)) if servers.is_empty() => Ok(()),
        Some(Value::Array(servers)) => Err(invalid_params(format!(
            "mcpServers are not supported by lca acp yet ({} given); configure MCP with `lca mcp` instead",
            servers.len()
        ))),
        Some(_) => Err(invalid_params("`mcpServers` must be an array")),
    }
}

fn check_additional_directories(object: &serde_json::Map<String, Value>) -> Result<(), RpcError> {
    match object.get("additionalDirectories") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(dirs)) if dirs.is_empty() => Ok(()),
        Some(Value::Array(_)) => Err(invalid_params(
            "additionalDirectories are not supported by lca acp yet",
        )),
        Some(_) => Err(invalid_params("`additionalDirectories` must be an array")),
    }
}

fn prompt_text(prompt: Option<&Value>) -> Result<String, RpcError> {
    let Some(Value::Array(blocks)) = prompt else {
        return Err(invalid_params(
            "session/prompt needs a `prompt` array of content blocks",
        ));
    };
    let mut texts = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let Some(block) = block.as_object() else {
            return Err(invalid_params(format!(
                "prompt block {index} must be an object"
            )));
        };
        let Some(kind) = block.get("type").and_then(Value::as_str) else {
            return Err(invalid_params(format!(
                "prompt block {index} needs a `type`"
            )));
        };
        match kind {
            "text" => {
                let Some(text) = block.get("text").and_then(Value::as_str) else {
                    return Err(invalid_params(format!(
                        "prompt text block {index} needs `text`"
                    )));
                };
                texts.push(text.to_string());
            }
            "resource_link" => {
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("resource");
                let uri = block.get("uri").and_then(Value::as_str).ok_or_else(|| {
                    invalid_params(format!("prompt resource_link block {index} needs `uri`"))
                })?;
                texts.push(format!("[{name}]({uri})"));
            }
            other => {
                return Err(invalid_params(format!(
                    "prompt content block `{other}` is not supported by lca acp v1; send text blocks"
                )));
            }
        }
    }
    if texts.is_empty() || texts.iter().all(|text| text.trim().is_empty()) {
        return Err(invalid_params(
            "prompt must contain at least one non-empty text block",
        ));
    }
    Ok(texts.join("\n\n"))
}

/// `initialize`: negotiate protocol version 1 and advertise capabilities.
fn initialize(params: &Value) -> Result<String, RpcError> {
    let Some(params_object) = params.as_object() else {
        return Err(invalid_params(
            "initialize needs a params object with protocolVersion",
        ));
    };
    let Some(version) = params_object.get("protocolVersion").and_then(Value::as_u64) else {
        return Err(invalid_params(
            "initialize needs an integer protocolVersion",
        ));
    };
    if version != PROTOCOL_VERSION {
        return Err(invalid_params(format!(
            "unsupported protocol version {version}; lca acp implements protocolVersion {PROTOCOL_VERSION}"
        )));
    }
    Ok(format!(
        r#"{{"protocolVersion":{},"agentCapabilities":{{"loadSession":false,"promptCapabilities":{{"image":false,"audio":false,"embeddedContext":false}},"mcpCapabilities":{{"http":false,"sse":false}},"sessionCapabilities":{{"list":{{}},"resume":{{}}}},"auth":{{}}}},"agentInfo":{{"name":"lca","title":"LCA","version":{}}},"authMethods":[]}}"#,
        PROTOCOL_VERSION,
        json_str(env!("CARGO_PKG_VERSION"))
    ))
}

/// A JSON-RPC success envelope.
pub(crate) fn success_response(id: Value, result: String) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{},"result":{}}}"#,
        json_value(&id),
        result
    )
}

/// A JSON-RPC error envelope.
pub(crate) fn error_response(id: Value, code: i64, message: String) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{},"error":{{"code":{},"message":{}}}}}"#,
        json_value(&id),
        code,
        json_str(&message)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn initialize_value(params: &Value) -> Result<Value, RpcError> {
        initialize(params).map(|text| serde_json::from_str(&text).expect("initialize JSON"))
    }

    // Verifies: #1 (ACP initialize) - protocolVersion 1 is echoed with the
    // documented capability object, agentInfo reports lca, and no auth
    // methods are advertised.
    #[test]
    fn initialize_echoes_version_1_and_advertises_no_auth() {
        let result = initialize_value(&json!({"protocolVersion": 1, "clientCapabilities": {}}))
            .expect("initialize succeeds");
        assert_eq!(result["protocolVersion"], 1);
        assert_eq!(result["agentInfo"]["name"], "lca");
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
    }

    // Verifies: #1 (ACP initialize) - an unknown major version is refused
    // with Invalid params naming both the requested version and the supported
    // one, and a missing/non-integer version is refused rather than guessed.
    #[test]
    fn initialize_refuses_unknown_majors_and_bad_shapes() {
        let (code, message) =
            initialize(&json!({"protocolVersion": 2})).expect_err("version 2 is refused");
        assert_eq!(code, INVALID_PARAMS);
        assert!(message.contains("2") && message.contains("1"), "{message}");
        let (code, _) = initialize(&json!({})).expect_err("missing version");
        assert_eq!(code, INVALID_PARAMS);
    }

    // Verifies: #1 (ACP errors) - malformed prompt content blocks are refused
    // by name, and session params validate cwd and refused fields by name.
    #[test]
    fn prompt_and_list_params_are_validated_by_name() {
        let (code, message) =
            prompt_text(Some(&json!([{"type": "image"}]))).expect_err("image block refused");
        assert_eq!(code, INVALID_PARAMS);
        assert!(message.contains("image"), "{message}");
        let (code, _) = prompt_text(Some(&json!("not an array"))).expect_err("shape");
        assert_eq!(code, INVALID_PARAMS);

        let mut object = serde_json::Map::new();
        object.insert("cwd".to_string(), json!("relative/path"));
        let (code, message) =
            validated_cwd(&object, "session/list").expect_err("relative cwd refused");
        assert_eq!(code, INVALID_PARAMS);
        assert!(message.contains("absolute"), "{message}");

        object.insert("mcpServers".to_string(), json!([{"name": "x"}]));
        let (code, message) = check_mcp_servers(&object).expect_err("mcp refused by name");
        assert_eq!(code, INVALID_PARAMS);
        assert!(message.contains("mcpServers"), "{message}");
    }
}
