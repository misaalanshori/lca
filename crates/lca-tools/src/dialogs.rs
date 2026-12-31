//! The **loop-thread gate** (gh #124, extended by gh #627): the one predicate
//! that says "this thread may not ask a human anything".
//!
//! # Why it exists
//!
//! The interface dispatches a few calls on the **TUI's own thread**: a
//! `ui.render`, a `ui` interaction, a command's `invoke`. A modal opened from
//! there waits for the loop to answer it, and the loop is the thread that is
//! blocked - a self-deadlock that hangs the whole application. So the host wraps
//! those calls in [`without_dialogs`] and every prompt asks this module first.
//!
//! # Two paths, one rule (gh #627)
//!
//! Until gh #627 the gate covered only the `ui-dialogs` import (confirm, select,
//! input, questionnaire, notify). A guest on that thread could still reach the
//! **permission prompt** through `process.spawn`, `pty.spawn` or `net.request` -
//! a different import, the same wait, and the same deadlock. The predicate now
//! covers both, so a guest that asks for a capability it has not been granted gets
//! an immediate, recorded refusal instead of a hang.
//!
//! # RAII
//!
//! [`without_dialogs`] restores the previous value on **every** exit, including
//! an unwind: a bare `set(true)` / `set(false)` pair leaves the gate shut for the
//! rest of the thread's life if the guest panics through the wrapper, which turns
//! a deadlock into a permanently mute interface.
//!
//! The state is a thread-local because the question is about *this thread*: the
//! driver thread runs the interface's calls, the pool runs a turn's, and a fix
//! that made it global would silence every prompt in the process.

use std::cell::Cell;

thread_local! {
    /// Whether this thread is inside loop-thread dispatch.
    static FORBIDDEN: Cell<bool> = const { Cell::new(false) };
}

/// The refusal text both paths carry: what the guest can read, phrased as what to
/// do instead (ask from a tool or a hook), not as which subsystem refused.
pub const LOOP_THREAD_DENIAL: &str =
    "cannot ask a question while handling interface input; ask from a tool or hook instead.";

/// Whether prompts are forbidden on this thread.
#[must_use]
pub fn dialogs_forbidden() -> bool {
    FORBIDDEN.with(Cell::get)
}

/// Run `call` with prompts forbidden on this thread, restoring the previous state
/// however it exits.
pub fn without_dialogs<R>(call: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            FORBIDDEN.with(|forbidden| forbidden.set(self.0));
        }
    }
    let _restore = Restore(FORBIDDEN.with(|forbidden| forbidden.replace(true)));
    call()
}

/// Why a dialog may not be opened on this thread (gh #571).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DialogGateError {
    /// The call arrived on the interface's own thread.
    #[error(
        "cannot ask a question while handling interface input; ask from a tool or hook instead."
    )]
    LoopThread,
}

/// The gate every interactive path passes first: `Ok` when a human may be asked,
/// or the refusal a guest can carry back to the model.
///
/// A `Result` rather than a `bool` so an arm that forgets the check does not
/// compile when the value is used - the shape the ext-host's `ui-dialogs` gate
/// already has.
pub fn dialog_gate() -> Result<(), DialogGateError> {
    if dialogs_forbidden() {
        Err(DialogGateError::LoopThread)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #124, gh #627 - the gate refuses on a loop thread and allows
    // anywhere else, nests, and restores after an unwind.
    #[test]
    fn the_gate_refuses_inside_loop_dispatch_and_is_restored_afterwards() {
        assert!(dialog_gate().is_ok(), "a worker thread may ask");
        let refused = without_dialogs(dialog_gate);
        assert_eq!(refused, Err(DialogGateError::LoopThread));
        assert!(dialog_gate().is_ok(), "restored after the outer call");
        without_dialogs(|| {
            assert!(dialog_gate().is_err(), "inside dispatch");
            without_dialogs(|| assert!(dialog_gate().is_err(), "nested"));
            assert!(dialog_gate().is_err(), "and still inside the outer one");
        });
        assert!(dialog_gate().is_ok(), "restored again");
    }

    // Verifies: gh #627 - **an unwind restores the gate.** The old shared cell was
    // a bare `set(true)`/`set(false)` pair; a guest that panicked through the
    // wrapper left every later prompt on that thread refused, which is a silently
    // mute interface. `Drop` is the fix and this is the row that says so.
    #[test]
    fn an_unwind_inside_the_gate_restores_it() {
        let unwound = std::panic::catch_unwind(|| {
            without_dialogs(|| panic!("a guest panic through the wrapper"));
        });
        assert!(unwound.is_err(), "the panic propagated");
        assert!(
            dialog_gate().is_ok(),
            "the gate is open again after an unwind"
        );
    }
}
