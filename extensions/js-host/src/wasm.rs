//! The `wasm32-wasip2` delivery: the `tool` world's schema and execute exports
//! over the embedded QuickJS engine (`rquickjs 0.15`).

#![allow(unsafe_code)] // generated wit-bindgen export shims.

wit_bindgen::generate!({
    path: "../../wit",
    world: "tool",
    export_macro_name: "export_js_host",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/process@0.7.0": generate,
        "lca:host/pty@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/tools@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
    },
});

use exports::lca::ext::execute::{Guest as ExecuteTrait, ToolResult as WasmResult};
use exports::lca::ext::tool_schema::{Guest as SchemaGuest, Schema};
use lca::ext::types::{ToolCall, ToolStatus};
use rquickjs::{Context, Runtime};

struct JsHostWasm;

impl SchemaGuest for JsHostWasm {
    fn get_schema() -> Schema {
        Schema {
            name: crate::TOOL_NAME.to_string(),
            description: "Evaluates the fixed QuickJS probe expression and returns its result (P0 engine fixture; no host powers).".to_string(),
            parameters: r#"{"type":"object"}"#.to_string(),
            output_schema: None,
            extras: Vec::new(),
        }
    }
}

impl ExecuteTrait for JsHostWasm {
    fn run(call: ToolCall) -> WasmResult {
        let (status, content) = match eval_probe() {
            Ok(value) => (ToolStatus::Ok, format!("quickjs result {value}")),
            Err(reason) => (ToolStatus::Error, reason.to_string()),
        };
        WasmResult {
            call_id: call.call_id,
            status,
            content: Some(content),
            truncated: false,
            extras: Vec::new(),
        }
    }
}

/// One fresh VM per call, evaluate the fixed expression, drop the VM.
fn eval_probe() -> Result<i32, &'static str> {
    let runtime = Runtime::new().map_err(|_| "js-host: could not create QuickJS runtime")?;
    let context =
        Context::full(&runtime).map_err(|_| "js-host: could not create QuickJS context")?;
    context
        .with(|ctx| ctx.eval::<i32, _>(crate::PROBE_EXPRESSION))
        .map_err(|_| "js-host: probe evaluation failed")
}

export_js_host!(JsHostWasm);
