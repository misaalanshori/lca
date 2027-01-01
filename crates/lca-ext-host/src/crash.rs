//! Crash handling for a guest: the memory gate that names a refused growth,
//! and the crash policy that decides disable vs restart (gh #769 parts 2-3).

use super::*;
use std::time::{Duration, Instant};
use wasmtime::{ResourceLimiter, StoreLimits, StoreLimitsBuilder};

/// The store's limits, plus a note that growth was refused.
///
/// A guest that cannot grow aborts with an `unreachable` trap, which looks
/// like any other crash; the flag is what tells them apart.
pub(crate) struct MemoryGate {
    inner: StoreLimits,
    refused: bool,
}

impl MemoryGate {
    /// Build the gate for one store's byte ceiling (gh #769: the refusal flag
    /// lives in the store, not in the extension).
    pub(crate) fn new(memory_bytes: usize) -> MemoryGate {
        MemoryGate {
            inner: StoreLimitsBuilder::new().memory_size(memory_bytes).build(),
            refused: false,
        }
    }

    /// Whether this store refused a memory growth since the call started.
    pub(crate) fn refused(&self) -> bool {
        self.refused
    }

    /// Clear the flag at the start of a call.
    pub(crate) fn clear(&mut self) {
        self.refused = false;
    }
}

impl ResourceLimiter for MemoryGate {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let allowed = self.inner.memory_growing(current, desired, maximum)?;
        if !allowed {
            self.refused = true;
        }
        Ok(allowed)
    }

    fn memory_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        self.inner.memory_grow_failed(error)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.inner.table_growing(current, desired, maximum)
    }

    fn table_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        self.inner.table_grow_failed(error)
    }

    fn instances(&self) -> usize {
        self.inner.instances()
    }

    fn tables(&self) -> usize {
        self.inner.tables()
    }

    fn memories(&self) -> usize {
        self.inner.memories()
    }
}

impl Inner {
    /// The memory ceiling in whole MiB, at least one, for a user-facing limit
    /// message.
    pub(super) fn memory_mib(&self) -> usize {
        (self.limits.memory_bytes / (1024 * 1024)).max(1)
    }

    /// Apply the extension's crash policy after `classify` has already evicted
    /// the cache (gh #769 part 3).
    ///
    /// `on_crash = "disable"` keeps the pre-#769 behavior: disable and return
    /// the failure. `restart` counts crashes within ten minutes; the first two
    /// answer `Restarted` and leave the extension enabled, the third disables
    /// with the ordinary failure.
    pub(super) fn crashed(
        &self,
        memory: Option<usize>,
        class: TrapClass,
        raw: String,
    ) -> CallError {
        let failure = || match memory {
            Some(mib) => CallError::MemoryLimit { mib },
            None => CallError::Trap(TrapDetail::guest(class, raw.clone())),
        };
        match self.limits.on_crash {
            OnCrash::Disable => {
                self.disable();
                failure()
            }
            OnCrash::Restart => {
                let now = Instant::now();
                let mut crashes = lock(&self.crashes);
                crashes.retain(|at| now.duration_since(*at) < Duration::from_secs(600));
                crashes.push(now);
                let count = crashes.len();
                drop(crashes);
                if count < 3 {
                    CallError::Restarted { mib: memory }
                } else {
                    self.disable();
                    failure()
                }
            }
        }
    }
}
