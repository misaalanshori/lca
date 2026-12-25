//! The built-in `write` tool (split from lib.rs for the file ceiling, gh #718).

use std::path::Path;

use lca_protocol::{ToolCall, ToolResult};

use crate::{format_bytes, resolve_target, stale_read_refusal};

/// The refusal when `new` would put `<redacted>` where `existing` holds a real value (gh #718).
pub(crate) fn masked_overwrite(path: &str, existing: Option<&[u8]>, new: &[u8]) -> Option<String> {
    let existing = existing?;
    let new_text = String::from_utf8_lossy(new);
    if !new_text.contains("<redacted>") {
        return None;
    }
    let old_text = String::from_utf8_lossy(existing);
    let hidden = lca_debug::secret::hidden_in(&old_text);
    if hidden.iter().all(|value| new_text.contains(value)) {
        return None;
    }
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let line = new_lines
        .iter()
        .position(|line| line.contains("<redacted>") && !old_lines.contains(line))
        .or_else(|| {
            new_lines
                .iter()
                .position(|line| line.contains("<redacted>"))
        })
        .map_or(1, |index| index + 1);
    Some(format!(
        "Nothing was written. Line {line} of the new content for {path} contains <redacted>, which stands for a credential that was hidden from you. Writing it would replace the real value. Use edit to change the other lines, and leave that line out."
    ))
}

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
        if let Some(refusal) = masked_overwrite(path, existing.as_deref(), content.as_bytes()) {
            return ToolResult::error(call.call_id.clone(), refusal);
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
