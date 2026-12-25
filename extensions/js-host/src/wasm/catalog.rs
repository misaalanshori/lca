//! The `tool-catalog` world: the suite of tools JS extensions register plus the
//! P2 `codemode` tool, so one js-host handle serves both (gh #192 P3).

#![allow(unsafe_code)] // generated wit-bindgen export shims.

wit_bindgen::generate!({
    path: "../../wit",
    world: "tool-catalog",
    export_macro_name: "export_js_host_catalog",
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

use super::loader;

struct JsHostCatalog;

impl CatalogGuest for JsHostCatalog {
    fn get_tools() -> Vec<ToolSpec> {
        let (description, parameters) = super::tool::codemode_schema_parts();
        let mut specs = vec![ToolSpec {
            name: crate::TOOL_NAME.to_string(),
            description,
            parameters,
            output_schema: None,
            exposure: "direct".to_string(),
            namespace: None,
            annotations: None,
            extras: Vec::new(),
        }];
        for tool in loader::tools() {
            specs.push(ToolSpec {
                name: tool.full_name,
                description: tool.description,
                parameters: tool.parameters,
                output_schema: None,
                exposure: tool.exposure,
                namespace: None,
                annotations: None,
                extras: Vec::new(),
            });
        }
        specs
    }
}

impl RunGuest for JsHostCatalog {
    fn run_tool(name: String, call: ToolCall) -> WasmResult {
        if name == crate::TOOL_NAME {
            let outcome = super::tool::run_codemode(&call.arguments);
            return WasmResult {
                call_id: call.call_id,
                status: if outcome.ok {
                    ToolStatus::Ok
                } else {
                    ToolStatus::Error
                },
                content: Some(outcome.content),
                truncated: false,
                images: outcome
                    .images
                    .into_iter()
                    .map(|image| lca::ext::types::ImageContent {
                        media_type: image.media_type,
                        bytes: image.bytes,
                    })
                    .collect(),
                extras: Vec::new(),
            };
        }
        match loader::invoke_tool(&name, &call.arguments, &call.call_id) {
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
                content: Some(format!("js-host: {reason}")),
                truncated: false,
                images: Vec::new(),
                extras: Vec::new(),
            },
        }
    }
}

export_js_host_catalog!(JsHostCatalog);
