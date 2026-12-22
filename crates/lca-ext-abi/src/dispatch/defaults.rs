//! Default bodies for the host-install and turn-boundary methods on
//! [`ExtensionDispatch`](super::ExtensionDispatch) (gh #171 slice 6 split).
//!
//! These are trait items, so they must live in the trait's expansion; this
//! macro keeps `dispatch.rs` under the gh #551 `<600` line guard while keeping
//! the public trait and every default unchanged.

macro_rules! extension_dispatch_defaults {
    () => {
        /// Force a running call to trap: Wasmtime epoch interruption for
        /// WASM handles (FR-CONC-1), a no-op for native code that shares
        /// the caller's cancellation flag.
        fn interrupt(&self) {}

        /// Install the turn's nested-completion backend (#49): the turn
        /// wraps it in `lca_tools::SharedBackend` because this contract
        /// cannot name the backend type. Hosts with a capability engine
        /// install where empty (compaction keeps its own); the default
        /// ignores it, so handles without that machinery keep today's
        /// shape (their tools cannot complete, exactly as before).
        fn set_completion_backend(
            &self,
            _backend: &std::sync::Arc<dyn std::any::Any + Send + Sync>,
        ) {
        }

        /// Install the session-turn feed a command guest may read (gh #354,
        /// ADR-0052), type-free like [`set_completion_backend`](Self::set_completion_backend):
        /// the host wraps it in `lca_tools::SharedTurns` and a capable handle
        /// downcasts it back; the default ignores it (import answers empty).
        fn set_turn_source(&self, _turns: &std::sync::Arc<dyn std::any::Any + Send + Sync>) {}

        /// Install the branch-scoped UI-state source (gh #407 §4.7), type-free like
        /// [`set_turn_source`](Self::set_turn_source); default ignores it.
        fn set_ui_state_source(&self, _state: &std::sync::Arc<dyn std::any::Any + Send + Sync>) {}

        /// Install the session-control source (gh #135), type-free like
        /// [`set_turn_source`](Self::set_turn_source): the host wraps it in
        /// `lca_tools::SharedSessionControl` and a capable handle downcasts it back.
        fn set_session_control_source(
            &self,
            _source: &std::sync::Arc<dyn std::any::Any + Send + Sync>,
        ) {
        }

        /// Install the screen/keys source (gh #168), type-free like
        /// [`set_turn_source`](Self::set_turn_source): the host wraps it in
        /// `lca_tools::SharedScreen` and a capable handle downcasts it back.
        fn set_screen_source(&self, _source: &std::sync::Arc<dyn std::any::Any + Send + Sync>) {}

        /// Start-of-turn bookkeeping on the host side: clear the
        /// cancellation `interrupt` left behind, so the next turn's first
        /// call is not pre-cancelled by the previous turn's cancel
        /// (FR-CONC-1). Called once per turn, before that turn's work.
        fn turn_started(&self) {}
    };
}
pub(super) use extension_dispatch_defaults;
