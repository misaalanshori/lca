//! The cancellation rule (gh #627): a wait is cancelled by a cancel that lands
//! **while it waits**, and a blocking host wait must observe that within
//! NFR-29's window. Gh #629 split this out of `mod.rs` for the ceiling;
//! behaviour and every caller path are unchanged.

use super::*;

/// Resolve once `generation` has moved past `seen` (gh #627).
///
/// The capability engine's cancellation used to be a single latched flag, so a
/// `net` wait that started *after* a cancel was cancelled too - the same
/// extension-wide latch the host's call scopes replace, and the reason a
/// post-turn hook's completion import failed with "request cancelled by the
/// user" until the next chat turn. A wait is cancelled by a cancel that lands
/// while it waits, which is what a generation compares.
///
/// `notify_waiters` wakes every registered waiter (gh #686), and the
/// generation is re-checked after registering, so a cancel that lands before a
/// wait registers is still seen and a stale wake is harmless.
async fn wait_cancelled_since(
    generation: &std::sync::atomic::AtomicU64,
    notify: &tokio::sync::Notify,
    seen: u64,
) {
    loop {
        if generation.load(std::sync::atomic::Ordering::SeqCst) != seen {
            return;
        }
        let notified = notify.notified();
        if generation.load(std::sync::atomic::Ordering::SeqCst) != seen {
            return;
        }
        notified.await;
    }
}

impl Capabilities {
    /// Run a future under the engine's cancellation rule and an optional stop
    /// flag (gh #627, gh #767). The future is dropped when either fires, which
    /// aborts the in-flight request.
    ///
    /// Gh #627: **the cancel that matters is the one that lands while this wait
    /// runs.** The generation is read before the future is polled, so a cancel
    /// from an earlier call does not cancel a request that starts afterwards.
    pub(super) fn or_cancelled<'a, F: std::future::Future + 'a>(
        &'a self,
        stop: Option<&'a crate::CancelFlag>,
        future: F,
    ) -> impl std::future::Future<Output = Result<F::Output, CapabilityError>> + 'a {
        // Gh #627: **the cancel that matters is the one that lands while this
        // wait runs.** The generation is read here, before the future is polled,
        // so a cancel from an earlier call (a turn the user already stopped) does
        // not cancel a request that starts afterwards. The condition reads the
        // time the *extension* is cancelled, not the call site - and the latch
        // (`self.cancelled`) is left alone for the native pollers.
        let generation = self.cancelled_generation.clone();
        let seen = generation.load(std::sync::atomic::Ordering::SeqCst);
        let notify = self.cancelled_notify.clone();
        async move {
            tokio::select! {
                biased;
                () = wait_cancelled_since(&generation, &notify, seen) => {
                    Err(CapabilityError::Io("request cancelled by the user".into()))
                }
                () = async {
                    match stop {
                        Some(stop) => stop.wait_cancelled().await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    Err(CapabilityError::Io("request stopped".into()))
                }
                output = future => Ok(output),
            }
        }
    }

    /// Drive a future, but return as soon as this extension is cancelled
    /// instead of waiting it out (NFR-29 for `net` waits: a hung request
    /// must return within the polling window). The future is dropped on
    /// cancellation, which aborts the in-flight request.
    pub(super) fn drive_cancellable<F: std::future::Future>(
        &self,
        stop: Option<&crate::CancelFlag>,
        future: F,
    ) -> Result<F::Output, CapabilityError> {
        Self::drive(self.or_cancelled(stop, future))
    }

    /// Drive one future through the engine's cancellation rule (gh #627).
    ///
    /// A thin public door onto `drive_cancellable`, which is crate-private: the
    /// rule ("a wait is ended by a cancel that lands while it waits") is about the
    /// engine, and the row that pins it lives outside this crate.
    pub fn drive_cancellable_probe<F: std::future::Future>(
        &self,
        future: F,
    ) -> Result<F::Output, CapabilityError> {
        self.drive_cancellable(None, future)
    }

    /// Signal that this extension's in-flight work is cancelled. Blocking
    /// host waits poll this so a cancelled turn returns within the NFR-29
    /// window instead of waiting out their window. Called from the host's
    /// interrupt path (a WASM epoch bump cannot reach a blocked host call).
    pub fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::SeqCst);
        // Gh #627: the generation is what a *wait* is cancelled by; the flag
        // stays for the native callers that poll `is_cancelled`.
        self.cancelled_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // Wake every wait blocked on the notify (gh #686): one engine can
        // have several network waits running (two MCP servers, for example),
        // and `notify_one` woke only one of them, leaving the rest to sit out
        // their timeout. The waiter registers its `Notified` before re-reading
        // the generation, and tokio promises that waiter sees `notify_waiters`.
        self.cancelled_notify.notify_waiters();
    }

    /// The cancellation generation (gh #627): bumped by every `cancel()`, read
    /// by a wait that wants to know whether a cancel landed *after* it started.
    pub fn cancel_generation(&self) -> u64 {
        self.cancelled_generation
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether [`Capabilities::cancel`] fired for the current work.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Clear the cancellation a finished turn left behind: a new turn
    /// starts clean, so this turn's blocking waits and the host's store
    /// deadline see this turn's state only (FR-CONC-1, the turn
    /// boundary that `Dispatch::turn_started` calls).
    pub fn reset_cancellation(&self) {
        self.cancelled
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}
