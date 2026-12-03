//! The `trust` host interface's two answers (gh #634): the workspace's trust
//! state, read live, and the one-line notice a transform may raise when trust is
//! what keeps its contribution out of the prompt.
//!
//! Split from `lib.rs` for the 1,200-line ceiling (gate 11). The `HostState`
//! fields and the linker wiring stay there: they are what a store and a load own,
//! and this module is only the two answers.

use std::sync::Arc;

use crate::{HostEnvironment, lock};

/// The live trust answer a component's `trust` import reads (gh #634).
///
/// A closure over the grant store, not a `bool` captured at load: a `/trust`
/// decision mid-session must reach the next request, and a frozen bit would keep
/// an untrusted repo's files out for the rest of the session and a newly trusted
/// one's in never.
pub(crate) fn trust_source(env: &HostEnvironment) -> Arc<dyn Fn() -> bool + Send + Sync> {
    let store = env.grant_store.clone();
    let project = env.project.clone();
    Arc::new(move || lca_permissions::GrantStore::is_trusted_here(&lock(&store), &project))
}

/// The `notify-once` ledger (gh #634).
///
/// Deduplicated by key, and capped: an extension may raise at most
/// [`MAX_NOTICE_KEYS`] distinct notices per session, so a guest cannot turn the
/// one-line channel into a wall of text.
#[derive(Default)]
pub(crate) struct NoticeLedger {
    seen: std::collections::HashSet<String>,
}

impl NoticeLedger {
    /// Whether this notice should be raised now (gh #634): `true` the first time
    /// a key is seen, `false` for a repeat or once the cap is reached.
    pub(crate) fn admit(&mut self, key: &str) -> bool {
        let known = self.seen.contains(key);
        if !known && self.seen.len() >= MAX_NOTICE_KEYS {
            return false;
        }
        self.seen.insert(key.to_string())
    }
}

/// How many distinct `notify-once` keys one extension may use per session.
pub(crate) const MAX_NOTICE_KEYS: usize = 4;
