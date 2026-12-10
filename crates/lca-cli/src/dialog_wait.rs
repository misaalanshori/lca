//! The one wait a frontend does for a human-facing answer (gh #634, gh #635,
//! gh #407 §4.8).
//!
//! Three things can end the wait and only one of them is an answer: the human
//! (or the client) replies, the frontend goes away, or the asker's deadline
//! passes. The first returns the value; the other two return `None`, and every
//! caller answers its denied value - [`lca_protocol::UiDialog::denied`] or
//! [`lca_permissions::Decision::Denied`].
//!
//! It lives here, shared by the interface's dialog bridge and the RPC bridge,
//! because both block a worker thread on the same shape - not in
//! `lca-permissions` (which cannot name [`lca_tools::CancelFlag`] without a
//! dependency cycle, since `lca-tools` depends on *it*) and not in a
//! frontend-specific module, where the second copy would eventually disagree
//! about what a give-up means. The copy that disagrees is the orphaned
//! question: a worker still holding the prompt's lock after its asker has gone.
//!
//! The poll is 50 ms. That is imperceptible to a human deciding, and short
//! enough that a `SIGHUP` with a modal open exits at once and a timed-out
//! caller unwinds in bounded time.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use lca_tools::CancelFlag;

/// How long one poll of the release conditions waits before looking again.
const POLL: Duration = Duration::from_millis(50);

/// Wait for an answer, giving up when `shutdown` is cancelled (gh #635).
///
/// The shipped wait was a bare `recv()`. A teardown that joins a worker blocked
/// here deadlocks: the only thread that could answer is the one joining.
/// `None` means "cancelled".
pub(crate) fn wait_for_answer<T>(response: &Receiver<T>, shutdown: &CancelFlag) -> Option<T> {
    wait_for_answer_until(response, shutdown, None)
}

/// The same wait, also giving up at the **asker's** deadline (gh #634).
///
/// A call that bounds its own work (a tool with a timeout) must not leave this
/// wait holding the prompt's lock for the rest of the session; past its deadline
/// the answer it would receive has no reader left. `None` means "cancelled or
/// given up", which both callers answer `Denied` - the decision the worker
/// records.
pub(crate) fn wait_for_answer_until<T>(
    response: &Receiver<T>,
    shutdown: &CancelFlag,
    deadline: Option<Instant>,
) -> Option<T> {
    loop {
        if shutdown.is_cancelled() || deadline.is_some_and(|d| Instant::now() >= d) {
            return None;
        }
        match response.recv_timeout(POLL) {
            Ok(answer) => return Some(answer),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #634/#635 - the three ways the wait ends, in one place: an
    // answer returns it; a cancelled frontend and an expired deadline both
    // return `None` without blocking the rest of the way. The row exists
    // because this helper is now shared by two frontends, so a change here is a
    // change to both.
    #[test]
    fn the_wait_ends_on_an_answer_a_shutdown_or_a_deadline() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let open = CancelFlag::new();
        tx.send("answered").expect("send");
        assert_eq!(
            wait_for_answer(&rx, &open),
            Some("answered"),
            "an answer is returned as it is"
        );

        let (_tx, rx) = std::sync::mpsc::sync_channel::<u8>(1);
        let cancelled = CancelFlag::new();
        cancelled.cancel();
        let started = Instant::now();
        assert_eq!(
            wait_for_answer(&rx, &cancelled),
            None,
            "a teardown gives up"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a cancelled frontend is noticed on the first poll, not after the deadline"
        );

        // An expired deadline must give up **instead of waiting**, and "did not
        // give up" is indistinguishable from "is still waiting" without a bound:
        // the call runs on a worker so a mutant that drops the deadline check
        // fails this assertion in two seconds rather than hanging until the
        // harness kills it (which the mutation gate reports as a timeout, not a
        // kill).
        let (_tx, rx) = std::sync::mpsc::sync_channel::<u8>(1);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(wait_for_answer_until(
                &rx,
                &CancelFlag::new(),
                Some(Instant::now()),
            ));
        });
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(2)),
            Ok(None),
            "an expired deadline gives up at once"
        );
    }

    // Verifies: gh #635 - a dropped sender is a frontend that went away, so the
    // wait returns `None` instead of waiting out the poll.
    #[test]
    fn a_disconnected_channel_gives_up() {
        let (tx, rx) = std::sync::mpsc::sync_channel::<u8>(1);
        drop(tx);
        assert_eq!(wait_for_answer(&rx, &CancelFlag::new()), None);
    }
}
