//! The compaction view and fork-chain resolution.
//!
//! Display mode hides records inside a compacted range and shows the
//! summary in their place; audit mode walks everything. A fork's resolved
//! history is its ancestors' records up to the fork point, then its own.

use std::collections::BTreeSet;

use lca_protocol::Record;

use crate::Result;
use crate::store::Session;
use crate::store::{ReadOutcome, SessionStore};

/// How much of a log a read resolves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    /// Substitute compaction summaries and follow forks: what the interface
    /// and a normal export show.
    Display,
    /// Walk every record, following forks but replacing nothing: the audit
    /// view behind `lca export --audit`.
    Audit,
}

impl SessionStore {
    /// Read a session's resolved view (FR-SESS-7 export and the interface).
    pub fn read_with(&self, session: &Session, mode: ViewMode) -> Result<ReadOutcome> {
        let mut outcome = self.chain(session)?;
        if matches!(mode, ViewMode::Display) {
            // gh #37 (FR-SESS-11): the live view follows the tip
            // ancestry, so an abandoned branch leaves the transcript
            // and the model context. Audit walks everything.
            let tip = outcome.records.iter().rev().find_map(|r| r.id());
            if let Some(tip) = tip {
                let (chain, warnings) = ancestry(&outcome.records, tip);
                outcome.records = chain;
                outcome.warnings.extend(warnings);
            }
            outcome.records = suppress_compacted(outcome.records);
        }
        Ok(outcome)
    }

    /// All raw records of this session and its ancestors, forks followed:
    /// the ancestors stop at the fork point, and the child's own
    /// `session-start` is dropped once a parent contributed history.
    fn chain(&self, session: &Session) -> Result<ReadOutcome> {
        let mut outcome = ReadOutcome {
            records: Vec::new(),
            truncated: false,
            skipped_unknown: 0,
            warnings: Vec::new(),
        };
        let mut current = Some(session.clone());
        let mut visited = BTreeSet::new();
        while let Some(handle) = current {
            if !visited.insert(handle.id().to_string()) {
                return Err(crate::Error::ForkCycle {
                    session: handle.id().to_string(),
                });
            }
            // gh #122: a missing directory means never materialized
            // (empty, not corrupt - a present dir still reads strictly
            // below).
            if !handle.dir().is_dir() {
                current = None;
                continue;
            }
            // Gh #625: a directory with no `meta.json` is **not a session** - an
            // older build's `/attach` left `<session>/attachments/` behind with
            // no meta and no log. Reading it as one raised `ENOENT` on every
            // attempt; skipping it (and naming it) is the belt for those
            // directories, and it makes the state harmless rather than fatal.
            if !handle.meta_path().is_file() {
                outcome.warnings.push(format!(
                    "session directory {} has no meta.json; skipping it (it is not a session this store created)",
                    handle.dir().display()
                ));
                current = None;
                continue;
            }
            let meta = self.meta(&handle)?;
            let own = self.read(&handle)?;
            outcome.truncated |= own.truncated;
            outcome.skipped_unknown += own.skipped_unknown;
            outcome.warnings.extend(own.warnings);
            let cut_at = match &meta.parent_session {
                Some(parent_id) => {
                    let parent = self.session_handle(parent_id, &handle)?;
                    let parent_chain = self.chain(&parent)?;
                    outcome.truncated |= parent_chain.truncated;
                    outcome.skipped_unknown += parent_chain.skipped_unknown;
                    outcome.warnings.extend(parent_chain.warnings);
                    let parent_record = meta.parent_record.as_deref().unwrap_or_default();
                    if !parent_chain
                        .records
                        .iter()
                        .any(|r| r.id() == Some(parent_record))
                    {
                        return Err(crate::Error::ForkPointMissing {
                            session: handle.id().to_string(),
                            record: parent_record.to_string(),
                        });
                    }
                    // gh #37 (FR-SESS-11): the fork inherits the taken
                    // record's ancestry, not the raw prefix - a fork at
                    // a branched record leaves the abandoned path
                    // behind. Unlinked parents walk linearly, which is
                    // exactly the old prefix.
                    let (history, warnings) = ancestry(&parent_chain.records, parent_record);
                    outcome.warnings.extend(warnings);
                    outcome.records.splice(0..0, history);
                    true
                }
                None => false,
            };
            let mut tail = own.records;
            if cut_at {
                // Keep exactly one session-start: the root's.
                if matches!(tail.first(), Some(Record::SessionStart { .. })) {
                    tail.remove(0);
                }
            }
            outcome.records.extend(tail);
            current = match meta.parent_session {
                Some(_) => break, // ancestors already spliced in above
                None => None,
            };
        }
        Ok(outcome)
    }

    /// Reconstruct the parent handle for a fork (parent id plus the child's
    /// project key, since both live under the same project).
    fn session_handle(&self, parent_id: &str, like: &Session) -> Result<Session> {
        let dir = crate::store::project_dir_of(like)?.join(parent_id);
        if !dir.is_dir() {
            return Err(crate::Error::MissingParent {
                session: parent_id.to_string(),
            });
        }
        Session::new(parent_id.to_string(), dir)
    }
}

/// The tip-ancestry chain from `start` in log order (gh #37,
/// FR-SESS-11, ADR-0046): follow `parent` links newest-first; a branch
/// jump is transparent (continue at its target); a record with no link
/// contributes everything before it (pre-linkage logs are linear by
/// construction, so this is exactly the old behavior there). Returns
/// the chain plus warnings: a dangling link, a missing jump target, or
/// a link cycle stops the walk and keeps what it proved - corruption
/// handling in the FR-SESS-6 spirit, never silent invention.
pub(crate) fn ancestry(records: &[Record], start: &str) -> (Vec<Record>, Vec<String>) {
    use std::collections::{BTreeMap, BTreeSet};
    let by_id: BTreeMap<&str, &Record> = records
        .iter()
        .filter_map(|r| r.id().map(|id| (id, r)))
        .collect();
    let mut warnings = Vec::new();
    let mut rev: Vec<&Record> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut current: Option<&str> = Some(start);
    let mut fallback_before: Option<usize> = None;
    while let Some(id) = current {
        if !seen.insert(id) {
            warnings.push(format!(
                "ancestry cycle at record `{id}`; history truncated"
            ));
            break;
        }
        let Some(pos) = records.iter().position(|r| r.id() == Some(id)) else {
            warnings.push(format!("ancestry link `{id}` not found; history truncated"));
            break;
        };
        let record = &records[pos];
        if let Record::BranchPoint { target_id, .. } = record {
            if by_id.contains_key(target_id.as_str()) {
                current = Some(target_id);
                continue;
            }
            warnings.push(format!(
                "branch target `{target_id}` not found; history truncated"
            ));
            break;
        }
        rev.push(record);
        match record.parent() {
            Some(parent) => current = Some(parent),
            None => {
                fallback_before = Some(pos);
                break;
            }
        }
    }
    let mut out = Vec::new();
    if let Some(pos) = fallback_before {
        out.extend(records[..pos].iter().cloned());
    }
    out.extend(rev.into_iter().rev().cloned());
    (out, warnings)
}

/// The reachability view for the sweep (gh #37): everything except
/// compaction-suppressed records. Abandoned branches still hold their
/// attachments, so this walks Audit, not the live chain - while a
/// compacted-away record's bytes are truly orphaned.
pub(crate) fn reachable_records(records: Vec<Record>) -> Vec<Record> {
    suppress_compacted(records)
}

/// Hide every record inside any `compaction` record's replaced range; a
/// compacted record that is itself a compaction is hidden too (an outer
/// range covering an inner one keeps one coherent view).
pub(crate) fn suppress_compacted(records: Vec<Record>) -> Vec<Record> {
    let positions = replaced_positions(&records);
    records
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !positions.contains(index))
        .map(|(_, record)| record)
        .collect()
}

fn replaced_positions(records: &[Record]) -> BTreeSet<usize> {
    let mut suppressed = BTreeSet::new();
    for record in records {
        let Record::Compaction {
            replaced_from,
            replaced_to,
            ..
        } = record
        else {
            continue;
        };
        let Some(start) = records
            .iter()
            .position(|r| r.id() == Some(replaced_from.as_str()))
        else {
            continue; // unknown range: hide nothing, warn in the reader
        };
        let Some(end) = records
            .iter()
            .position(|r| r.id() == Some(replaced_to.as_str()))
        else {
            continue;
        };
        if start <= end {
            suppressed.extend(start..=end);
        }
    }
    suppressed
}
