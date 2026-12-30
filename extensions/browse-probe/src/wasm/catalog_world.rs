//! The `tool-catalog` world's half of the browse probe: one `probe` tool whose
//! mode selects which browse calls to exercise and reports what came back.

wit_bindgen::generate!({
    path: "../../wit",
    world: "tool-catalog",
    export_macro_name: "export_browse_probe_catalog",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/process@0.7.0": generate,
        "lca:host/pty@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/tools@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
    },
});

use exports::lca::ext::catalog::{Guest as CatalogGuest, ToolSpec};
use exports::lca::ext::catalog_run::{Guest as RunGuest, ToolResult as WasmResult};
use lca::ext::types::{ToolCall, ToolStatus};

use super::browse_world::lca::host::browse::{self, Error as BrowseError, Request};

fn error_line(error: BrowseError) -> String {
    match error {
        BrowseError::NotGranted(detail) => format!("not-granted: {detail}"),
        BrowseError::Permission(detail) => format!("permission: {detail}"),
        BrowseError::Invalid(detail) => format!("invalid: {detail}"),
        BrowseError::Dns(detail) => format!("dns: {detail}"),
        BrowseError::Tls(detail) => format!("tls: {detail}"),
        BrowseError::Timeout(detail) => format!("timeout: {detail}"),
        BrowseError::Limit(detail) => format!("limit: {detail}"),
        BrowseError::Io(detail) => format!("io: {detail}"),
        BrowseError::Cancelled => "cancelled".to_string(),
    }
}

fn get_request(url: &str, timeout_ms: u64) -> Request {
    Request {
        method: "GET".to_string(),
        url: url.to_string(),
        headers: Vec::new(),
        body: None,
        timeout_ms,
        max_body_bytes: 1024 * 1024,
    }
}

fn probe(arguments: &str) -> String {
    let value: serde_json::Value =
        serde_json::from_str(arguments).unwrap_or(serde_json::Value::Null);
    let mode = value.get("mode").and_then(|v| v.as_str()).unwrap_or("info");
    let url = value.get("url").and_then(|v| v.as_str()).unwrap_or("");
    match mode {
        "info" => "browse-probe: ready".to_string(),
        "crash" => std::arch::wasm32::unreachable(),
        "open" => match browse::open_visit(url, 5_000) {
            Ok(visit) => format!("visit={visit}"),
            Err(error) => format!("error: {}", error_line(error)),
        },
        "start" => {
            let visit = match browse::open_visit(url, 5_000) {
                Ok(visit) => visit,
                Err(error) => return format!("error: {}", error_line(error)),
            };
            match browse::start(visit, &get_request(url, 30_000)) {
                Ok(request) => format!("visit={visit} request={request}"),
                Err(error) => {
                    browse::close_visit(visit);
                    format!("error: {}", error_line(error))
                }
            }
        }
        "fetch" => {
            let visit = match browse::open_visit(url, 5_000) {
                Ok(visit) => visit,
                Err(error) => return format!("error: {}", error_line(error)),
            };
            let request = match browse::start(visit, &get_request(url, 5_000)) {
                Ok(request) => request,
                Err(error) => {
                    browse::close_visit(visit);
                    return format!("error: {}", error_line(error));
                }
            };
            let mut finished = false;
            for _ in 0..10 {
                match browse::wait(1_000) {
                    Ok(ids) if ids.contains(&request) => {
                        finished = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        browse::close_visit(visit);
                        return format!("error: {}", error_line(error));
                    }
                }
            }
            if !finished {
                browse::close_visit(visit);
                return "error: timeout: the fetch did not finish".to_string();
            }
            let outcome = match browse::take(request) {
                Ok(response) => format!(
                    "status={} body={}",
                    response.status,
                    String::from_utf8_lossy(&response.body)
                ),
                Err(error) => format!("error: {}", error_line(error)),
            };
            browse::close_visit(visit);
            outcome
        }
        other => format!("error: unknown mode `{other}`"),
    }
}

struct Component;

impl CatalogGuest for Component {
    fn get_tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "probe".to_string(),
            description: "Exercises the browse capability.".to_string(),
            parameters: r#"{"type":"object","properties":{"mode":{"type":"string"},"url":{"type":"string"}}}"#.to_string(),
            output_schema: None,
            exposure: "direct".to_string(),
            namespace: None,
            annotations: None,
            extras: Vec::new(),
        }]
    }
}

impl RunGuest for Component {
    fn run_tool(_name: String, call: ToolCall) -> WasmResult {
        WasmResult {
            call_id: call.call_id,
            status: ToolStatus::Ok,
            content: Some(probe(&call.arguments)),
            truncated: false,
            images: Vec::new(),
            extras: Vec::new(),
        }
    }
}

export_browse_probe_catalog!(Component);
