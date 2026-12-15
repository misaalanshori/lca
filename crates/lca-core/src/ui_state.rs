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
}

impl UiStateSource for StoreUiState {
    fn read(&self, extension: &str, key: &str) -> Option<String> {
        let session = lock(&self.session).clone();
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
        let session = lock(&self.session).clone();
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
