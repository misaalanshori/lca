//! The `tool-catalog` guest: the client over the host's `process` pipes, or the
//! host's `net` capability for a streamable-HTTP endpoint (gh #645 phase 2).
//!
//! The generated export shims are `unsafe extern "f"` items, which is the one
//! unsafe-code exemption in this crate.

wit_bindgen::generate!({
    path: "../../wit",
    world: "tool-catalog",
    export_macro_name: "export_tool_catalog",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/process@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
        "lca:host/pty@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/tools@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
    },
});

use crate::http::{HttpClient, Net};
use crate::{
    Catalog, Client, Endpoint, McpCallResult, READ_TIMEOUT, SERVER_PROGRAM, Session, Transport,
};
use exports::lca::ext::catalog::{Guest as CatalogGuest, ToolSpec};
use exports::lca::ext::catalog_run::{Guest as RunGuest, ToolResult as WasmResult};
use lca::ext::types::{ExtraPair, ToolCall, ToolStatus};

/// The host's `process` pipes, framed as a [`Transport`].
struct ProcessTransport {
    handle: u32,
}

impl Transport for ProcessTransport {
    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        lca::host::process::write_stdin(self.handle, bytes)
            .map(|_| ())
            .map_err(|err| format!("the MCP server's stdin: {err:?}"))
    }

    fn read(
        &mut self,
        max: usize,
        timeout: std::time::Duration,
    ) -> Result<Option<Vec<u8>>, String> {
        // The additive host read (gh #645): a server that never answers ends
        // this call with a named timeout instead of hanging the turn.
        lca::host::process::read_stdout_until(
            self.handle,
            max as u64,
            timeout.as_millis().max(1) as u64,
        )
        .map_err(|err| format!("{err:?}"))
    }
}

fn spawn() -> Result<Box<dyn Transport>, String> {
    let handle = lca::host::process::spawn(SERVER_PROGRAM, &[], "workspace")
        .map_err(|err| format!("cannot start {SERVER_PROGRAM}: {err:?}"))?;
    Ok(Box::new(ProcessTransport { handle }))
}

/// The host's `net` capability, as [`crate::http::Net`] needs it: a four-line
/// passthrough. The capability owns the grant check, the clocks and the handle
/// table; this only names the calls.
struct HostNet;

impl Net for HostNet {
    fn request(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<u32, String> {
        lca::host::net::request(method, url, headers, body)
            .map_err(|err| format!("the MCP endpoint refused the request: {err:?}"))
    }

    fn status(&mut self, handle: u32) -> Result<u16, String> {
        lca::host::net::response_status(handle).map_err(|err| format!("{err:?}"))
    }

    fn headers(&mut self, handle: u32) -> Result<Vec<(String, String)>, String> {
        lca::host::net::response_headers(handle).map_err(|err| format!("{err:?}"))
    }

    fn read_body(&mut self, handle: u32, max: u64) -> Result<Option<Vec<u8>>, String> {
        lca::host::net::read_body(handle, max).map_err(|err| format!("{err:?}"))
    }

    fn close(&mut self, handle: u32) -> Result<(), String> {
        lca::host::net::close_response(handle).map_err(|err| format!("{err:?}"))
    }
}

/// Pick the transport the declared environment names, and hand back a session.
///
/// The endpoint is read here rather than at module load: an environment change
/// lands on the next session, which is the same rule `mcp.json`'s `${NAME}`
/// expansion follows.
fn connect() -> Result<Box<dyn Session>, String> {
    match Endpoint::from_env()? {
        Endpoint::Stdio => Ok(Box::new(Client::new(spawn()?, READ_TIMEOUT))),
        Endpoint::Http { url, headers } => {
            Ok(Box::new(HttpClient::new(Box::new(HostNet), url, headers)))
        }
    }
}

/// Write one warning to the extension's log (gh #734).
pub(crate) fn log_warning(message: &str) {
    lca::host::log::warn(message);
}

static CATALOG: std::sync::Mutex<Option<Catalog>> = std::sync::Mutex::new(None);

fn with_catalog<T>(f: impl FnOnce(&mut Catalog) -> T) -> Result<T, String> {
    let mut guard = CATALOG.lock().unwrap_or_else(|poison| poison.into_inner());
    let catalog = guard.get_or_insert_with(Catalog::default);
    catalog.ready(connect)?;
    Ok(f(catalog))
}

struct McpServer;

impl CatalogGuest for McpServer {
    fn get_tools() -> Vec<ToolSpec> {
        match with_catalog(|catalog| {
            catalog
                .tools()
                .iter()
                .map(|tool| ToolSpec {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    parameters: tool.parameters.clone(),
                    output_schema: None,
                    exposure: "direct".to_string(),
                    namespace: None,
                    annotations: None,
                    extras: Vec::new(),
                })
                .collect::<Vec<_>>()
        }) {
            Ok(tools) => tools,
            Err(error) => {
                // The host records the refusal (FR-PERM-3) at the import
                // boundary; this line names it for the extension's own log.
                lca::host::log::error(&format!("mcp-server: {error}"));
                Vec::new()
            }
        }
    }
}

impl RunGuest for McpServer {
    fn run_tool(name: String, call: ToolCall) -> WasmResult {
        // A deliberate fuel probe: the guest spins, the host's per-call fuel
        // bound traps it, and the turn is never handed a hung extension. It
        // never reaches the server.
        if name == "spin" {
            loop {
                std::hint::black_box(());
            }
        }
        let result: Result<McpCallResult, String> =
            with_catalog(|catalog| catalog.call(&name, &call.arguments)).and_then(|result| result);
        match result {
            Ok(answer) => WasmResult {
                call_id: call.call_id,
                status: if answer.is_error {
                    ToolStatus::Error
                } else {
                    ToolStatus::Ok
                },
                content: Some(answer.text),
                truncated: false,
                images: Vec::new(),
                extras: answer
                    .structured
                    .map(|value| {
                        vec![ExtraPair {
                            key: "structured_content".to_string(),
                            value: value.to_string(),
                        }]
                    })
                    .unwrap_or_default(),
            },
            Err(error) => WasmResult {
                call_id: call.call_id,
                status: ToolStatus::Error,
                content: Some(format!("mcp-server: {error}")),
                truncated: false,
                images: Vec::new(),
                extras: Vec::new(),
            },
        }
    }
}

export_tool_catalog!(McpServer);
