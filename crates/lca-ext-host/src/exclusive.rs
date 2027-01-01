//! One call at a time for an extension whose manifest sets `exclusive`
//! (gh #769 part 5, FR-EXT-14).

use super::*;
use std::sync::Condvar;
use std::time::Duration;

/// A one-permit gate: [`Gate::enter`] waits for the running call, while
/// [`Gate::try_enter`] never waits (used by spec discovery so the interface
/// does not block behind a page load).
pub(crate) struct Gate {
    running: Mutex<Option<String>>,
    free: Condvar,
}

/// A held permit; dropping it frees the gate for the next caller.
pub(crate) struct Pass<'a> {
    gate: &'a Gate,
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        *lock(&self.gate.running) = None;
        self.gate.free.notify_one();
    }
}

impl Gate {
    /// A free gate.
    pub(crate) fn new() -> Gate {
        Gate {
            running: Mutex::new(None),
            free: Condvar::new(),
        }
    }

    /// Wait for the running call, or refuse a nested call of the same
    /// extension (gh #769: it would wait for itself). `None` when the turn is
    /// cancelled first.
    pub(crate) fn enter(
        &self,
        cancelled: impl Fn() -> bool,
        call_id: &str,
        parent: Option<&str>,
    ) -> Result<Pass<'_>, CallError> {
        let mut running = lock(&self.running);
        loop {
            if cancelled() {
                return Err(CallError::Cancelled);
            }
            match running.as_deref() {
                None => {
                    *running = Some(call_id.to_string());
                    return Ok(Pass { gate: self });
                }
                Some(current) => {
                    if let Some(parent) = parent
                        && (parent == current || parent.starts_with(&format!("{current}/")))
                    {
                        return Err(CallError::InvalidArguments(
                            "this extension runs one call at a time, so one of its tools cannot call another of its own tools"
                                .to_string(),
                        ));
                    }
                }
            }
            let (guard, _) = self
                .free
                .wait_timeout(running, Duration::from_millis(50))
                .unwrap_or_else(|poison| poison.into_inner());
            running = guard;
        }
    }

    /// Take the gate only if it is free right now.
    pub(crate) fn try_enter(&self) -> Option<Pass<'_>> {
        let mut running = lock(&self.running);
        if running.is_some() {
            return None;
        }
        *running = Some(String::new());
        Some(Pass { gate: self })
    }
}

/// Enter the extension's exclusive gate when it has one (gh #769 part 5).
pub(crate) fn enter<'a>(
    inner: &'a Inner,
    call_id: &str,
    parent: Option<&str>,
) -> Result<Option<Pass<'a>>, CallError> {
    match &inner.gate {
        Some(gate) => gate
            .enter(
                || inner.turn_cancel.load(Ordering::SeqCst),
                call_id,
                parent,
            )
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
            std::thread::spawn(move || other.enter(|| flag.load(Ordering::SeqCst), "waiter", None).is_ok());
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
