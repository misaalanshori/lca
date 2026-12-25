//! The JS-callable host bridge for the dynamic `.js` loader: every bridge call
//! carries one JSON payload and answers one JSON envelope (`{ok, value}` or
//! `{ok, error}`). Capability refusals cross as named error strings from the
//! host's own imports, never swallowed.

use serde_json::{Value, json};

use super::tool::host_ops;

fn value(v: Value) -> String {
    json!({ "ok": true, "value": v }).to_string()
}

fn error(message: impl AsRef<str>) -> String {
    json!({ "ok": false, "error": message.as_ref() }).to_string()
}

fn parse(payload: &str) -> Result<Value, String> {
    serde_json::from_str(payload).map_err(|err| format!("invalid bridge payload: {err}"))
}

fn string_field(payload: &Value, key: &str) -> String {
    payload
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn optional_string(payload: &Value, key: &str) -> Option<String> {
    payload.get(key).and_then(Value::as_str).map(str::to_string)
}

/// One bridge operation from the JS prelude.
pub(crate) fn bridge_op(op: &str, payload: &str) -> String {
    let payload = match parse(payload) {
        Ok(payload) => payload,
        Err(err) => return error(err),
    };
    match op {
        "ui_confirm" => {
            let title = string_field(&payload, "title");
            let message = string_field(&payload, "message");
            match host_ops::host_ui_confirm(&title, &message) {
                Ok(answer) => value(Value::Bool(answer)),
                Err(err) => error(err),
            }
        }
        "ui_select" => {
            let title = string_field(&payload, "title");
            let options: Vec<String> = payload
                .get("options")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            match host_ops::host_ui_select(&title, &options) {
                Ok(answer) => value(answer.map_or(Value::Null, Value::String)),
                Err(err) => error(err),
            }
        }
        "ui_input" => {
            let label = string_field(&payload, "label");
            let placeholder = optional_string(&payload, "placeholder");
            match host_ops::host_ui_input(&label, placeholder.as_deref()) {
                Ok(answer) => value(answer.map_or(Value::Null, Value::String)),
                Err(err) => error(err),
            }
        }
        "ui_editor" => {
            let title = string_field(&payload, "title");
            let prefill = optional_string(&payload, "prefill");
            match host_ops::host_ui_editor(&title, prefill.as_deref()) {
                Ok(answer) => value(answer.map_or(Value::Null, Value::String)),
                Err(err) => error(err),
            }
        }
        "ui_notify" => {
            let message = string_field(&payload, "message");
            let level = payload
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("info");
            host_ops::host_ui_notify(&message, level);
            value(Value::Null)
        }
        "log" => {
            let level = payload
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("info");
            let message = string_field(&payload, "message");
            host_ops::host_log(level, &message);
            value(Value::Null)
        }
        "notice" => {
            let key = string_field(&payload, "key");
            let message = string_field(&payload, "message");
            host_ops::host_notify_once(&key, &message);
            value(Value::Null)
        }
        "fs_read" => {
            let scope = string_field(&payload, "scope");
            let path = string_field(&payload, "path");
            match host_ops::host_fs_read(&scope, &path) {
                Ok(Some(bytes)) => {
                    value(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
                }
                Ok(None) => value(Value::Null),
                Err(err) => error(format!("fs.read({scope}, {path}): {err}")),
            }
        }
        "fs_write" => {
            let scope = string_field(&payload, "scope");
            let path = string_field(&payload, "path");
            let text = string_field(&payload, "text");
            match host_ops::host_fs_write(&scope, &path, text.as_bytes()) {
                Ok(()) => value(Value::Null),
                Err(err) => error(format!("fs.write({scope}, {path}): {err}")),
            }
        }
        "fs_delete" => {
            let scope = string_field(&payload, "scope");
            let path = string_field(&payload, "path");
            match host_ops::host_fs_delete(&scope, &path) {
                Ok(()) => value(Value::Null),
                Err(err) => error(format!("fs.delete({scope}, {path}): {err}")),
            }
        }
        "fs_list" => {
            let scope = string_field(&payload, "scope");
            let path = string_field(&payload, "path");
            match host_ops::host_fs_list(&scope, &path) {
                Ok(entries) => value(json!(entries)),
                Err(err) => error(format!("fs.list({scope}, {path}): {err}")),
            }
        }
        "fs_stat" => {
            let scope = string_field(&payload, "scope");
            let path = string_field(&payload, "path");
            match host_ops::host_fs_stat(&scope, &path) {
                Ok(Some((is_dir, len))) => value(json!({ "isDir": is_dir, "len": len })),
                Ok(None) => value(Value::Null),
                Err(err) => error(format!("fs.stat({scope}, {path}): {err}")),
            }
        }
        "net_get" => {
            let url = string_field(&payload, "url");
            let headers: Vec<(String, String)> = payload
                .get("headers")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|pair| {
                            let pair = pair.as_array()?;
                            Some((
                                pair.first()?.as_str()?.to_string(),
                                pair.get(1)?.as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            match host_ops::host_net_get(&url, &headers) {
                Ok((status, body)) => value(json!({
                    "status": status,
                    "body": String::from_utf8_lossy(&body),
                })),
                Err(err) => error(format!("net.get({url}): {err}")),
            }
        }
        other => error(format!("unknown bridge operation `{other}`")),
    }
}
