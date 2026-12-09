//! The `tool-catalog` guest: the client over the host's `process` pipes.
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
        "lca:host/pty@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/tools@0.7.0": generate,
    },
});

use crate::{Catalog, McpCallResult, SERVER_PROGRAM, Transport};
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

static CATALOG: std::sync::Mutex<Option<Catalog>> = std::sync::Mutex::new(None);

fn with_catalog<T>(f: impl FnOnce(&mut Catalog) -> T) -> Result<T, String> {
    let mut guard = CATALOG.lock().unwrap_or_else(|poison| poison.into_inner());
    let catalog = guard.get_or_insert_with(Catalog::default);
    catalog.ready(spawn)?;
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
                extras: Vec::new(),
            },
        }
    }
}

export_tool_catalog!(McpServer);
