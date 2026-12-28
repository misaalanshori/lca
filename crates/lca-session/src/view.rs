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
            let (live, warnings) = live_path(outcome.records);
            outcome.records = suppress_compacted(live);
            outcome.warnings.extend(warnings);
        }
        Ok(outcome)
    }

    /// The **live path before suppression** (gh #625 §2): the ancestry walk from
    /// the tip, with branch jumps followed, and *without* hiding what a
    /// compaction replaced.
    ///
    /// The sweep needs this shape rather than the display list: a compaction's
    /// range can only be located while the replaced records are still in the
    /// list, and "is this compaction on the displayed path?" is a question about
    /// the walk, not about the view after suppression.
    pub(crate) fn live_records(&self, session: &Session) -> Result<Vec<Record>> {
        let outcome = self.chain(session)?;
        Ok(live_path(outcome.records).0)
    }

    /// Everything `session` can still show (gh #721): its own records and the
    /// history it inherited, abandoned branches included, without the ranges a
    /// compaction on its displayed path replaced.
    pub(crate) fn reachable_records(&self, session: &Session) -> Result<Vec<Record>> {
        let all = self.chain(session)?.records;
        let displayed = live_path(all.clone()).0;
        Ok(surviving_records(&all, &displayed))
    }

    /// The records on this session's **active branch**, oldest first, with forks
    /// and `/tree` branch jumps followed and **compaction unsuppressed**
    /// (gh #407 §4.7).
    ///
    /// This is the list a branch-scoped extension widget state is folded over
    /// ([`lca_protocol::ui_state::branch_state`]): the ancestry walk from the tip
    /// is what makes a state write on one branch invisible while the reader is
    /// on another and visible again after jumping back, and *unsuppressed* is
    /// why it is not the display view - a compaction replaces conversation, and a
    /// widget's saved state is not conversation, so a compacted session must not
    /// silently forget its widgets. Wider than audit on purpose: audit is the
    /// whole file, sibling branches included, and a branch-scoped read must never
    /// see a sibling's write.
    pub fn branch_records(&self, session: &Session) -> Result<Vec<Record>> {
        self.live_records(session)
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
            // Gh #626: a fork records that the history it inherited was
            // truncated, so the fact survives a repaired, moved, or deleted
            // parent - the chain still reports what the fork was taken from.
            outcome.truncated |= meta.truncated_session;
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
                            searched: format!("{} <- {}", handle.id(), parent_id),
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

/// Records a wrong link cut out of the path (gh #719, gh #720): the ones after `parent`
/// and before `child` in the file whose links lead back to `parent`.
fn cut_out(records: &[Record], parent: usize, child: usize) -> Vec<&Record> {
    let Some(anchor) = records[parent].id() else {
        return Vec::new();
    };
    let mut reached = BTreeSet::from([anchor]);
    let mut out = Vec::new();
    for record in records.get(parent + 1..child).unwrap_or_default() {
        // Navigation starts another branch; nothing behind it belongs here.
        if matches!(
            record,
            Record::BranchPoint { .. } | Record::BranchSummary { .. }
        ) {
            continue;
        }
        if let (Some(id), Some(link)) = (record.id(), record.parent())
            && reached.contains(link)
        {
            reached.insert(id);
            out.push(record);
        }
    }
    out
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
    use std::collections::{BTreeSet, HashMap};
    // The first record with an id wins, as before (gh #741): one map gives both
    // look-ups, so the walk is linear in the log length.
    let mut first: HashMap<&str, usize> = HashMap::with_capacity(records.len());
    for (pos, record) in records.iter().enumerate() {
        if let Some(id) = record.id() {
            first.entry(id).or_insert(pos);
        }
    }
    let mut warnings = Vec::new();
    let mut rev: Vec<&Record> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut current: Option<&str> = Some(start);
    let mut fallback_before: Option<usize> = None;
    let mut child: Option<usize> = None;
    while let Some(id) = current {
        if !seen.insert(id) {
            warnings.push(format!(
                "ancestry cycle at record `{id}`; history truncated"
            ));
            break;
        }
        let Some(&pos) = first.get(id) else {
            warnings.push(format!("ancestry link `{id}` not found; history truncated"));
            break;
        };
        let record = &records[pos];
        if let Some(child) = child {
            rev.extend(cut_out(records, pos, child).into_iter().rev());
        }
        if let Record::BranchPoint { target_id, .. } = record {
            if first.contains_key(target_id.as_str()) {
                child = None;
                current = Some(target_id);
                continue;
            }
            warnings.push(format!(
                "branch target `{target_id}` not found; history truncated"
            ));
            break;
        }
        rev.push(record);
        child = (!matches!(record, Record::BranchSummary { .. })).then_some(pos);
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

/// The ancestry walk from the tip, unsuppressed (gh #37, gh #625 §2).
fn live_path(records: Vec<Record>) -> (Vec<Record>, Vec<String>) {
    let tip = records
        .iter()
        .rev()
        .find_map(|r| r.id())
        .map(str::to_string);
    let Some(tip) = tip else {
        return (records, Vec::new());
    };
    ancestry(&records, &tip)
}

/// The records the sweep must treat as live for one session's **own** log
/// (gh #625 §2).
///
/// `own` is the file's every record; `displayed` is what a reader sees for this
/// session (the live ancestry, forks and branch jumps followed, compactions
/// resolved). A compaction suppresses a range **only when it is on the displayed
/// path** - so:
///
/// * a compaction the user branched away from is not "live", and the records it
///   had replaced are still reachable through the branch point (which is exactly
///   the shape that used to delete a live attachment);
/// * a compaction on a sibling branch never suppresses this branch's records;
/// * a compaction on the displayed path suppresses what it replaced **on that
///   path**, by id and in path order - never by position in the file, where
///   sibling branches are interleaved.
///
/// The old rule walked the *audit* list and suppressed `start..=end` by index,
/// for every `Compaction` in the file. That is the defect this function replaces.
pub(crate) fn surviving_records(own: &[Record], displayed: &[Record]) -> Vec<Record> {
    let mut replaced: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for record in displayed {
        let Record::Compaction {
            replaced_from,
            replaced_to,
            ..
        } = record
        else {
            continue;
        };
        let (Some(start), Some(end)) = (
            displayed
                .iter()
                .position(|r| r.id() == Some(replaced_from.as_str())),
            displayed
                .iter()
                .position(|r| r.id() == Some(replaced_to.as_str())),
        ) else {
            continue; // unknown range: hide nothing (the reader warns)
        };
        if start <= end {
            for record in &displayed[start..=end] {
                if let Some(id) = record.id() {
                    replaced.insert(id);
                }
            }
        }
    }
    own.iter()
        .filter(|record| record.id().is_none_or(|id| !replaced.contains(id)))
        .cloned()
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use lca_protocol::{FORMAT_VERSION, Record};

    fn user(id: &str, parent: Option<&str>, content: &str) -> Record {
        Record::User {
            v: FORMAT_VERSION,
            ts: 1,
            id: id.to_string(),
            parent: parent.map(str::to_string),
            content: content.to_string(),
            attachments: Vec::new(),
            queue: None,
        }
    }

    // Verifies: gh #741 - displaying a 200,000-record session walks the linked
    // chain in linear time and returns every record in order.
    #[test]
    fn a_very_long_session_is_walked_in_linear_time() {
        let count = 200_000usize;
        let mut records = Vec::with_capacity(count);
        for index in 0..count {
            let id = format!("r{index}");
            let parent = (index > 0).then(|| format!("r{}", index - 1));
            records.push(user(&id, parent.as_deref(), ""));
        }
        let start = format!("r{}", count - 1);
        let (out, warnings) = ancestry(&records, &start);
        assert!(warnings.is_empty(), "no warnings: {warnings:?}");
        assert_eq!(out.len(), count, "every record came back");
        assert_eq!(out.first().and_then(Record::id), Some("r0"));
        assert_eq!(out.last().and_then(Record::id), Some(start.as_str()));
    }

    // Verifies: gh #741 - a repeated id resolves to its first record, as the
    // old linear search did.
    #[test]
    fn the_first_record_with_a_repeated_id_wins() {
        let records = vec![user("dup", None, "first"), user("dup", None, "second")];
        let (out, warnings) = ancestry(&records, "dup");
        assert!(warnings.is_empty(), "no warnings: {warnings:?}");
        assert_eq!(out.len(), 1);
        match &out[0] {
            Record::User { content, .. } => assert_eq!(content, "first"),
            other => panic!("not a user record: {other:?}"),
        }
    }
}
