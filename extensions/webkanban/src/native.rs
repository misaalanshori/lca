//! Native delivery mode for `webkanban`: the same board and HTTP logic as the
//! component, reached through the host capability engine without marshaling.

use std::sync::Arc;

use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_protocol::{CapabilityError, DispatchError, ToolCall, ToolResult, ToolResultStatus};

use crate::board::{KanbanFs, kanban_tool_spec, now_unix, parse_kanban_args, run_action};
use crate::http::handle_http;

impl KanbanFs for lca_tools::Capabilities {
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
        match self.fs_read("workspace", path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(CapabilityError::NotFound(_)) => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
        self.fs_write("workspace", path, bytes)
            .map_err(|err| err.to_string())
    }
}

/// The native `webkanban` handle.
pub struct Webkanban {
    cap: Arc<lca_tools::Capabilities>,
}

impl Webkanban {
    /// Build from the capability engine whose manifest carries workspace
    /// read-write plus `serve-http`.
    pub fn new(cap: Arc<lca_tools::Capabilities>) -> Webkanban {
        Webkanban { cap }
    }
}

impl ExtensionDispatch for Webkanban {
    fn name(&self) -> &str {
        "webkanban"
    }

    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }

    fn worlds(&self) -> Vec<World> {
        vec![World::Tool, World::ServeHttp]
    }

    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
        Ok(vec![kanban_tool_spec()])
    }

    fn execute_tool<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        let cap = self.cap.clone();
        let arguments = call.arguments.clone();
        let call_id = call.call_id.clone();
        Box::pin(async move {
            let outcome = parse_kanban_args(&arguments)
                .and_then(|action| run_action(cap.as_ref(), &action, now_unix()));
            let (status, content) = match outcome {
                Ok(report) => (ToolResultStatus::Ok, report),
                Err(reason) => (ToolResultStatus::Error, reason),
            };
            Ok(ToolResult {
                call_id,
                status,
                content,
                truncated: false,
                exit_code: None,
                full_output_path: None,
                nested: Vec::new(),
                duration_ms: None,
                images: Vec::new(),
                extras: Default::default(),
            })
        })
    }

    fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }

    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
        Ok(vec![lca_protocol::CommandEffect::None])
    }

    fn transform_messages(
        &self,
        _messages: Vec<lca_protocol::ChatMessage>,
    ) -> DispatchFuture<
        'static,
        Result<Result<Vec<lca_protocol::ChatMessage>, String>, DispatchError>,
    > {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: "webkanban".to_string(),
            world: "context-transform",
        })))
    }

    fn serve_http_mount(
        &self,
        session: &str,
    ) -> Option<Arc<dyn lca_protocol::http::ServeHttpNamespace>> {
        Some(Arc::new(NativeServeHttpMount {
            cap: self.cap.clone(),
            session: session.to_string(),
        }))
    }
}

/// The native twin's mount on the host listener.
pub struct NativeServeHttpMount {
    cap: Arc<lca_tools::Capabilities>,
    session: String,
}

impl lca_protocol::http::ServeHttpNamespace for NativeServeHttpMount {
    fn extension(&self) -> &str {
        "webkanban"
    }

    fn session(&self) -> &str {
        &self.session
    }

    fn answer(
        &self,
        _base_url: &str,
        request: lca_protocol::http::HttpRequest,
    ) -> Result<lca_protocol::http::HttpResponse, CapabilityError> {
        let response = handle_http(
            self.cap.as_ref(),
            &request.method,
            &request.path,
            &request.body,
            now_unix(),
        );
        Ok(lca_protocol::http::HttpResponse {
            status: response.status,
            headers: response.headers,
            body: response.body,
        })
    }

    fn record_refusal(&self, _parameter: &str, _reason: &str) {}
}
