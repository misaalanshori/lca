//! The `wasm32-wasip2` delivery: the tool world's schema and execute exports
//! over the host's `lca:host/tools` orchestrator import.

#![allow(unsafe_code)] // generated wit-bindgen export shims.

wit_bindgen::generate!({
    path: "../../wit",
    world: "tool",
    export_macro_name: "export_batch",
    with: {
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
        "lca:host/log@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/process@0.7.0": generate,
        "lca:host/pty@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/tools@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
    },
});

use exports::lca::ext::execute::{Guest as ExecuteTrait, ToolResult as WasmResult};
use exports::lca::ext::tool_schema::{Guest as SchemaGuest, Schema};
use lca::ext::types::{ToolCall, ToolStatus};

struct WasmTools;

impl crate::ToolRunner for WasmTools {
    fn execute(&self, name: &str, arguments: &str) -> crate::NestedOutcome {
        let result = lca::host::tools::execute_tool(name, arguments);
        crate::NestedOutcome {
            call_id: result.call_id,
            is_error: result.is_error,
            content: result.content,
        }
    }
}

struct BatchWasm;

impl SchemaGuest for BatchWasm {
    fn get_schema() -> Schema {
        let spec = crate::batch_tool_spec();
        Schema {
            name: spec.name,
            description: spec.description,
            parameters: spec.parameters.to_string(),
            output_schema: None,
            extras: Vec::new(),
        }
    }
}

impl ExecuteTrait for BatchWasm {
    fn run(call: ToolCall) -> WasmResult {
        match crate::execute_batch(&WasmTools, &call.arguments) {
            Ok(content) => WasmResult {
                call_id: call.call_id,
                status: ToolStatus::Ok,
                content: Some(content),
                truncated: false,
                images: Vec::new(),
                extras: Vec::new(),
            },
            Err(reason) => WasmResult {
                call_id: call.call_id,
                status: ToolStatus::Error,
                content: Some(reason),
                truncated: false,
                images: Vec::new(),
                extras: Vec::new(),
            },
        }
    }
}

export_batch!(BatchWasm);
