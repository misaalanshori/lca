//! The built-in `write` tool (split from lib.rs for the file ceiling, gh #718).

use std::path::Path;

use lca_permissions::Action;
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
    /// The permission a write to `target` needs. `None` means it runs without a question.
    pub(crate) fn write_action(&self, target: &Path) -> Option<Action> {
        let inside = crate::is_inside(target, &self.workspace);
        if inside && !lca_permissions::sensitive::is_sensitive(target) {
            return None;
        }
        // Gh #630: a credential filename asks even in-workspace. The
        // workspace exemption is about the folder's own code, and a
        // written `.envrc`/`.env` is not code the folder already had -
        // `.envrc` is executed by the next shell that enters the
        // directory, and `.env` is read by everything that starts
        // there. `store::is_allowed` refuses the trust fast path for
        // the same paths, so this Some is a real prompt and not a
        // silently-granted action.
        Some(Action::WritePath {
            path: target.to_path_buf(),
        })
    }

    /// Resolve `path` once, and refuse when it now needs another permission than the one that was given.
    pub(crate) fn approved_target(
        &self,
        path: &str,
        approved: Option<&Action>,
    ) -> Result<std::path::PathBuf, String> {
        let target = resolve_target(&self.cwd, Path::new(path));
        if self.write_action(&target).as_ref() == approved {
            return Ok(target);
        }
        Err(format!(
            "{path} leads to a different place than when it was checked, so nothing was written.              Call the tool again to have the new place checked."
        ))
    }

    /// [`Self::execute`] for a caller that has already asked: `approved` is what `required_permission` returned then.
    pub async fn execute_approved(
        &mut self,
        call: &ToolCall,
        approved: Option<&Action>,
        on_output: &mut (dyn FnMut(&[u8]) + Send),
        cancel: &crate::CancelFlag,
    ) -> ToolResult {
        let args: serde_json::Value = match serde_json::from_str(&call.arguments) {
            Ok(value) => value,
            Err(err) => {
                return ToolResult::error(call.call_id.clone(), format!("bad arguments: {err}"));
            }
        };
        let started = std::time::Instant::now();
        let mut result = match call.name.as_str() {
            "read" => self.read(call, &args).await,
            "skill" => self.skill(call, &args).await,
            "write" => self.write(call, &args, approved).await,
            "edit" => self.edit(call, &args, approved).await,
            "list" => self.list(call, &args).await,
            "glob" => self.glob(call, &args).await,
            "grep" => self.grep(call, &args).await,
            "delegate" => self.delegate(call, &args, cancel).await,
            "shell" => self.shell(call, &args, on_output, cancel).await,
            other => ToolResult::error(call.call_id.clone(), format!("unknown tool `{other}`")),
        };
        let ms = started.elapsed().as_millis() as u64;
        result.duration_ms = Some(ms);
        result
            .extras
            .insert("duration-ms".to_string(), ms.to_string());
        // Gh #219: a successful read/list injects newly discovered
        // subfolder instructions (nearest first, once per session).
        if result.status == lca_protocol::ToolResultStatus::Ok
            && (call.name == "read" || call.name == "list")
        {
            self.inject_local_instructions(&args, &mut result);
        }
        result
    }

    pub(crate) async fn write(
        &mut self,
        call: &ToolCall,
        args: &serde_json::Value,
        approved: Option<&Action>,
    ) -> ToolResult {
        let (Some(path), Some(content)) = (
            args.get("path").and_then(|v| v.as_str()),
            args.get("content").and_then(|v| v.as_str()),
        ) else {
            return ToolResult::error(call.call_id.clone(), "path and content are required");
        };
        let target = match self.approved_target(path, approved) {
            Ok(target) => target,
            Err(text) => return ToolResult::error(call.call_id.clone(), text),
        };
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
