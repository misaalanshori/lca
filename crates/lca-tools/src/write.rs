//! The built-in `write` tool (split from lib.rs for the file ceiling, gh #718).

use std::path::Path;

use lca_protocol::{ToolCall, ToolResult};

use crate::{format_bytes, resolve_target, stale_read_refusal};

impl crate::ToolExecutor {
    pub(crate) async fn write(&mut self, call: &ToolCall, args: &serde_json::Value) -> ToolResult {
        let (Some(path), Some(content)) = (
            args.get("path").and_then(|v| v.as_str()),
            args.get("content").and_then(|v| v.as_str()),
        ) else {
            return ToolResult::error(call.call_id.clone(), "path and content are required");
        };
        let target = resolve_target(&self.cwd, Path::new(path));
        // Gh #628: **`write` asks the gate too.** It clobbered whatever was on
        // disk with no check at all, so a model could overwrite a file it had
        // never read - the one hole the gate could not see, in the tool that
        // destroys the most. A new file is nothing to be stale against, so only
        // an existing target is gated.
        let existing = self.ops.read(&target).ok();
        if self.freshness.check(&target, existing.as_deref()).is_err() {
            return ToolResult::error(call.call_id.clone(), stale_read_refusal(path));
        }
        match self.ops.write(&target, content.as_bytes()) {
            Ok(()) => {
                self.freshness.observe(&target, content.as_bytes());
                ToolResult::ok(
                    call.call_id.clone(),
                    format!("Wrote {} to {path}.", format_bytes(content.len())),
                )
            }
            Err(err) => {
                ToolResult::error(call.call_id.clone(), format!("cannot write {path}: {err}"))
            }
        }
    }
}
