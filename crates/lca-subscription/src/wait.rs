//! A cancellable sliced wait shared by the device flow and the cross-process
//! refresh claim (gh #722, moved from `device.rs`).

use lca_protocol::ProviderCap;

/// The resource path a wait probes between sleep slices (gh #566).
///
/// Nothing is ever stored here: every host answers "not found", and that answer
/// is not the point. The call is.
const WAIT_PROBE_RESOURCE: &str = "lca/device-flow-wait";

/// Sleep `span`, in 25 ms slices, touching the capability view between them
/// (gh #566).
///
/// A guest's host import is the epoch-trap boundary and a native engine's
/// `is_cancelled` flag is the direct observation; either returns the cancel
/// text so the caller can add its own prefix.
pub fn wait_sliced(cap: &dyn ProviderCap, span: std::time::Duration) -> Result<(), String> {
    use std::time::{Duration, Instant};
    const SLICE: Duration = Duration::from_millis(25);
    let deadline = Instant::now() + span;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        std::thread::sleep(remaining.min(SLICE));
        if cap.is_cancelled() {
            return Err("the sign-in was interrupted".to_string());
        }
        match cap.resource_read(WAIT_PROBE_RESOURCE) {
            Err(lca_protocol::CapabilityError::Io(reason))
            | Err(lca_protocol::CapabilityError::Timeout(reason)) => return Err(reason),
            _ => {}
        }
    }
}
