//! Process-long runtime access and the extension denial journal (gh #771 split
//! these out of `mod.rs` for gate 11's ceiling): one shared runtime for
//! capability work that outlives a turn, and one recorder every refusal path
//! (main thread or spawned task) writes through.

use std::path::Path;
use std::sync::{Arc, Mutex};

use super::{Denial, SHARED_RUNTIME, lock};

/// The shared runtime browse request tasks outlive a turn on.
#[allow(clippy::expect_used)] // startup-fatal: a capability runtime that cannot start leaves no host calls runnable.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn shared_runtime() -> &'static tokio::runtime::Runtime {
    SHARED_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("capability runtime")
    })
}

/// On wasm there is no multi-thread flavour; #688 replaces this with `rt`.
#[allow(clippy::expect_used)] // startup-fatal: a capability runtime that cannot start leaves no host calls runnable.
#[cfg(target_arch = "wasm32")]
pub(super) fn shared_runtime() -> &'static tokio::runtime::Runtime {
    SHARED_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("capability runtime")
    })
}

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
