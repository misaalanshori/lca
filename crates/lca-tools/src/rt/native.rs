//! Tokio-backed implementations of [`crate::rt`] (gh #688). Native behaviour
//! is unchanged from the capability drive seam this moved out of.

use std::future::Future;
use std::sync::OnceLock;
use std::time::Duration;

use super::{Blocking, BlockingInner, Elapsed};

/// The runtime capability calls fall back to when no ambient runtime exists.
static SHARED_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// The process-long runtime for capability work that outlives a call.
#[allow(clippy::expect_used)] // startup-fatal: a capability runtime that cannot start leaves no host calls runnable.
pub(crate) fn shared_runtime() -> &'static tokio::runtime::Runtime {
    SHARED_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("capability runtime")
    })
}

/// Drive a future to completion from a host call. Capability calls
/// run on a blocking thread (or a plain thread outside any runtime),
/// never inside a runtime poll, so the ambient-handle path is always
/// legal there (ADR-0014's blocking-region rule). Outside any runtime,
/// one process-long shared runtime drives the call: a live HTTP
/// connection's background task must outlive the call that opened it,
/// or a streaming body reader finds the connection dead on its second
/// read (which is exactly what a throwaway runtime per call did).
///
/// # Three caller shapes, and the one that used to panic (gh #476)
///
/// To be precise about `block_on` on an ambient handle: it is legal from a
/// **worker** thread and from a **`block_on` frame**, and it panics from
/// inside a **poll**. `Handle::try_current()` succeeds in all three, so the
/// old code could not tell them apart; it documented the gap as an assumption
/// ("callers already inside an async poll would panic") rather than checking
/// it, and a TUI callback broke the assumption: `/mcp` → Sign in ran inside
/// `main`'s `Runtime::block_on` poll and killed the session.
///
/// `block_in_place` closes the poll case on a **multi-threaded** runtime: it
/// re-enters a blocking region (tokio's own documented pairing), works from a
/// poll *and* a worker thread, and - the part that matters - stays on the
/// **ambient** runtime, so a connection's background task is not orphaned.
///
/// It cannot be used unconditionally, though: `block_in_place` **panics** on a
/// current-thread runtime, where the old plain `block_on` is exactly right
/// (that runtime's only thread is running the frame, so a nested `block_on`
/// is not a poll). `tui/runner.rs` drives each turn on one of those, so both
/// branches are live paths - which is why the flavour is checked rather than
/// guessed.
pub fn block_on<F: Future>(future: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| handle.block_on(future))
        }
        Ok(handle) => handle.block_on(future),
        Err(_) => shared_runtime().handle().block_on(future),
    }
}

/// Run blocking work on the blocking pool, started now.
pub fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Blocking<T> {
    Blocking {
        inner: BlockingInner::Native(tokio::task::spawn_blocking(work)),
    }
}

/// Sleep for `duration`; the timer starts when the future is first polled.
pub async fn sleep(duration: Duration) {
    tokio::time::sleep(duration).await;
}

/// Run `future` with a time limit.
pub async fn timeout<F: Future>(limit: Duration, future: F) -> Result<F::Output, Elapsed> {
    tokio::time::timeout(limit, future)
        .await
        .map_err(|_| Elapsed)
}

/// Let pending runtime events run, when the runtime has any. Native needs
/// no yield.
pub fn checkpoint() {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rt::WorkPanicked;

    // Verifies: gh #688 - the native timeout reports Elapsed after its limit.
    #[test]
    fn native_timeout_reports_elapsed() {
        let result = block_on(timeout(
            Duration::from_millis(5),
            std::future::pending::<()>(),
        ));
        assert_eq!(result, Err(Elapsed));
    }

    // Verifies: gh #688 - native blocking maps a panic to WorkPanicked.
    #[test]
    fn native_blocking_maps_a_panic_to_work_panicked() {
        let result = block_on(async { blocking(|| -> u8 { panic!("boom") }).await });
        assert_eq!(result, Err(WorkPanicked));
    }

    // Verifies: gh #688 - native sleep finishes and a timeout does not fire.
    #[test]
    fn native_sleep_finishes_within_a_timeout() {
        let result = block_on(timeout(
            Duration::from_secs(1),
            sleep(Duration::from_millis(1)),
        ));
        assert_eq!(result, Ok(()));
    }
}
