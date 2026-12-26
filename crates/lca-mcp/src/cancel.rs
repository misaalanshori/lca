//! One bridge's cancellation generation (gh #730).
//!
//! A turn's `CancelFlag` is owned by the agent loop; the bridge is an
//! extension handle behind `ExtensionDispatch::interrupt`, so it keeps its own
//! generation: every `interrupt` moves it, and a turn records the generation
//! when it starts (`turn_started`). A call in that turn sees the difference and
//! releases itself, while a later turn starts equal again.
//!
//! Only calls use this. A server that is still connecting is not a turn's call,
//! so a cancel leaves its handshake alone.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// What the model and the log read for a cancelled call.
pub(crate) const CANCELLED: &str = "cancelled by the user";
/// How often a waiting thread looks at its flag.
pub(crate) const CANCEL_POLL: Duration = Duration::from_millis(25);
/// How long the HTTP cancel notice may take.
pub(crate) const CANCEL_NOTICE_TIMEOUT: Duration = Duration::from_secs(2);

/// Which calls of one bridge a cancel has reached.
#[derive(Default)]
pub(crate) struct CallCancels {
    /// Moved by every interrupt.
    generation: AtomicU64,
    /// The generation when the current turn started.
    turn: AtomicU64,
    /// Wakes async waiters when the generation moves.
    notify: tokio::sync::Notify,
}

impl CallCancels {
    /// Record an interrupt: every call of the current turn is now cancelled.
    pub(crate) fn interrupt(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Start a new turn at the current generation, forgetting old cancels.
    pub(crate) fn turn_started(&self) {
        self.turn
            .store(self.generation.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    /// A cancel landed since this turn started.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.generation.load(Ordering::SeqCst) != self.turn.load(Ordering::SeqCst)
    }

    /// Resolves on a cancel that lands after the turn this call belongs to
    /// started.
    pub(crate) async fn cancelled(&self) {
        let turn = self.turn.load(Ordering::SeqCst);
        loop {
            // Enable registers interest before the check, so a notify_waiters
            // landing between the check and the await is never missed.
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.generation.load(Ordering::SeqCst) != turn {
                return;
            }
            notified.await;
        }
    }
}

/// The JSON-RPC notice for request `id` (MCP 2025-11-25 cancellation).
pub(crate) fn cancel_notice(id: u64) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": id, "reason": CANCELLED},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_cancel_before_the_wait_is_not_lost() {
        let cancels = CallCancels::default();
        cancels.turn_started();
        cancels.interrupt();
        // The wait is created after the cancel: it must return without another
        // wake-up ever arriving.
        tokio::time::timeout(Duration::from_millis(100), cancels.cancelled())
            .await
            .expect("a cancel that already landed resolves at once");
        assert!(cancels.is_cancelled());
    }

    #[tokio::test]
    async fn a_new_turn_forgets_the_old_cancel() {
        let cancels = CallCancels::default();
        cancels.turn_started();
        cancels.interrupt();
        assert!(cancels.is_cancelled());
        cancels.turn_started();
        assert!(!cancels.is_cancelled());
        let wait = cancels.cancelled();
        tokio::pin!(wait);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut wait)
                .await
                .is_err(),
            "a new turn's wait does not end on the previous turn's cancel"
        );
        cancels.interrupt();
        tokio::time::timeout(Duration::from_millis(100), wait)
            .await
            .expect("the new turn's own interrupt ends it");
    }
}
