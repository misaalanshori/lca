//! WASM delivery mode: one component exporting both the `tool` world and the
//! `serve-http` handler.
//!
//! The `serve-http` world now imports the always-granted `log`/`state`/`clock`
//! and the optional `screen`/`credentials` interfaces; the component's `tool`
//! world imports `lca:host/fs`, and the HTTP handler reuses that same generated
//! capability import through [`tool_world::WasmFs`]. The host links `fs` from
//! the same manifest grant, so both worlds cross one capability boundary.

#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
pub mod tool_world {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "tool",
        export_macro_name: "export_webkanban_tool",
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
    use lca::host::fs;

    fn fs_error(err: fs::Error) -> String {
        match err {
            fs::Error::Permission(detail) => format!("permission denied: {detail}"),
            fs::Error::NotGranted(detail) => format!("not granted: {detail}"),
            fs::Error::NotFound(detail) => format!("not found: {detail}"),
            fs::Error::Io(detail) => format!("i/o error: {detail}"),
            fs::Error::Invalid(detail) => format!("invalid argument: {detail}"),
        }
    }

    /// The `workspace`-scoped filesystem adapter both worlds use.
    pub struct WasmFs;

    impl crate::board::KanbanFs for WasmFs {
        fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
            match fs::read("workspace", path) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(fs::Error::NotFound(_)) => Ok(None),
                Err(err) => Err(fs_error(err)),
            }
        }

        fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
            fs::write("workspace", path, bytes).map_err(fs_error)
        }
    }

    /// The tool-world export implementation.
    pub struct WebkanbanTool;

    impl SchemaGuest for WebkanbanTool {
        fn get_schema() -> Schema {
            let spec = crate::board::kanban_tool_spec();
            Schema {
                name: spec.name,
                description: spec.description,
                parameters: spec.parameters.to_string(),
                output_schema: None,
                extras: Vec::new(),
            }
        }
    }

    impl ExecuteTrait for WebkanbanTool {
        fn run(call: ToolCall) -> WasmResult {
            let fail = |content: String| WasmResult {
                call_id: call.call_id.clone(),
                status: ToolStatus::Error,
                content: Some(content),
                truncated: false,
                images: Vec::new(),
                extras: Vec::new(),
            };
            let action = match crate::board::parse_kanban_args(&call.arguments) {
                Ok(action) => action,
                Err(reason) => return fail(reason),
            };
            match crate::board::run_action(&WasmFs, &action, crate::board::now_unix()) {
                Ok(report) => WasmResult {
                    call_id: call.call_id,
                    status: ToolStatus::Ok,
                    content: Some(report),
                    truncated: false,
                    images: Vec::new(),
                    extras: Vec::new(),
                },
                Err(reason) => fail(reason),
            }
        }
    }

    export_webkanban_tool!(WebkanbanTool);
}

#[allow(unsafe_code)] // generated wit-bindgen export shims (see crate docs)
mod serve_http_world {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "serve-http",
        export_macro_name: "export_webkanban_http",
        with: {
            "lca:host/clock@0.7.0": generate,
            "lca:host/credentials@0.7.0": generate,
            "lca:host/log@0.7.0": generate,
            "lca:host/screen@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
        },
    });

    use exports::lca::ext::handler::{
        Error as WasmError, Guest as HandlerGuest, Request, Response,
    };

    /// The serve-http export implementation.
    pub struct WebkanbanHttp;

    impl HandlerGuest for WebkanbanHttp {
        fn handle(_base_url: String, request: Request) -> Result<Response, WasmError> {
            let response = crate::http::handle_http(
                &super::tool_world::WasmFs,
                &request.method,
                &request.path,
                &request.body,
                crate::board::now_unix(),
            );
            Ok(Response {
                status: response.status,
                headers: response.headers,
                body: response.body,
            })
        }
    }

    export_webkanban_http!(WebkanbanHttp);
}
