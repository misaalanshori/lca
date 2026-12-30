//! Sortable identifiers: timestamp prefix first, so a directory listing is
//! chronological without reading any file (`docs/session-log-format.md`).

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Cheap process-local entropy without a `rand` dependency: hashes the
/// clock, the instance number, and a counter through the standard hasher's
/// random seed.
fn entropy() -> u64 {
    entropy_from(
        &std::collections::hash_map::RandomState::new(),
        now_ms(),
        lca_protocol::instance_id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
    )
}

/// The hash behind [`entropy`], split out so a row can drive it directly.
fn entropy_from(
    state: &std::collections::hash_map::RandomState,
    now: u64,
    instance: u32,
    counter: u32,
) -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = state.build_hasher();
    hasher.write_u64(now);
    hasher.write_u32(instance);
    hasher.write_u32(counter);
    hasher.finish()
}

/// A session identifier: sortable by creation time.
pub(crate) fn session_id(now: u64) -> String {
    format!("{now:013}-{:08x}", entropy() as u32)
}

/// A record identifier: unique within a session, sortable by creation order
/// even inside one millisecond (the counter breaks ties).
pub(crate) fn record_id(now: u64) -> String {
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{now:013}-{counter:08x}-{:04x}", entropy() as u16)
}

/// The on-disk project key: the working copy's directory name for human
/// readability plus a hash of the canonical path.
pub(crate) fn project_key(canonical_path: &str) -> String {
    let dir_name = std::path::Path::new(canonical_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string());
    // FNV-1a: no dependency needed for a display prefix; the canonical path
    // does the identifying work.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in canonical_path.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{dir_name}-{:06x}", (hash >> 16) as u32 & 0xff_ffff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_instances_in_one_millisecond_get_different_session_ids() {
        use std::collections::hash_map::RandomState;
        use std::hash::BuildHasher as _;
        for _ in 0..10_000 {
            let left_state = RandomState::new();
            let right_state = RandomState::new();
            let left_instance = left_state.hash_one(0u8) as u32;
            let right_instance = right_state.hash_one(0u8) as u32;
            let left = entropy_from(&left_state, 1_700_000_000_000, left_instance, 0) as u32;
            let right = entropy_from(&right_state, 1_700_000_000_000, right_instance, 0) as u32;
            assert_ne!(
                left, right,
                "two instances in one millisecond must not share a suffix"
            );
        }
    }
}
