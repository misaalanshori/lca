//! Native delivery mode for `batch`: the same parser, filters, and budget core
//! over the host's `Capabilities` engine and the turn's [`ToolsRegistryView`].
//!
//! The batch core is synchronous and blocks while waiting for each nested
//! reply, so it runs on `spawn_blocking`: the turn's own task stays free to
//! serve the nested call (the select! in `execute_with_nested`). Blocking the
//! polling thread here would deadlock the turn against itself.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use lca_ext_abi::{
    DeliveryMode, DispatchFuture, ExtensionDispatch, NestedCall, ToolsRegistryView, World,
};
use lca_protocol::{DispatchError, ToolCall, ToolResult, ToolResultStatus};

use crate::{NestedOutcome, ToolRunner, batch_tool_spec, execute_batch};

struct NativeRunner<'a> {
    cap: &'a lca_tools::Capabilities,
    view: Option<&'a Arc<dyn ToolsRegistryView>>,
    parent_call_id: &'a str,
}

impl ToolRunner for NativeRunner<'_> {
    fn execute(&self, name: &str, arguments: &str) -> NestedOutcome {
        if let Err(err) = self.cap.check_tools() {
            return NestedOutcome {
                call_id: String::new(),
                is_error: true,
                content: err.to_string(),
            };
        }
        let Some(view) = self.view else {
            return NestedOutcome {
                call_id: String::new(),
                is_error: true,
                content: "no tool registry is loaded".to_string(),
            };
        };
        let Some(slot) = view.nested_slot() else {
            return NestedOutcome {
                call_id: String::new(),
                is_error: true,
                content: "no turn is running to serve the nested call".to_string(),
            };
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        let request = NestedCall {
            parent_call_id: self.parent_call_id.to_string(),
            name: name.to_string(),
            arguments: arguments.to_string(),
            reply: reply_tx,
        };
        if slot.send(request).is_err() {
            return NestedOutcome {
                call_id: String::new(),
                is_error: true,
                content: "the turn is gone; the nested call was dropped".to_string(),
            };
        }
        match reply_rx.recv() {
            Ok(result) => NestedOutcome {
                call_id: result.call_id,
                is_error: result.status != ToolResultStatus::Ok,
                content: result.content,
            },
            Err(_) => NestedOutcome {
                call_id: String::new(),
                is_error: true,
                content: "the turn dropped the nested call".to_string(),
            },
        }
    }
}

/// The native `batch` handle.
pub struct Batch {
    cap: Arc<lca_tools::Capabilities>,
    tools_view: Mutex<Option<Arc<dyn ToolsRegistryView>>>,
}

impl Batch {
    /// Build from the capability engine whose manifest grants `tools`.
    pub fn new(cap: Arc<lca_tools::Capabilities>) -> Batch {
        Batch {
            cap,
            tools_view: Mutex::new(None),
        }
    }
}

fn run_call(
    cap: Arc<lca_tools::Capabilities>,
    view: Option<Arc<dyn ToolsRegistryView>>,
    call: &ToolCall,
) -> DispatchFuture<'static, Result<ToolResult, DispatchError>> {
    let arguments = call.arguments.clone();
    let call_id = call.call_id.clone();
    Box::pin(async move {
        let worker_call_id = call_id.clone();
        let work = tokio::task::spawn_blocking(move || {
            let runner = NativeRunner {
                cap: cap.as_ref(),
                view: view.as_ref(),
                parent_call_id: &worker_call_id,
            };
            match execute_batch(&runner, &arguments) {
                Ok(content) => (ToolResultStatus::Ok, content),
                Err(reason) => (ToolResultStatus::Error, reason),
            }
        })
        .await;
        let (status, content) = match work {
            Ok(answer) => answer,
            Err(_) => (
                ToolResultStatus::Error,
                "batch: the batch worker stopped unexpectedly".to_string(),
            ),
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

impl ExtensionDispatch for Batch {
    fn name(&self) -> &str {
        "batch"
    }

    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }

    fn worlds(&self) -> Vec<World> {
        vec![World::Tool]
    }

    fn set_tools_view(&self, view: Arc<dyn ToolsRegistryView>) {
        *self
            .tools_view
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(view);
    }

    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
        Ok(vec![batch_tool_spec()])
    }

    fn execute_tool<'a>(
        &'a self,
        call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        let view = self
            .tools_view
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        run_call(self.cap.clone(), view, call)
    }

    fn execute_tool_for_turn<'a>(
        &'a self,
        call: &'a ToolCall,
        view: Arc<dyn ToolsRegistryView>,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        run_call(self.cap.clone(), Some(view), call)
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
            extension: "batch".to_string(),
            world: "context-transform",
        })))
    }
}
