//! `lca acp`: the Agent Client Protocol stdio server (gh #1, `docs/acp.md`).
//!
//! The protocol is newline-delimited JSON-RPC 2.0 on stdin/stdout. Stdout
//! carries protocol messages only; diagnostics go to stderr. This module is a
//! transport over the embedding SDK (`lca-sdk`) rather than a reuse of the
//! headless or `--mode rpc` front-ends: the former prints the headless
//! envelope, the latter speaks LCA's own `type`-keyed command loop.

mod frame;

use serde_json::{Value, json};
use std::io::Read as _;

/// The one ACP protocol version this server implements.
pub(crate) const PROTOCOL_VERSION: u64 = 1;

/// JSON-RPC standard error codes used by the ACP surface.
pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const INVALID_REQUEST: i64 = -32600;
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;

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
    // Wired into session/new in the session phase; kept in the signature so
    // the dispatch contract is fixed now.
    let _ = (model_override, yolo, allow_host, flags);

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

    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<frame::Line>();
    let reader = std::thread::Builder::new()
        .name("lca-acp-reader".to_string())
        .spawn(move || read_lines(line_tx));
    if let Err(err) = reader {
        eprintln!("error: cannot start the ACP reader thread: {err}");
        return crate::exit::INTERNAL;
    }

    while let Some(line) = line_rx.recv().await {
        let response = match line {
            Ok(text) => handle_line(&text),
            Err(err) => Some(error_response(
                Value::Null,
                PARSE_ERROR,
                format!("parse error: {err}"),
            )),
        };
        if let Some(response) = response
            && out_tx.send(response).is_err()
        {
            break;
        }
    }
    drop(out_tx);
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

/// Parse one transport line and answer it if it was a request.
fn handle_line(text: &str) -> Option<Value> {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(err) => {
            return Some(error_response(
                Value::Null,
                PARSE_ERROR,
                format!("parse error: {err}"),
            ));
        }
    };
    let Some(object) = value.as_object() else {
        return Some(error_response(
            Value::Null,
            INVALID_REQUEST,
            "invalid request: expected a JSON-RPC object".to_string(),
        ));
    };
    let id = object.get("id").cloned();
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error_response(
            id.unwrap_or(Value::Null),
            INVALID_REQUEST,
            "invalid request: `jsonrpc` must be `2.0`".to_string(),
        ));
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        // A response to a server request has no method. Nothing is pending
        // before sessions exist; ignore it rather than answering a response.
        return None;
    };
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    let result = dispatch(method, &params);
    // A JSON-RPC notification never gets a response, even on an error.
    id.map(|id| match result {
        Ok(result) => success_response(id, result),
        Err((code, message)) => error_response(id, code, message),
    })
}

/// Dispatch one ACP method. Notifications call this too and ignore the error.
fn dispatch(method: &str, params: &Value) -> Result<Value, RpcError> {
    match method {
        "initialize" => initialize(params),
        "auth/login" | "auth/logout" | "authenticate" | "logout" => Err((
            METHOD_NOT_FOUND,
            format!(
                "method `{method}` is not supported: lca acp advertises no authMethods (a local subprocess launch is trusted)"
            ),
        )),
        _ => Err((METHOD_NOT_FOUND, format!("method not found: {method}"))),
    }
}

/// `initialize`: negotiate protocol version 1 and advertise capabilities.
fn initialize(params: &Value) -> Result<Value, RpcError> {
    let Some(object) = params.as_object() else {
        return Err((
            INVALID_PARAMS,
            "initialize needs a params object with protocolVersion".to_string(),
        ));
    };
    let Some(version) = object.get("protocolVersion").and_then(Value::as_u64) else {
        return Err((
            INVALID_PARAMS,
            "initialize needs an integer protocolVersion".to_string(),
        ));
    };
    if version != PROTOCOL_VERSION {
        return Err((
            INVALID_PARAMS,
            format!(
                "unsupported protocol version {version}; lca acp implements protocolVersion {PROTOCOL_VERSION}"
            ),
        ));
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
        let result = dispatch(
            "initialize",
            &json!({"protocolVersion": 1, "clientCapabilities": {}}),
        )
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
        let (code, message) = dispatch("initialize", &json!({"protocolVersion": 2}))
            .expect_err("version 2 is refused");
        assert_eq!(code, INVALID_PARAMS);
        assert!(message.contains("2") && message.contains("1"), "{message}");
        let (code, _) = dispatch("initialize", &json!({})).expect_err("missing version");
        assert_eq!(code, INVALID_PARAMS);
    }

    // Verifies: #1 (ACP errors) - auth methods are refused by name, unknown
    // methods say method not found, and malformed JSON is a parse error whose
    // message names the failure. A notification form gets no response.
    #[test]
    fn auth_unknown_methods_and_invalid_json_answer_json_rpc_errors() {
        for method in ["auth/login", "auth/logout", "authenticate", "logout"] {
            let (code, message) = dispatch(method, &json!({})).expect_err("auth refused");
            assert_eq!(code, METHOD_NOT_FOUND);
            assert!(
                message.contains(method),
                "the refusal names {method}: {message}"
            );
        }
        let (code, message) = dispatch("no/such", &json!({})).expect_err("unknown");
        assert_eq!(code, METHOD_NOT_FOUND);
        assert!(message.contains("no/such"), "{message}");

        let response = handle_line("{not json").expect("a request gets an error");
        assert_eq!(response["error"]["code"], PARSE_ERROR);
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("parse error")),
            "the parse error names the failure: {response}"
        );
        assert!(
            handle_line(r#"{"jsonrpc":"2.0","method":"session/cancel","params":{}}"#).is_none(),
            "notifications get no response"
        );
    }
}
