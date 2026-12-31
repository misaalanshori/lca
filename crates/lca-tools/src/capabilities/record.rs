//! The extension denial journal (gh #771 split this out of `mod.rs` for gate
//! 11's ceiling): one recorder every refusal path writes through.

use std::path::Path;
use std::sync::{Arc, Mutex};

use super::{Denial, lock};

/// Record one refusal in memory and in the extension's journal (FR-EXT-9).
/// Free so a spawned browse task can record without holding the engine.
pub(super) fn record_denial(
    denials: &Arc<Mutex<Vec<Denial>>>,
    state_dir: &Path,
    name: &str,
    capability: &str,
    parameter: &str,
    reason: &str,
) {
    lock(denials).push(Denial {
        capability: capability.to_string(),
        parameter: parameter.to_string(),
        reason: reason.to_string(),
    });
    // FR-EXT-9: `lca ext info` counts these when nothing from this
    // session is running, so each one also lands in the extension's
    // journal - the same path lca-registry::InstallTree::denials_path
    // reads. Best effort: a denial that cannot be journaled is still
    // recorded in memory and still refused.
    let path = state_dir
        .join("extensions")
        .join(name)
        .join("denials.jsonl");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0);
    // Built with serde, not string concatenation: a guest-supplied path or
    // host can contain quotes, backslashes, or newlines, and this journal is
    // counted line by line by `ext info`.
    let line = format!(
        "{}\n",
        serde_json::json!({
            "capability": capability,
            "parameter": parameter,
            "reason": reason,
            "ts": now,
        })
    );
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write as _;
        let _ = file.write_all(line.as_bytes());
    }
}
