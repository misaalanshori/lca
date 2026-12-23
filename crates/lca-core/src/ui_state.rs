//! The session's branch-scoped UI state, as the `ui` capability reads and
//! writes it through the `lca:host/ui` imports (gh #407 §4.7).
//!
//! The peer of [`crate::turns::StoreTurns`]: a source over the *live* session
//! cell and the owning store, installed into every extension handle when the
//! registry is built. Reads go through the **active branch** (`branch_records`:
//! the ancestry from the tip, forks and `/tree` jumps followed, compaction
//! unsuppressed), so a widget's state time-travels with the branch; writes
//! append one `ui-state` `custom` record to the active session, which the store
//! stamps with the branch tip, so the write belongs to the branch it was made on.

use std::sync::{Arc, Mutex};

use lca_session::{Session, SessionStore};
use lca_tools::UiStateSource;

use crate::lock;

/// A [`UiStateSource`] over the live session cell (gh #407 §4.7).
///
/// Gh #661: a turn-scoped call pins its owner through
/// [`lca_tools::current_session_scope`]; when that names a different session
/// than the visible cell, reads and writes resolve that session instead. The
/// cell remains the fallback for commands and single-session hosts.
pub struct StoreUiState {
    store: Arc<SessionStore>,
    session: Arc<Mutex<Session>>,
}

impl StoreUiState {
    /// Build a source over the store and the interface's current-session cell.
    ///
    /// The cell is read at call time, so `/resume`, `/tabs` and a `/tree` jump
    /// all answer for wherever the reader is without reinstalling anything - the
    /// same rule `StoreTurns` follows.
    pub fn new(store: Arc<SessionStore>, session: Arc<Mutex<Session>>) -> StoreUiState {
        StoreUiState { store, session }
    }

    /// The session this call belongs to: the thread's pinned scope when one is
    /// set, else the visible cell. A scoped id that is not the cell is looked
    /// up in the store so background turns never read or write the visible tab.
    fn target_session(&self) -> Option<Session> {
        let current = lock(&self.session).clone();
        let Some(scope) = lca_tools::current_session_scope() else {
            return Some(current);
        };
        if current.id() == scope {
            return Some(current);
        }
        let dirs = self.store.all_session_ids().ok()?;
        for (project, id) in dirs {
            if id == scope
                && let Ok(session) = self.store.session_in(&project, &id)
            {
                return Some(session);
            }
        }
        None
    }
}

impl UiStateSource for StoreUiState {
    fn read(&self, extension: &str, key: &str) -> Option<String> {
        let Some(session) = self.target_session() else {
            lca_debug::core::event(
                "ui-state",
                "cannot resolve the pinned session for a UI-state read",
            );
            return None;
        };
        let records = match self.store.branch_records(&session) {
            Ok(records) => records,
            Err(err) => {
                // The ABI's read has no error channel: an unreadable log answers
                // "no state" to a guest (its widget starts empty), and the
                // failure goes to the diagnostic log where internal detail
                // belongs.
                lca_debug::core::event(
                    "ui-state",
                    &format!("cannot read the session for UI state: {err}"),
                );
                return None;
            }
        };
        lca_protocol::ui_state::branch_state(&records, extension, key)
    }

    fn write(&self, extension: &str, key: &str, value: Option<&str>) -> Result<(), String> {
        let session = self
            .target_session()
            .ok_or_else(|| "the pinned session is not available".to_string())?;
        let record = lca_protocol::Record::Custom {
            v: lca_protocol::FORMAT_VERSION,
            ts: lca_session::now_ms(),
            id: lca_session::new_record_id(),
            parent: None,
            custom_type: lca_protocol::ui_state::UI_STATE_RECORD.to_string(),
            data: lca_protocol::ui_state::record_data(extension, key, value),
        };
        self.store
            .append(&session, record)
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
}
