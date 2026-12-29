//! Per-call cancellation scopes (gh #627, `SM-HOST-02`).
//!
//! # The defect this replaces
//!
//! Cancellation used to be **extension-global**: `interrupt()` set
//! `Inner::interrupted` and bumped the engine epoch, `arm()` bumped the epoch
//! again on *every* checkout while that flag stood, and only `turn_started()` -
//! which the next LLM turn calls - cleared it. So a cancelled turn bricked every
//! world that is not a turn: UI renders trapped at 60 Hz, slash commands,
//! `/model`, `/login`, `on_post_turn_end`, `on_session_close` and inbound
//! `serve-http` all failed until the user started a new turn.
//!
//! # The shape
//!
//! A checkout takes a [`CallScope`]: its own generation (the extension's
//! monotonic call counter), the engine epoch it armed against, its kind, and its
//! own `cancelled` bit.
//!
//! * [`Inner::interrupt`](crate::Inner) marks **the turn-scoped scopes that are
//!   live at that instant**, then bumps the epoch once. A call that was running
//!   traps; a call that starts later starts clean, because the deadline it arms
//!   is installed from the epoch it saw and the epoch it saw is already past any
//!   bump this scope did not see.
//! * A scope **finishes** when its call returns - success, error, or trap - and
//!   finishing clears its own bit. Nothing is left for the next call to inherit.
//! * [`CallKind::Turn`] and [`CallKind::OutOfTurn`] are the one distinction the
//!   latch needed and the global flag could not make: a cancel is a statement
//!   about *the turn*, so a **turn-scoped** call that starts while the turn is
//!   cancelled must abort (the cancel raced call setup - the 2026-10-01 Windows
//!   hang), while an **out-of-turn** call - a UI render, a slash command, an
//!   inbound `serve-http` request, `/model`'s model listing, a login - must run.
//!
//! # Why the epoch is still the mechanism
//!
//! An epoch bump is what reaches a guest mid-execution; a flag cannot, because
//! wasm never observes host memory. What changed is the *deadline callback*: a
//! store now answers `Interrupt` only if **its own scope** is cancelled, and
//! `Continue(1)` otherwise. So a bump no longer traps a sibling call on the same
//! extension either - the "sibling assassination" row of gh #627's matrix - and
//! the trap still arrives at the next guest checkpoint, which is what FR-CONC-1
//! asks for.
//!
//! # What `turn_started` still owns
//!
//! The turn boundary no longer clears a latch (there is none); it clears the
//! **turn's** own cancellation record - [`Inner::turn_cancel`](crate::Inner) -
//! so a turn that starts after a cancelled one cannot inherit it, and it resets
//! the capability engine's cancellation for native handles (gh #97). That is all
//! it owns now; a scope's own bit dies with the scope.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use wasmtime::UpdateDeadline;

/// What a call is part of, for cancellation purposes (gh #627).
///
/// Not a property of the *world*: the `provider` world serves both a turn's
/// streaming completion ([`CallKind::Turn`]) and `/model`'s listing plus the
/// login flow ([`CallKind::OutOfTurn`]). It is the call site that knows, so the
/// call site says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallKind {
    /// Part of a turn's work: a cancel aborts it, including one that starts
    /// while the turn is already cancelled.
    Turn,
    /// Not part of a turn (an interface render, a slash command, an inbound
    /// HTTP request, model listing, login): a cancel leaves it alone.
    OutOfTurn,
}

impl CallKind {
    fn is_turn(self) -> bool {
        matches!(self, CallKind::Turn)
    }
}

/// One guest call's cancellation scope.
pub(crate) struct CallScope {
    /// The extension's monotonic call counter at checkout: the scope's identity,
    /// and what a diagnostic row reads to tell two calls apart.
    generation: u64,
    /// The kind the call site declared.
    kind: CallKind,
    /// The engine epoch this call armed against. The deadline is installed as
    /// `armed_epoch + 1`, so a bump that happened *before* this line cannot
    /// reach the call.
    armed_epoch: u64,
    /// Set by `interrupt()` while this scope was live, or inherited at checkout
    /// by a turn-scoped call when the turn was already cancelled.
    ///
    /// The epoch callback is the only reader, and it reads the *store's own*
    /// scope: that is what makes a cancel reach the call it named instead of
    /// every call the extension has.
    cancelled: AtomicBool,
    /// When the cancel landed on this scope (gh #769 part 4): `None` for an
    /// inherited cancel, which is stopped at once with no grace.
    cancelled_at: Mutex<Option<Instant>>,
    /// The engine this call's handles belong to (gh #629 §3): the scope's `Drop`
    /// releases them when the call **traps**, because a trapped store is dropped
    /// without a checkin and the handles it created would otherwise outlive the
    /// extension's session.
    caps: std::sync::Arc<lca_tools::Capabilities>,
    /// The call returned normally and its handles are the guest's to keep. Set by
    /// `LiveScopes::finish`; a scope that reaches `Drop` without it trapped.
    finished: AtomicBool,
}

impl std::fmt::Debug for CallScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallScope")
            .field("generation", &self.generation)
            .field("kind", &self.kind)
            .field("armed_epoch", &self.armed_epoch)
            .field("cancelled", &self.cancelled.load(Ordering::SeqCst))
            .field("finished", &self.finished.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl CallScope {
    /// The scope's generation: the call's identity, and the handle owner it stamps
    /// (gh #629 §3).
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether this call has been cancelled.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Record that the call returned normally (gh #629 §3).
    pub(crate) fn finish(&self) {
        self.finished.store(true, Ordering::SeqCst);
    }
}

/// A call that ends without a checkin trapped (or was force-evicted), so the
/// handles it created are released (gh #629 §3).
///
/// This is the only place the drain can live: the store is the scope's last strong
/// owner, and a trap's whole observable effect is "the store is dropped and
/// `checkin` never runs". One `Drop` covers every world's trap path without a
/// guard a new call site could forget.
impl Drop for CallScope {
    fn drop(&mut self) {
        if !self.finished.load(Ordering::SeqCst) {
            self.caps.release_handles_owned_by(self.generation);
        }
    }
}

/// What a store does when its epoch deadline is reached (gh #627).
///
/// The one decision the whole fix rests on: a bump traps a call **only when that
/// call's own scope is cancelled**, and every other live call continues. A named
/// function rather than a closure so the rule is testable on its own - a store's
/// callback needs a Store, and a Store needs a loaded component.
pub(crate) fn deadline_action(scope: Option<&CallScope>, grace: Duration) -> UpdateDeadline {
    match scope {
        Some(scope) if scope.is_cancelled() => {
            let at = *scope.cancelled_at.lock().unwrap_or_else(|p| p.into_inner());
            match at {
                Some(at) if at.elapsed() < grace => UpdateDeadline::Continue(1),
                _ => UpdateDeadline::Interrupt,
            }
        }
        // No scope is the window between a store's construction and its first
        // `arm`, where no guest code runs.
        _ => UpdateDeadline::Continue(1),
    }
}

/// The scopes one extension has live right now.
///
/// A `Weak` list, pruned on every checkout and cancel: a store that is dropped
/// on a trap never reports its scope finished, and a strong list would keep that
/// scope (and the extension's call record) alive for the life of the process.
/// With a weak list the scope dies with the store that held it, and pruning is
/// the only bookkeeping there is.
#[derive(Debug, Default)]
pub(crate) struct LiveScopes {
    live: Mutex<Vec<Weak<CallScope>>>,
    /// The extension's call counter, one increment per checkout.
    next_generation: AtomicU64,
    /// The epoch the most recent scope armed against, for the diagnostic that
    /// says *which* epoch a call installed its deadline from (gh #627).
    last_armed: AtomicU64,
}

impl LiveScopes {
    /// Take a scope for one checkout: the next generation, the epoch read from
    /// `epoch_now`, and `cancelled` when the call is turn-scoped and the turn is
    /// already cancelled.
    ///
    /// The scope is registered **before** it is returned, so an `interrupt()`
    /// that lands after this line marks it and an `interrupt()` that landed
    /// before it does not - which is the whole semantic: a cancel acts on the
    /// calls it found running.
    pub(crate) fn begin(
        &self,
        kind: CallKind,
        turn_cancelled: bool,
        epoch_now: impl FnOnce() -> u64,
        caps: std::sync::Arc<lca_tools::Capabilities>,
    ) -> Arc<CallScope> {
        let generation = self.next_generation.fetch_add(1, Ordering::SeqCst);
        let inherited = kind.is_turn() && turn_cancelled;
        let scope = Arc::new(CallScope {
            generation,
            kind,
            armed_epoch: epoch_now(),
            cancelled: AtomicBool::new(inherited),
            cancelled_at: Mutex::new(None),
            caps,
            finished: AtomicBool::new(false),
        });
        self.last_armed.store(scope.armed_epoch, Ordering::SeqCst);
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.retain(|scope| scope.strong_count() > 0);
        live.push(Arc::downgrade(&scope));
        scope
    }

    /// Mark every live **turn-scoped** call, and say whether any was marked.
    ///
    /// Out-of-turn calls are left alone on purpose: a UI render that happens to
    /// be running while the user cancels a turn is not the turn's work, and
    /// trapping it is a frame the interface loses for no reason.
    pub(crate) fn cancel_turn_calls(&self) -> usize {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.retain(|scope| scope.strong_count() > 0);
        let mut marked = 0;
        for scope in live.iter().filter_map(Weak::upgrade) {
            if scope.kind.is_turn() {
                scope.cancelled.store(true, Ordering::SeqCst);
                *scope.cancelled_at.lock().unwrap_or_else(|p| p.into_inner()) =
                    Some(Instant::now());
                marked += 1;
            }
        }
        marked
    }

    /// Finish one call: mark it completed (so its `Drop` does not drain handles)
    /// and drop its entry from the live list.
    ///
    /// The cancelled bit is not cleared on the way out - the scope is about to
    /// be dropped, and a bit that can still be read by a stale reader is not a
    /// thing any caller holds. What matters is that the *list* forgets it: a
    /// cancel that runs after this moment cannot mark a call that is over.
    pub(crate) fn finish(&self, scope: &CallScope) {
        // Gh #629 §3: the call returned, so its handles are its own to keep. This
        // must happen before the scope drops, or every successful call would drain
        // what it deliberately left open.
        scope.finish();
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.retain(|weak| {
            weak.upgrade()
                .is_some_and(|live| live.generation != scope.generation)
        });
    }

    /// The engine epoch the most recent checkout armed against.
    pub(crate) fn last_armed_epoch(&self) -> u64 {
        self.last_armed.load(Ordering::SeqCst)
    }

    /// How many scopes are live: the diagnostic a row reads instead of guessing.
    pub(crate) fn live_count(&self) -> usize {
        let live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        live.iter().filter(|scope| scope.strong_count() > 0).count()
    }
}

#[cfg(test)]
mod tests {
    //! The two rules a guest cannot be made to demonstrate, tested on the
    //! mechanism itself: the kind filter (no fixture can hold an out-of-turn call
    //! open long enough to be live across a cancel) and the deadline decision (a
    //! store's callback needs a loaded component).
    use super::*;

    /// A bare engine for the scope unit rows: they exercise the scope mechanism,
    /// not a capability, so empty grants and paths that are never touched are
    /// enough. The engine is what a trapped call would drain handles from.
    fn caps() -> std::sync::Arc<lca_tools::Capabilities> {
        use std::path::PathBuf;
        std::sync::Arc::new(lca_tools::Capabilities::new(
            "scope-unit",
            lca_tools::CapabilityGrants::default(),
            lca_permissions::ScopeRoots {
                workspace: PathBuf::from("/nonexistent/workspace"),
                private: PathBuf::from("/nonexistent/private"),
                home_config: PathBuf::from("/nonexistent/config"),
                temp: PathBuf::from("/nonexistent/tmp"),
                state_dir: PathBuf::from("/nonexistent/state"),
            },
            std::sync::Arc::new(std::sync::Mutex::new(
                lca_permissions::SharedPrompt::default(),
            )),
            std::sync::Arc::new(std::sync::Mutex::new(lca_permissions::GrantStore::empty())),
            PathBuf::from("/nonexistent/workspace"),
            None,
        ))
    }

    // Verifies: gh #627 - **a cancel marks turn scopes and leaves out-of-turn
    // ones alone.** Marking every scope is the "sibling assassination" row of the
    // issue: a UI render or an inbound request that happens to be running while
    // the user cancels a turn is not the turn's work.
    #[test]
    fn a_cancel_marks_turn_scopes_and_leaves_out_of_turn_ones_alone() {
        let live = LiveScopes::default();
        let turn = live.begin(CallKind::Turn, false, || 7, caps());
        let out = live.begin(CallKind::OutOfTurn, false, || 7, caps());
        assert_eq!(live.cancel_turn_calls(), 1, "one live turn call, one mark");
        assert!(turn.is_cancelled());
        assert!(
            !out.is_cancelled(),
            "the out-of-turn call is not the turn's"
        );
        assert_eq!(live.live_count(), 2);

        // Finishing forgets them: a cancel after this marks nothing.
        live.finish(&turn);
        live.finish(&out);
        assert_eq!(live.live_count(), 0);
        assert_eq!(live.cancel_turn_calls(), 0, "nothing left to mark");
    }

    // Verifies: gh #627 - **a turn call that starts while the turn is cancelled
    // inherits the cancel, an out-of-turn call does not.** This is the half that
    // keeps the 2026-10-01 hang fixed: a cancel that races a turn call's setup
    // still reaches the call.
    #[test]
    fn only_a_turn_call_inherits_a_pending_turn_cancel() {
        let live = LiveScopes::default();
        let turn = live.begin(CallKind::Turn, true, || 7, caps());
        let out = live.begin(CallKind::OutOfTurn, true, || 7, caps());
        assert!(turn.is_cancelled(), "the turn's own work aborts");
        assert!(!out.is_cancelled(), "everything else runs");
    }

    // Verifies: gh #627 - **the epoch's verdict is the call's, not the engine's.**
    // A bump reaches every store armed with a deadline; the callback answers for
    // the scope that store is running. `Continue(1)` is what makes a bump
    // harmless to a sibling, and `Interrupt` is what keeps FR-CONC-1's trap.
    #[test]
    fn the_deadline_answer_is_the_calls_own_cancellation() {
        let live = LiveScopes::default();
        let live_call = live.begin(CallKind::Turn, false, || 1, caps());
        assert!(
            matches!(
                deadline_action(Some(&live_call), Duration::ZERO),
                UpdateDeadline::Continue(1)
            ),
            "an uncancelled call continues past the bump"
        );
        assert!(
            matches!(
                deadline_action(None, Duration::ZERO),
                UpdateDeadline::Continue(1)
            ),
            "and a store with no scope yet is not cancelled either"
        );
        live.cancel_turn_calls();
        assert!(
            matches!(
                deadline_action(Some(&live_call), Duration::ZERO),
                UpdateDeadline::Interrupt
            ),
            "a cancelled one traps"
        );
    }
    // Verifies: gh #769 part 4 - a cancelled scope answers Continue(1)
    // during its grace and Interrupt after it; an inherited cancel has no
    // timestamp and stops at once.
    #[test]
    fn a_cancelled_scope_gets_its_grace_then_interrupts() {
        let live = LiveScopes::default();
        let call = live.begin(CallKind::Turn, false, || 1, caps());
        live.cancel_turn_calls();
        assert!(
            matches!(
                deadline_action(Some(&call), Duration::from_secs(60)),
                UpdateDeadline::Continue(1)
            ),
            "a wide grace keeps the call running"
        );
        assert!(
            matches!(
                deadline_action(Some(&call), Duration::ZERO),
                UpdateDeadline::Interrupt
            ),
            "zero grace interrupts at once"
        );
        let inherited = live.begin(CallKind::Turn, true, || 1, caps());
        assert!(
            matches!(
                deadline_action(Some(&inherited), Duration::from_secs(60)),
                UpdateDeadline::Interrupt
            ),
            "an inherited cancel starts with no grace"
        );
    }

    /// A bare engine with process spawn granted, for the handle-ownership row.
    #[cfg(unix)]
    fn process_caps(name: &str) -> std::sync::Arc<lca_tools::Capabilities> {
        use lca_permissions::{
            Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
        };
        struct Allow;
        impl PermissionPrompt for Allow {
            fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
                Decision::Always
            }
            fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
                true
            }
        }
        let root = lca_testkit::scratch_path(name);
        std::fs::create_dir_all(root.join("project")).expect("mkdir");
        let grants = lca_tools::CapabilityGrants {
            process: true,
            fs_declared: true,
            fs: vec![ScopeGrant {
                scope: "workspace",
                mode: FsMode::ReadWrite,
            }],
            ..lca_tools::CapabilityGrants::default()
        };
        std::sync::Arc::new(lca_tools::Capabilities::new(
            name,
            grants,
            ScopeRoots {
                workspace: root.join("project"),
                private: root.join("private"),
                home_config: root.join("config"),
                temp: root.join("tmp"),
                state_dir: root.join("data"),
            },
            std::sync::Arc::new(std::sync::Mutex::new(Allow)),
            std::sync::Arc::new(std::sync::Mutex::new(
                GrantStore::open(&root.join("grants.json")).expect("store"),
            )),
            root.join("project"),
            None,
        ))
    }

    // Verifies: gh #743 - a trapped sibling call never closes another call's
    // handle, and a call that opens a handle after a sibling finished owns it.
    #[cfg(unix)]
    #[test]
    fn a_trapped_sibling_call_does_not_close_another_calls_response() {
        let cap = process_caps("scope-sibling");
        let live = LiveScopes::default();
        let a = live.begin(CallKind::Turn, false, || 1, cap.clone());
        let a_proc = cap
            .process_spawn("sleep", &["30".into()], "workspace")
            .expect("spawn A");
        cap.assign_handle(a_proc, a.generation());
        let b = live.begin(CallKind::Turn, false, || 1, cap.clone());
        let b_proc = cap
            .process_spawn("sleep", &["30".into()], "workspace")
            .expect("spawn B");
        cap.assign_handle(b_proc, b.generation());
        drop(b); // a crash: the scope drops without finish
        assert!(
            matches!(
                cap.process_kill(b_proc),
                Err(lca_protocol::CapabilityError::NotFound(_))
            ),
            "B's handle was released"
        );
        cap.process_kill(a_proc)
            .expect("A's process is still addressable");
        live.finish(&a);
        drop(a);

        let c = live.begin(CallKind::Turn, false, || 1, cap.clone());
        let d = live.begin(CallKind::Turn, false, || 1, cap.clone());
        live.finish(&c);
        drop(c);
        let d_proc = cap
            .process_spawn("sleep", &["30".into()], "workspace")
            .expect("spawn D");
        cap.assign_handle(d_proc, d.generation());
        drop(d);
        assert!(
            matches!(
                cap.process_kill(d_proc),
                Err(lca_protocol::CapabilityError::NotFound(_))
            ),
            "D's handle is gone after D trapped"
        );
    }
}
