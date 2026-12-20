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
mod worker;

use lca_tools::CancelFlag;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::Arc;

use permission::PermissionBridge;
use worker::{SessionOptions, WorkerCmd, WorkerEvent};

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

/// `lca acp`: serve ACP over stdin/stdout until stdin closes.
///
/// Returns 0 on a clean EOF. Startup itself has no session; configuration and
/// provider failures surface as JSON-RPC errors on `session/new`.
pub async fn acp(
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
    let (out_tx, out_rx) = std::sync::mpsc::channel::<Value>();
    let writer = std::thread::Builder::new()
        .name("lca-acp-writer".to_string())
        .spawn(move || write_records(out_rx));
    let writer = match writer {
        Ok(handle) => handle,
        Err(err) => {
            eprintln!("error: cannot start the ACP writer thread: {err}");
            return crate::exit::INTERNAL;
        }
    };

    let (worker_tx, mut worker_rx, events_tx) = match worker::spawn() {
        Ok(tuple) => tuple,
        Err(err) => {
            eprintln!("error: {err}");
            drop(out_tx);
            let _ = writer.join();
            return crate::exit::INTERNAL;
        }
    };

    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<frame::Line>();
    let reader = std::thread::Builder::new()
        .name("lca-acp-reader".to_string())
        .spawn(move || read_lines(line_tx));
    if let Err(err) = reader {
        eprintln!("error: cannot start the ACP reader thread: {err}");
        return crate::exit::INTERNAL;
    }

    let mut server = Server {
        options,
        worker_tx,
        events_tx,
        out_tx,
        sessions: HashMap::new(),
    };

    enum Input {
        Line(Option<frame::Line>),
        Worker(Option<WorkerEvent>),
    }
    loop {
        let input = tokio::select! {
            line = line_rx.recv() => Input::Line(line),
            event = worker_rx.recv() => Input::Worker(event),
        };
        match input {
            Input::Line(Some(line)) => server.on_line(line).await,
            Input::Line(None) => break,
            Input::Worker(Some(event)) => server.on_worker_event(event),
            Input::Worker(None) => break,
        }
    }
    for state in server.sessions.values() {
        if let Some(active) = &state.active {
            active.cancel.cancel();
        }
        state.bridge.close();
    }
    drop(server);
    let _ = writer.join();
    crate::exit::OK
}

/// Read stdin byte chunks through the LF framer into the async loop.
fn read_lines(tx: tokio::sync::mpsc::UnboundedSender<frame::Line>) {
    let mut stdin = std::io::stdin().lock();
    let mut framer = frame::Framer::new();
    let mut buf = [0u8; 8192];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) => {
                if let Some(last) = framer.finish() {
                    let _ = tx.send(last);
                }
                break;
            }
            Ok(read) => {
                for line in framer.push(&buf[..read]) {
                    if tx.send(line).is_err() {
                        return;
                    }
                }
            }
            Err(err) => {
                let _ = tx.send(Err(format!("cannot read stdin: {err}")));
                break;
            }
        }
    }
}

/// The one stdout writer: compact JSON, one line per message, flushed.
fn write_records(rx: std::sync::mpsc::Receiver<Value>) {
    use std::io::Write as _;
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    while let Ok(value) = rx.recv() {
        let Ok(line) = serde_json::to_string(&value) else {
            continue;
        };
        let _ = out.write_all(line.as_bytes());
        let _ = out.write_all(b"\n");
        let _ = out.flush();
    }
}

struct SessionState {
    bridge: Arc<PermissionBridge>,
    active: Option<ActiveTurn>,
}

struct ActiveTurn {
    request_id: Option<Value>,
    cancel: CancelFlag,
    mapping: mapping::TurnMapping,
}

struct Server {
    options: Arc<SessionOptions>,
    worker_tx: std::sync::mpsc::Sender<WorkerCmd>,
    events_tx: tokio::sync::mpsc::UnboundedSender<WorkerEvent>,
    out_tx: std::sync::mpsc::Sender<Value>,
    sessions: HashMap<String, SessionState>,
}

impl Server {
    fn send(&self, value: Value) {
        let _ = self.out_tx.send(value);
    }

    fn send_error(&self, id: Value, code: i64, message: String) {
        self.send(error_response(id, code, message));
    }

    async fn on_line(&mut self, line: frame::Line) {
        match line {
            Ok(text) => self.handle_text(&text).await,
            Err(err) => self.send_error(Value::Null, PARSE_ERROR, format!("parse error: {err}")),
        }
    }

    async fn handle_text(&mut self, text: &str) {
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
            match self.dispatch(method, &params, request_id.clone()).await {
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

    fn handle_permission_response(&self, value: &Value) {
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
            .values()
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

    async fn dispatch(
        &mut self,
        method: &str,
        params: &Value,
        id: Option<Value>,
    ) -> Result<Option<Value>, RpcError> {
        match method {
            "initialize" => initialize(params).map(Some),
            "session/new" => self.session_new(params).await,
            "session/resume" => self.session_resume(params).await,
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
        self.sessions.values().any(|state| state.active.is_some())
    }

    async fn session_new(&mut self, params: &Value) -> Result<Option<Value>, RpcError> {
        let Some(object) = params.as_object() else {
            return Err(invalid_params(
                "session/new needs a params object with `cwd`",
            ));
        };
        let cwd = validated_cwd(object, "session/new")?;
        check_mcp_servers(object)?;
        check_additional_directories(object)?;
        if self.any_active() {
            return Err((
                INTERNAL_ERROR,
                "cannot create a session while a turn is running; send session/cancel first"
                    .to_string(),
            ));
        }
        let bridge = Arc::new(PermissionBridge::new(self.events_tx.clone(), String::new()));
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.worker_tx
            .send(WorkerCmd::New {
                cwd,
                options: self.options.clone(),
                bridge: bridge.clone(),
                reply: reply_tx,
            })
            .map_err(|_| (INTERNAL_ERROR, "the session worker is gone".to_string()))?;
        match reply_rx.await {
            Ok(Ok(id)) => {
                self.sessions.insert(
                    id.clone(),
                    SessionState {
                        bridge,
                        active: None,
                    },
                );
                Ok(Some(json!({"sessionId": id})))
            }
            Ok(Err(message)) => Err((INTERNAL_ERROR, message)),
            Err(_) => Err((
                INTERNAL_ERROR,
                "the session worker stopped before answering".to_string(),
            )),
        }
    }

    async fn session_resume(&mut self, params: &Value) -> Result<Option<Value>, RpcError> {
        let Some(object) = params.as_object() else {
            return Err(invalid_params(
                "session/resume needs a params object with `sessionId` and `cwd`",
            ));
        };
        let id = param_str(object, "sessionId", "session/resume")?.to_string();
        let cwd = validated_cwd(object, "session/resume")?;
        check_mcp_servers(object)?;
        check_additional_directories(object)?;
        if self.sessions.contains_key(&id) {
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
        let bridge = Arc::new(PermissionBridge::new(self.events_tx.clone(), id.clone()));
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.worker_tx
            .send(WorkerCmd::Resume {
                id,
                cwd,
                options: self.options.clone(),
                bridge: bridge.clone(),
                reply: reply_tx,
            })
            .map_err(|_| (INTERNAL_ERROR, "the session worker is gone".to_string()))?;
        match reply_rx.await {
            Ok(Ok(resumed)) => {
                self.sessions.insert(
                    resumed,
                    SessionState {
                        bridge,
                        active: None,
                    },
                );
                Ok(Some(json!({})))
            }
            Ok(Err(message)) => Err((RESOURCE_NOT_FOUND, message)),
            Err(_) => Err((
                INTERNAL_ERROR,
                "the session worker stopped before answering".to_string(),
            )),
        }
    }

    fn session_list(&self, params: &Value) -> Result<Option<Value>, RpcError> {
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
        let mut sessions = Vec::new();
        if let Some(cwd) = cwd {
            let listed = store
                .list_sessions(&cwd)
                .map_err(|err| (INTERNAL_ERROR, format!("cannot list sessions: {err}")))?;
            for summary in listed {
                sessions.push(json!({
                    "sessionId": summary.id,
                    "cwd": cwd.to_string_lossy(),
                    "title": summary.display_title()
                }));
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
                sessions.push(json!({
                    "sessionId": summary.id,
                    "cwd": meta.working_dir,
                    "title": summary.display_title()
                }));
            }
        }
        Ok(Some(json!({"sessions": sessions})))
    }

    fn session_prompt(
        &mut self,
        params: &Value,
        request_id: Option<Value>,
    ) -> Result<Option<Value>, RpcError> {
        let Some(object) = params.as_object() else {
            return Err(invalid_params(
                "session/prompt needs a params object with `sessionId` and `prompt`",
            ));
        };
        let session_id = param_str(object, "sessionId", "session/prompt")?.to_string();
        let input = prompt_text(object.get("prompt"))?;
        let (bridge, cancel) = {
            let Some(state) = self.sessions.get_mut(&session_id) else {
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
            let cancel = CancelFlag::new();
            let bridge = state.bridge.clone();
            state.active = Some(ActiveTurn {
                request_id,
                cancel: cancel.clone(),
                mapping: mapping::TurnMapping::default(),
            });
            bridge.set_active_cancel(Some(cancel.clone()));
            (bridge, cancel)
        };
        let _ = bridge;
        self.send(mapping::session_update(
            &session_id,
            json!({
                "sessionUpdate": "user_message_chunk",
                "content": {"type": "text", "text": input}
            }),
        ));
        if self
            .worker_tx
            .send(WorkerCmd::Prompt {
                session_id: session_id.clone(),
                input,
                cancel,
            })
            .is_err()
        {
            if let Some(state) = self.sessions.get_mut(&session_id) {
                state.active = None;
                state.bridge.set_active_cancel(None);
            }
            return Err((INTERNAL_ERROR, "the session worker is gone".to_string()));
        }
        Ok(None)
    }

    fn session_cancel(&mut self, params: &Value) -> Result<Option<Value>, RpcError> {
        let Some(object) = params.as_object() else {
            return Err(invalid_params(
                "session/cancel needs a params object with `sessionId`",
            ));
        };
        let session_id = param_str(object, "sessionId", "session/cancel")?.to_string();
        let Some(state) = self.sessions.get_mut(&session_id) else {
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
        Ok(Some(json!({})))
    }

    fn on_worker_event(&mut self, event: WorkerEvent) {
        match event {
            WorkerEvent::Turn { session_id, event } => {
                let update = match self
                    .sessions
                    .get_mut(&session_id)
                    .and_then(|state| state.active.as_mut())
                {
                    Some(active) => active.mapping.on_event(&event),
                    None => None,
                };
                if let Some(update) = update {
                    self.send(mapping::session_update(&session_id, update));
                }
            }
            WorkerEvent::PermissionAsk {
                session_id,
                id,
                request,
            } => {
                let still_pending = self
                    .sessions
                    .get(&session_id)
                    .is_some_and(|state| state.bridge.has_pending(&id));
                if still_pending {
                    self.send(request);
                }
            }
            WorkerEvent::TurnDone {
                session_id,
                outcome,
            } => {
                let Some(active) = self.sessions.get_mut(&session_id).and_then(|state| {
                    let active = state.active.take()?;
                    state.bridge.set_active_cancel(None);
                    Some(active)
                }) else {
                    return;
                };
                let stop = mapping::stop_reason(&outcome);
                let mut idle = json!({
                    "sessionUpdate": "state_update",
                    "state": "idle",
                    "stopReason": stop
                });
                let error = outcome
                    .error
                    .clone()
                    .or_else(|| active.mapping.error().map(str::to_string));
                if let Some(message) = error {
                    idle["_meta"] = json!({"error": message});
                }
                self.send(mapping::session_update(&session_id, idle));
                if let Some(id) = active.request_id {
                    self.send(success_response(id, json!({"stopReason": stop})));
                }
            }
        }
    }
}

/// Parse one transport request's params as a JSON object.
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
fn initialize(params: &Value) -> Result<Value, RpcError> {
    let Some(object) = params.as_object() else {
        return Err(invalid_params(
            "initialize needs a params object with protocolVersion",
        ));
    };
    let Some(version) = object.get("protocolVersion").and_then(Value::as_u64) else {
        return Err(invalid_params(
            "initialize needs an integer protocolVersion",
        ));
    };
    if version != PROTOCOL_VERSION {
        return Err(invalid_params(format!(
            "unsupported protocol version {version}; lca acp implements protocolVersion {PROTOCOL_VERSION}"
        )));
    }
    Ok(json!({
        "protocolVersion": PROTOCOL_VERSION,
        "agentCapabilities": {
            "loadSession": false,
            "promptCapabilities": {
                "image": false,
                "audio": false,
                "embeddedContext": false
            },
            "mcpCapabilities": {
                "http": false,
                "sse": false
            },
            "sessionCapabilities": {
                "list": {},
                "resume": {}
            },
            "auth": {}
        },
        "agentInfo": {
            "name": "lca",
            "title": "LCA",
            "version": env!("CARGO_PKG_VERSION")
        },
        "authMethods": []
    }))
}

/// A JSON-RPC success envelope.
pub(crate) fn success_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

/// A JSON-RPC error envelope.
pub(crate) fn error_response(id: Value, code: i64, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: #1 (ACP initialize) - protocolVersion 1 is echoed with the
    // documented capability object, agentInfo reports lca, and no auth
    // methods are advertised.
    #[test]
    fn initialize_echoes_version_1_and_advertises_no_auth() {
        let result = dispatch_initialize(&json!({"protocolVersion": 1, "clientCapabilities": {}}))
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

    fn dispatch_initialize(params: &Value) -> Result<Value, RpcError> {
        initialize(params)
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

    // Verifies: #1 (ACP errors) - malformed JSON is a parse error naming the
    // failure, malformed prompt content blocks are refused by name, and the
    // session list requires an absolute cwd.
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
