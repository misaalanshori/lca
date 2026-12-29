//! One call at a time for an extension whose manifest sets `exclusive`
//! (gh #769 part 5, FR-EXT-14).

use super::*;
use std::sync::Condvar;
use std::time::Duration;

/// A one-permit gate: [`Gate::enter`] waits for the running call, while
/// [`Gate::try_enter`] never waits (used by spec discovery so the interface
/// does not block behind a page load).
pub(crate) struct Gate {
    busy: Mutex<bool>,
    free: Condvar,
}

/// A held permit; dropping it frees the gate for the next caller.
pub(crate) struct Pass<'a> {
    gate: &'a Gate,
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        *lock(&self.gate.busy) = false;
        self.gate.free.notify_one();
    }
}

impl Gate {
    /// A free gate.
    pub(crate) fn new() -> Gate {
        Gate {
            busy: Mutex::new(false),
            free: Condvar::new(),
        }
    }

    /// Wait for the running call. `None` when the turn is cancelled first.
    pub(crate) fn enter(&self, cancelled: impl Fn() -> bool) -> Option<Pass<'_>> {
        let mut busy = lock(&self.busy);
        loop {
            if cancelled() {
                return None;
            }
            if !*busy {
                *busy = true;
                return Some(Pass { gate: self });
            }
            let (guard, _) = self
                .free
                .wait_timeout(busy, Duration::from_millis(50))
                .unwrap_or_else(|poison| poison.into_inner());
            busy = guard;
        }
    }

    /// Take the gate only if it is free right now.
    pub(crate) fn try_enter(&self) -> Option<Pass<'_>> {
        let mut busy = lock(&self.busy);
        if *busy {
            return None;
        }
        *busy = true;
        Some(Pass { gate: self })
    }
}

/// Enter the extension's exclusive gate when it has one (gh #769 part 5).
pub(crate) fn enter(inner: &Inner) -> Result<Option<Pass<'_>>, CallError> {
    match &inner.gate {
        Some(gate) => gate
            .enter(|| inner.turn_cancel.load(Ordering::SeqCst))
            .ok_or(CallError::Cancelled)
            .map(Some),
        None => Ok(None),
    }
}

/// Try to enter without waiting.
pub(crate) fn try_enter(inner: &Inner) -> Option<Pass<'_>> {
    inner.gate.as_ref().and_then(Gate::try_enter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    // Verifies: gh #769 part 5 - a wait for the gate ends as cancelled when
    // Esc arrives, instead of waiting out the running call.
    #[test]
    fn a_waiting_caller_returns_cancelled_on_esc() {
        let gate = Arc::new(Gate::new());
        let other = gate.clone();
        let held = gate.try_enter().expect("free gate");
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let waiter =
            std::thread::spawn(move || other.enter(|| flag.load(Ordering::SeqCst)).is_some());
        std::thread::sleep(Duration::from_millis(80));
        cancelled.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !waiter.is_finished() {
            assert!(std::time::Instant::now() < deadline, "waiter did not wake");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !waiter.join().expect("waiter joins"),
            "cancelled, not entered"
        );
        drop(held);
    }
}
