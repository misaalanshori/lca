//! Session hook builders (ceiling split from `hooks.rs`):
//! the session list, switch, fork, and clone closures the interface
//! calls. Behavior unchanged.

use std::sync::Arc;

use super::Ui;
use super::display::age_label;
use lca_protocol::Record;
use lca_session::ViewMode;

/// How many sessions one streaming batch carries (gh #395 slice 3).
///
/// Eight is a frame's worth of rows on a normal terminal: small enough that the
/// first batch lands almost immediately, large enough that a hundred sessions are
/// a dozen snapshots rather than a hundred.
const STREAM_CHUNK: usize = 8;

/// One listing row from a store summary.
///
/// Shared by the synchronous list and the stream (gh #395 slice 3): the two
/// paths must not disagree about a row's title, age, labels or parent, and the
/// only way to guarantee that is one body.
fn entry_for(
    store: &lca_session::SessionStore,
    cwd: &std::path::Path,
    now: u64,
    summary: lca_session::SessionSummary,
) -> lca_ui::resume::SessionEntry {
    let title = summary.display_title();
    // gh #75: bookmark names ride the row so the picker filter finds them (one
    // resolved read per session - the picker opens rarely, the list is short,
    // and listing already reads every log).
    let labels = store
        .session(cwd, &summary.id)
        .ok()
        .and_then(|session| store.labels(&session).ok())
        .map(|marks| {
            let mut names: Vec<String> = marks.into_values().collect();
            names.sort();
            names.dedup();
            names
        })
        .unwrap_or_default();
    lca_ui::resume::SessionEntry {
        id: summary.id,
        title,
        messages: summary.message_count,
        age: age_label(now, summary.modified_ms),
        labels,
        // Gh #395 gap 1: the fork linkage the store already reads from the
        // child's `fork-point` record (ADR-0046), and the raw timestamp the tree
        // orders by - "3h" cannot order two sessions an hour apart.
        modified_ms: summary.modified_ms,
        parent: summary.parent_session,
    }
}

impl Ui {
    /// The `/resume` session list (R2), newest first with ages.
    pub(super) fn session_list(&self) -> lca_ui::state::SessionList {
        let store = self.store.clone();
        let cwd = self.cwd.clone();
        Arc::new(move || {
            let now = lca_session::now_ms();
            store
                .list_sessions(&cwd)
                .unwrap_or_default()
                .into_iter()
                .map(|summary| entry_for(&store, &cwd, now, summary))
                .collect()
        })
    }

    /// Start the streaming `/resume` listing (gh #395 slice 3).
    ///
    /// The store is read on its own thread: the project's ids first (one
    /// `read_dir`, cheap), then one summary per session - the same work the
    /// synchronous list does, which is exactly why it cannot run on the input
    /// thread. A snapshot goes out every [`STREAM_CHUNK`] sessions and the first
    /// one goes out **before** any log is read, so the picker can say
    /// `Loading 0/N` on the frame it opens.
    ///
    /// The receiver lives here, not in the picker: starting a new stream replaces
    /// it, and the old thread's next send fails, which is how a closed or
    /// re-opened picker stops the work without a cancel flag.
    pub(super) fn start_session_stream(&self) -> lca_ui::state::SessionStreamStart {
        let store = self.store.clone();
        let cwd = self.cwd.clone();
        let slot = self.session_stream.clone();
        Arc::new(move || {
            let (tx, rx) = std::sync::mpsc::channel();
            *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(rx);
            let store = store.clone();
            let cwd = cwd.clone();
            std::thread::spawn(move || {
                let ids = match store.session_ids(&cwd) {
                    Ok(ids) => ids,
                    Err(_) => {
                        let _ = tx.send(lca_ui::resume::SessionBatch {
                            total: 0,
                            processed: 0,
                            entries: Vec::new(),
                            done: true,
                        });
                        return;
                    }
                };
                let total = ids.len();
                // The count, before the rows: the header's denominator is known
                // on the first frame even though no log has been read yet.
                if tx
                    .send(lca_ui::resume::SessionBatch {
                        total,
                        processed: 0,
                        entries: Vec::new(),
                        done: total == 0,
                    })
                    .is_err()
                {
                    return;
                }
                let mut entries = Vec::with_capacity(total);
                for (index, id) in ids.iter().enumerate() {
                    if let Some(summary) = store.summary(&cwd, id) {
                        entries.push(entry_for(&store, &cwd, lca_session::now_ms(), summary));
                    }
                    let processed = index + 1;
                    if processed % STREAM_CHUNK == 0 || processed == total {
                        let batch = lca_ui::resume::SessionBatch {
                            total,
                            processed,
                            entries: entries.clone(),
                            done: processed == total,
                        };
                        if tx.send(batch).is_err() {
                            return;
                        }
                    }
                }
            });
        })
    }

    /// Drain the `/resume` stream's arrived batches (gh #395 slice 3).
    ///
    /// Bounded per call so a producer that outruns the frame loop cannot hold the
    /// input thread: whatever is left waits for the next poll, which is the same
    /// one-repaint-per-poll rule the interface applies.
    pub(super) fn poll_session_stream(&self) -> lca_ui::state::SessionStreamPoll {
        let slot = self.session_stream.clone();
        Arc::new(move || {
            let guard = slot.lock().unwrap_or_else(|p| p.into_inner());
            let Some(rx) = guard.as_ref() else {
                return Vec::new();
            };
            let mut batches = Vec::new();
            while batches.len() < 32 {
                match rx.try_recv() {
                    Ok(batch) => batches.push(batch),
                    Err(_) => break,
                }
            }
            batches
        })
    }

    pub(super) fn switch_session(&self) -> lca_ui::state::SwitchSession {
        let store = self.store.clone();
        let cwd = self.cwd.clone();
        let data = self.data.clone();
        let temp = self.temp.clone();
        let session_cell = self.current_session.clone();
        let opened = self.opened_sessions.clone();
        Arc::new(move |id: &str| -> Option<Vec<lca_protocol::Record>> {
            // gh #122: a pending session has no directory yet -
            // entering it replays nothing instead of refusing.
            let session = store.open_or_pending(&cwd, id).ok()?;
            let read = store.read_with(&session, ViewMode::Display).ok()?;
            // Gh #626: the owner moves with the session; the previous session's
            // temp directory is removed as the new one lands.
            if let Err(err) = temp.swap(&data, session.id()) {
                eprintln!("error: cannot create the session temp dir: {err}");
                return None;
            }
            *session_cell.lock().unwrap_or_else(|p| p.into_inner()) = session;
            // gh #209: every opened session ends cleanly at close.
            let mut opened = opened.lock().unwrap_or_else(|p| p.into_inner());
            if !opened.iter().any(|open| open == id) {
                opened.push(id.to_string());
            }
            Some(read.records)
        })
    }

    /// Append a plan-mode change to the active session's log (gh #409 §4.1,
    /// slice 3's phase and answer). One `custom` entry, the type `plan-mode`;
    /// the interface refuses the change and says why when this fails, so a
    /// resumed session cannot disagree with the badge.
    ///
    /// The record's shape is [`PlanModeChange::record_data`] - the same
    /// function that labels the test rows - so the writer and the resume fold
    /// read one definition.
    pub(super) fn persist_plan_mode(&self) -> lca_ui::state::PlanModePersist {
        let store = self.store.clone();
        let session_cell = self.current_session.clone();
        Arc::new(
            move |change: lca_protocol::plan::PlanModeChange| -> Result<(), String> {
                let session = session_cell
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                let record = Record::Custom {
                    v: lca_protocol::FORMAT_VERSION,
                    ts: lca_session::now_ms(),
                    id: lca_session::new_record_id(),
                    parent: None,
                    custom_type: lca_protocol::plan::PLAN_MODE_RECORD.to_string(),
                    data: change.record_data(),
                };
                store
                    .append(&session, record)
                    .map_err(|err| err.to_string())
            },
        )
    }

    /// The mode **and plan** a resumed session's own log says it had (gh
    /// #409 §4.1b), read over the **audit** view: a compaction can suppress the
    /// plan-mode entry and the assistant message carrying the `Plan:` block
    /// from the display records the switch already replayed, and a resume that
    /// silently reset them is the defect this read exists for.
    pub(super) fn resume_plan_mode(&self) -> lca_ui::state::ResumePlanMode {
        let store = self.store.clone();
        let cwd = self.cwd.clone();
        Arc::new(move |id: &str| -> lca_protocol::plan::PlanSnapshot {
            let Ok(session) = store.open_or_pending(&cwd, id) else {
                return lca_protocol::plan::PlanSnapshot::default();
            };
            store
                .read_with(&session, ViewMode::Audit)
                .map(|read| lca_protocol::plan::snapshot_from_records(&read.records))
                .unwrap_or_default()
        })
    }

    /// The turn's **write target** (gh #635): point the shared current-session
    /// cell at a tab's session without replaying anything.
    ///
    /// The same bookkeeping as [`Ui::switch_session`] minus the read: the cell
    /// and the opened-session list move, the transcript does not. It exists
    /// because a turn is started by the tab that queued it, which is not always
    /// the tab the reader is looking at - and the worker reads this cell once,
    /// when it starts.
    pub(super) fn bind_session(&self) -> lca_ui::state::BindSession {
        let store = self.store.clone();
        let cwd = self.cwd.clone();
        let data = self.data.clone();
        let temp = self.temp.clone();
        let session_cell = self.current_session.clone();
        let opened = self.opened_sessions.clone();
        Arc::new(move |id: &str| -> bool {
            let Ok(session) = store.open_or_pending(&cwd, id) else {
                return false;
            };
            // Gh #626: same owner, same lifetime rule as the switch.
            if temp.swap(&data, session.id()).is_err() {
                return false;
            }
            *session_cell.lock().unwrap_or_else(|p| p.into_inner()) = session;
            let mut opened = opened.lock().unwrap_or_else(|p| p.into_inner());
            if !opened.iter().any(|open| open == id) {
                opened.push(id.to_string());
            }
            true
        })
    }

    pub(super) fn fork_at(&self) -> lca_ui::state::ForkAt {
        use lca_ui::state::ForkReport;
        let store = self.store.clone();
        let session_cell = self.current_session.clone();
        Arc::new(move |index: usize| -> ForkReport {
            let session = session_cell
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            let outcome = match store.read_with(&session, ViewMode::Display) {
                Ok(outcome) => outcome,
                Err(err) => {
                    return ForkReport {
                        id: None,
                        notice: format!("cannot read the session: {err}"),
                    };
                }
            };
            let record_id = outcome
                .records
                .iter()
                .filter(|record| matches!(record, Record::User { .. }))
                .nth(index)
                .and_then(|record| record.id().map(str::to_string));
            let Some(record_id) = record_id else {
                return ForkReport {
                    id: None,
                    notice: format!("no user message at index {index}"),
                };
            };
            super::label_hooks::fork_report(
                store.as_ref(),
                &session,
                &record_id,
                &format!("turn {index}"),
            )
        })
    }

    pub(super) fn clone_session(&self) -> lca_ui::state::CloneSession {
        let store = self.store.clone();
        let session_cell = self.current_session.clone();
        Arc::new(
            move |name: Option<String>| -> Result<(String, String), String> {
                let session = session_cell
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                match store.clone_session(&session, name.as_deref()) {
                    Ok(child) => {
                        let title = store
                            .meta(&child)
                            .map(|meta| meta.title)
                            .unwrap_or_default();
                        Ok((child.id().to_string(), title))
                    }
                    Err(err) => Err(format!("clone failed: {err}")),
                }
            },
        )
    }
}
