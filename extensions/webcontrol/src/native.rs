//! Native delivery mode for `webcontrol`: the same HTTP logic as the
//! component, reached through the host capability engine without marshaling.

use std::sync::Arc;

use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_protocol::{CapabilityError, DispatchError, ToolCall, ToolResult, ToolSpec};

use crate::http::{Backend, Frame, ScreenAccess, ScreenError, handle_http};

fn map_error(err: CapabilityError) -> ScreenError {
    match err {
        CapabilityError::NotGranted(detail) | CapabilityError::Permission(detail) => {
            ScreenError::NotGranted(detail)
        }
        CapabilityError::Invalid(detail) => ScreenError::Invalid(detail),
        CapabilityError::Io(detail)
        | CapabilityError::NotFound(detail)
        | CapabilityError::Timeout(detail) => ScreenError::Io(detail),
    }
}

impl ScreenAccess for lca_tools::Capabilities {
    fn snapshot(&self) -> Result<Option<Frame>, ScreenError> {
        self.screen_snapshot()
            .map(|snapshot| {
                snapshot.map(|snapshot| Frame {
                    cols: snapshot.cols,
                    rows: snapshot.rows,
                    lines: snapshot.lines,
                })
            })
            .map_err(map_error)
    }

    fn send_keys(&self, data: &str) -> Result<(), ScreenError> {
        self.screen_send_keys(data).map_err(map_error)
    }
}

impl Backend for lca_tools::Capabilities {
    fn state_read(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        lca_tools::Capabilities::state_read(self, key).map_err(|err| err.to_string())
    }

    fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String> {
        lca_tools::Capabilities::state_write(self, key, value).map_err(|err| err.to_string())
    }

    fn credential_get(&self, key: &str) -> Option<String> {
        lca_tools::Capabilities::credentials_get(self, key).unwrap_or(None)
    }

    fn credential_set(&self, key: &str, value: &str) -> Result<(), String> {
        lca_tools::Capabilities::credentials_set(self, key, value).map_err(|err| err.to_string())
    }

    fn credential_delete(&self, key: &str) -> Result<(), String> {
        lca_tools::Capabilities::credentials_delete(self, key).map_err(|err| err.to_string())
    }

    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

/// The native `webcontrol` handle.
pub struct Webcontrol {
    cap: Arc<lca_tools::Capabilities>,
}

impl Webcontrol {
    /// Build from the capability engine whose manifest carries `serve-http`
    /// plus `screen`.
    pub fn new(cap: Arc<lca_tools::Capabilities>) -> Webcontrol {
        Webcontrol { cap }
    }
}

impl ExtensionDispatch for Webcontrol {
    fn name(&self) -> &str {
        "webcontrol"
    }

    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }

    fn worlds(&self) -> Vec<World> {
        vec![World::ServeHttp]
    }

    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: "webcontrol".to_string(),
            world: "tool",
        })
    }

    fn execute_tool<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: "webcontrol".to_string(),
            world: "tool",
        })))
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
        "webcontrol"
    }

    fn session(&self) -> &str {
        &self.session
    }

    fn answer(
        &self,
        base_url: &str,
        request: lca_protocol::http::HttpRequest,
    ) -> Result<lca_protocol::http::HttpResponse, CapabilityError> {
        let response = handle_http(
            self.cap.as_ref(),
            base_url,
            &request.method,
            &request.path,
            &request.headers,
            &request.body,
        );
        Ok(lca_protocol::http::HttpResponse {
            status: response.status,
            headers: response.headers,
            body: response.body,
        })
    }

    fn record_refusal(&self, parameter: &str, reason: &str) {
        self.cap.note_serve_http(parameter, reason);
    }
}
