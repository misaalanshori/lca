//! Explicit session identity for the call in progress (gh #661).
//!
//! The interface may have two live conversations at once: the tab the reader
//! is looking at and the tab whose turn is still running in the background.
//! Extension imports and host hooks used to answer from one ambient session
//! cell, which can only name one of them. A turn pins its owner here for the
//! duration of its work; an extension dispatch that hands work to another
//! thread captures the scope and re-enters it beside the guest call.
//!
//! The scope is a thread-local because the answer is about *this call*: a
//! background turn on its worker thread and a visible-tab command on the
//! interface thread must be able to see different owners at the same time.
//! It falls back to the host's current-session cell when no scope is set, so
//! single-session paths and embedders keep their old behaviour.

use std::cell::RefCell;

thread_local! {
    static SESSION_SCOPE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The session id pinned for the current thread, if any.
#[must_use]
pub fn current_session_scope() -> Option<String> {
    SESSION_SCOPE.with(|scope| scope.borrow().clone())
}

/// Restores the previous thread-local session scope when dropped.
pub struct SessionScopeGuard {
    previous: Option<String>,
}

impl SessionScopeGuard {
    /// Pin `id` for the current thread (or clear the scope for `None`),
    /// returning a guard that restores the previous value on drop.
    #[must_use]
    pub fn enter(id: Option<&str>) -> SessionScopeGuard {
        let previous = SESSION_SCOPE
            .with(|scope| scope.replace(id.filter(|id| !id.is_empty()).map(str::to_string)));
        SessionScopeGuard { previous }
    }
}

impl Drop for SessionScopeGuard {
    fn drop(&mut self) {
        SESSION_SCOPE.with(|scope| {
            *scope.borrow_mut() = self.previous.take();
        });
    }
}

/// Run `call` with `id` pinned as the session identity for this thread.
pub fn with_session_scope<R>(id: Option<&str>, call: impl FnOnce() -> R) -> R {
    let _guard = SessionScopeGuard::enter(id);
    call()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_scope_restores_on_drop_and_nests() {
        assert_eq!(current_session_scope(), None);
        with_session_scope(Some("s-a"), || {
            assert_eq!(current_session_scope().as_deref(), Some("s-a"));
            with_session_scope(Some("s-b"), || {
                assert_eq!(current_session_scope().as_deref(), Some("s-b"));
            });
            assert_eq!(current_session_scope().as_deref(), Some("s-a"));
        });
        assert_eq!(current_session_scope(), None);
    }

    #[test]
    fn a_scope_is_per_thread_and_an_empty_id_clears_it() {
        with_session_scope(Some("s-main"), || {
            let other = std::thread::spawn(|| current_session_scope());
            assert_eq!(other.join().expect("thread"), None);
            with_session_scope(Some(""), || assert_eq!(current_session_scope(), None));
            assert_eq!(current_session_scope().as_deref(), Some("s-main"));
        });
    }
}
