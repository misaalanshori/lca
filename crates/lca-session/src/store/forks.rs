//! The tree operations (gh #564): fork, clone, branch, the summary a branch
//! carries, and the two cleanups (`trash`, `gc`).
//!
//! One log per session plus a `fork-point` / `branch-point` record is the whole
//! shape; `resolved` and the ancestor walk are in `read.rs`. The stored form is
//! `docs/session-log-format.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::ids;
use crate::view::ViewMode;
use crate::{ABI_VERSION, Result};

use super::lines::{project_dir_of, write_atomic};
use super::{Session, SessionStore};

/// What a sweep would remove (gh #721).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcPlan {
    /// Unreferenced files, sorted by hash.
    pub files: Vec<GcFile>,
    /// Staging markers whose content is referenced now.
    markers: Vec<PathBuf>,
}

/// One unreferenced attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcFile {
    /// Content hash (the file name).
    pub hash: String,
    /// Path to the file on disk.
    pub path: PathBuf,
    /// Size in bytes.
    pub bytes: u64,
}

impl GcPlan {
    /// Total bytes the plan would remove.
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|file| file.bytes).sum()
    }

    /// Delete the files and the markers. Returns the hashes, sorted.
    pub fn apply(self) -> Result<Vec<String>> {
        let GcPlan { files, markers } = self;
        let mut deleted = Vec::with_capacity(files.len());
        for file in files {
            match std::fs::remove_file(&file.path) {
                Ok(()) => deleted.push(file.hash),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => deleted.push(file.hash),
                Err(err) => return Err(crate::Error::Io(err)),
            }
        }
        for marker in markers {
            match std::fs::remove_file(&marker) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(crate::Error::Io(err)),
            }
        }
        deleted.sort();
        Ok(deleted)
    }
}

/// Owns a fork's directory until the clone is committed (gh #626).
///
/// A fork creates its directory before it can fail - a missing parent meta, a
/// title write, a fork-point append, a rename - and every `?` on those used to
/// leave a complete-looking copy behind with nothing naming it. Drop removes
/// the directory unless the operation reached its end, so "a failed fork leaves
/// nothing" is a property of the owner rather than a cleanup call a future exit
/// cannot forget.
struct ForkDirGuard {
    dir: PathBuf,
    armed: bool,
}

impl ForkDirGuard {
    fn new(dir: PathBuf) -> ForkDirGuard {
        ForkDirGuard { dir, armed: true }
    }

    /// The fork landed; the directory is no longer this guard's to remove.
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for ForkDirGuard {
    fn drop(&mut self) {
        if self.armed {
            // Best effort: the caller is already returning the error that made
            // this necessary, and a leftover directory must not mask it.
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

impl SessionStore {
    /// Every session sharing `session`'s fork root: the ancestors, the
    /// session, and every descendant in the project. The GC and the export
    /// both need the whole tree, because an attachment in one member's
    /// directory can be referenced by any member's resolved records.
    ///
    /// The scan uses `session_dirs` rather than the listing (gh #721): a
    /// session the listing hides (no messages, or an unreadable log) still
    /// belongs to the tree. An unreadable `meta.json` anywhere in the project
    /// is an error, because that session may belong to this tree.
    pub fn fork_tree(&self, session: &Session) -> Result<Vec<Session>> {
        let project_dir = project_dir_of(session)?.to_path_buf();
        let mut current = session.clone();
        let mut visited = BTreeSet::new();
        visited.insert(current.id().to_string());
        let root = loop {
            let meta = self
                .meta(&current)
                .map_err(|err| crate::Error::CannotCollect {
                    session: current.id().to_string(),
                    reason: format!("its meta.json cannot be read ({err})"),
                })?;
            let Some(parent_id) = meta.parent_session else {
                break current;
            };
            let parent_dir = project_dir.join(&parent_id);
            if !parent_dir.is_dir() {
                return Err(crate::Error::CannotCollect {
                    session: current.id().to_string(),
                    reason: format!(
                        "it was forked from {parent_id}, which is missing; move it back from the trash first"
                    ),
                });
            }
            if !visited.insert(parent_id.clone()) {
                return Err(crate::Error::ForkCycle { session: parent_id });
            }
            current = Session::new(parent_id, parent_dir)?;
        };
        let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut by_id = BTreeMap::new();
        for member in self.session_dirs(&project_dir)? {
            let meta = self
                .meta(&member)
                .map_err(|err| crate::Error::CannotCollect {
                    session: member.id().to_string(),
                    reason: format!("its meta.json cannot be read ({err})"),
                })?;
            if let Some(parent) = meta.parent_session {
                children
                    .entry(parent)
                    .or_default()
                    .push(member.id().to_string());
            }
            by_id.insert(member.id().to_string(), member);
        }
        let mut tree = Vec::new();
        let mut seen = BTreeSet::new();
        let mut queue = vec![root.id().to_string()];
        while let Some(id) = queue.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let handle = match by_id.get(&id) {
                Some(handle) => handle.clone(),
                None => {
                    let dir = project_dir.join(&id);
                    if !dir.is_dir() {
                        continue;
                    }
                    Session::new(id.clone(), dir)?
                }
            };
            if let Some(kids) = children.get(&id) {
                queue.extend(kids.iter().cloned());
            }
            tree.push(handle);
        }
        Ok(tree)
    }

    /// Move a session directory under a timestamped trash directory
    /// (gh #75): recoverable by moving it back, never `rm`. The
    /// project index rebuilds without it on the next listing.
    pub fn trash(&self, session: &Session) -> Result<PathBuf> {
        if !session.dir().is_dir() {
            return Err(crate::Error::UnknownSession {
                id: session.id().to_string(),
            });
        }
        let now = ids::now_ms();
        let target = self
            .root
            .join("trash")
            .join(format!("{}-{now}", session.id()));
        lca_permissions::ensure_private_dir(&self.sessions_dir())?;
        if let Some(parent) = target.parent() {
            lca_permissions::ensure_private_dir(parent)?;
        }
        std::fs::rename(session.dir(), &target)?;
        Ok(target)
    }

    /// What a sweep would remove (gh #721): holds today's checks, marks what
    /// each member can still show, and writes nothing.
    pub fn gc_plan(&self, session: &Session) -> Result<GcPlan> {
        let tree = self.fork_tree(session)?;
        for member in &tree {
            let own = self
                .read(member)
                .map_err(|err| crate::Error::CannotCollect {
                    session: member.id().to_string(),
                    reason: format!("its log cannot be read ({err})"),
                })?;
            if own.truncated {
                let last = own.warnings.last().cloned().unwrap_or_default();
                return Err(crate::Error::CannotCollect {
                    session: member.id().to_string(),
                    reason: format!("its log is damaged ({last}); repair that line first"),
                });
            }
            if own.skipped_unknown > 0 {
                let first = own.warnings.first().cloned().unwrap_or_default();
                return Err(crate::Error::CannotCollect {
                    session: member.id().to_string(),
                    reason: format!(
                        "it holds records this version does not know ({first}); update LCA first"
                    ),
                });
            }
        }
        let mut reachable = BTreeSet::new();
        for member in &tree {
            // Gh #721: reachability is from each member's own point of view,
            // including inherited history a parent's compaction hides.
            let records = self.reachable_records(member)?;
            crate::attachments::referenced_attachments(&records, &mut reachable);
        }
        let mut files = Vec::new();
        let mut markers = Vec::new();
        for member in &tree {
            let dir = member.dir().join("attachments");
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue; // no attachments directory: nothing to sweep
            };
            for entry in entries {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                // Gh #625 §2: **a staged attachment is never garbage.** Content
                // staged for the next message is written here before any record
                // references it, so "nothing references this" is true of the
                // user's pending paste as well. Staging leaves a marker
                // (`attachments/.staged/<hash>`): a marker whose hash a surviving
                // record now references is stale and goes, and a marker whose hash
                // nothing references keeps its file.
                let marker = member.dir().join(STAGED_MARKERS).join(&name);
                if marker.is_file() {
                    if reachable.contains(&name) {
                        markers.push(marker);
                    }
                    continue;
                }
                if reachable.contains(&name) {
                    continue;
                }
                let bytes = entry.metadata()?.len();
                files.push(GcFile {
                    hash: name,
                    path: entry.path(),
                    bytes,
                });
            }
        }
        files.sort_by(|left, right| left.hash.cmp(&right.hash));
        Ok(GcPlan { files, markers })
    }

    /// Delete attachment files that no surviving record in `session`'s fork
    /// tree references (D5, `docs/session-log-format.md`). Returns the deleted
    /// hashes, sorted.
    pub fn gc(&self, session: &Session) -> Result<Vec<String>> {
        self.gc_plan(session)?.apply()
    }

    /// Fork at `record_id`: a new session with `session-start` and
    /// `fork-point`; the parent's log is untouched (FR-SESS-3).
    ///
    /// `record_id` resolves through the parent's **ancestry** (gh #625 §3), so a
    /// fork may name a record that lives in a grandparent: a child's `meta.json`
    /// still names its immediate parent (the chain edge `ancestors` follows),
    /// and the resolver splices in the ancestry that record's own chain already
    /// carries.
    pub fn fork(&self, parent: &Session, record_id: &str) -> Result<Session> {
        if self.record_in_chain(parent, record_id)?.is_none() {
            return Err(crate::Error::ForkPointMissing {
                session: parent.id().to_string(),
                record: record_id.to_string(),
                searched: self.chain_label(parent)?,
            });
        }
        let now = ids::now_ms();
        let id = ids::session_id(now);
        let project_dir = project_dir_of(parent)?;
        let dir = project_dir.join(&id);
        lca_permissions::ensure_private_dir(&self.sessions_dir())?;
        lca_permissions::ensure_private_dir(project_dir)?;
        lca_permissions::ensure_private_dir(&dir)?;
        // Every fallible write below is inside the guard's lifetime: a fork that
        // cannot finish removes its own directory (gh #626).
        let guard = ForkDirGuard::new(dir.clone());

        let mut meta = self.meta(parent)?;
        meta.created_ms = now;
        meta.parent_session = Some(parent.id().to_string());
        meta.parent_record = Some(record_id.to_string());
        // Gh #626: a fork inherits its parent's **resolved** history, so a
        // truncated ancestor is part of what it inherited. Recording that in the
        // fork's own meta keeps the provenance after the parent is repaired,
        // moved, or deleted.
        meta.truncated_session = self.resolved(parent, ViewMode::Audit)?.truncated;
        write_atomic(&dir.join("meta.json"), &serde_json::to_vec_pretty(&meta)?)?;

        let session = Session::new(id, dir)?;
        // The header is ours on a directory we just made: the line path, so the
        // pending/header belt does not add a second `session-start` (gh #625).
        self.append_line(
            &session,
            &lca_protocol::Record::SessionStart {
                v: lca_protocol::FORMAT_VERSION,
                ts: now,
                agent_version: env!("CARGO_PKG_VERSION").to_string(),
                abi_version: ABI_VERSION.to_string(),
                working_dir: meta.working_dir.clone(),
            },
        )?;
        self.append(
            &session,
            lca_protocol::Record::ForkPoint {
                v: lca_protocol::FORMAT_VERSION,
                ts: now,
                id: ids::record_id(now),
                parent_session: parent.id().to_string(),
                record_id: record_id.to_string(),
            },
        )?;
        guard.disarm();
        Ok(session)
    }

    /// Clone at the tip (gh #205): fork at the parent's latest record
    /// and title the child, defaulting to `Clone of <parent-title>`.
    /// Meta (model, provider) rides the fork, so settings inherit; the
    /// parent's log is untouched, as with any fork.
    pub fn clone_session(&self, parent: &Session, title: Option<&str>) -> Result<Session> {
        let outcome = self.read(parent)?;
        let Some(tip) = outcome.records.iter().rev().find_map(|record| record.id()) else {
            return Err(crate::Error::ForkPointMissing {
                session: parent.id().to_string(),
                record: "tip".to_string(),
                searched: self.chain_label(parent)?,
            });
        };
        let tip = tip.to_string();
        let session = self.fork(parent, &tip)?;
        // `fork` guarded its own writes; the title may still fail, and that
        // failure must not leave the untitled copy behind either (gh #626).
        let guard = ForkDirGuard::new(session.dir().to_path_buf());
        let title = match title.map(str::trim).filter(|name| !name.is_empty()) {
            Some(name) => name.to_string(),
            None => format!("Clone of {}", self.meta(parent)?.title),
        };
        self.rename(&session, &title)?;
        guard.disarm();
        Ok(session)
    }

    /// Clone at the tip **under a chosen id** (gh #69, gh #626).
    ///
    /// The id check is a pure predicate run **before** anything is written: a
    /// taken or malformed id is refused while the tree is still untouched, so a
    /// fork cannot be cloned and then fail to be re-identified. The clone and
    /// the rename are both owned by a directory guard, so a mid-operation failure
    /// removes the partial copy instead of orphaning it.
    ///
    /// # Errors
    ///
    /// [`crate::Error::InvalidId`] for a malformed id, and [`crate::Error::IdTaken`]
    /// when another session already holds it.
    /// A clone failure is returned as it came from [`Self::clone_session`].
    pub fn clone_session_as(
        &self,
        parent: &Session,
        title: Option<&str>,
        new_id: Option<&str>,
    ) -> Result<Session> {
        // The predicate first: no directory exists yet, so refusing here is
        // the whole fix for the taken-id case.
        let target = match new_id {
            Some(id) => Some(self.reid_target(parent, id)?),
            None => None,
        };
        let child = self.clone_session(parent, title)?;
        let (Some(id), Some(target)) = (new_id, target) else {
            return Ok(child);
        };
        if child.dir() == target {
            return Ok(child);
        }
        // A guard for the window between the clone and the rename: if the
        // rename cannot land, the fork directory it would have moved is removed.
        let guard = ForkDirGuard::new(child.dir().to_path_buf());
        let renamed = self.reid(&child, id)?;
        guard.disarm();
        Ok(renamed)
    }

    /// Navigate to `record_id` and continue in this same log (gh #37,
    /// FR-SESS-11): appends a `branch-point` naming it. Later appends
    /// chain through the jump, so the live view and the model see the
    /// target's ancestry plus the new records - no new session
    /// directory, the parent's log untouched otherwise.
    pub fn branch_at(&self, session: &Session, record_id: &str) -> Result<lca_protocol::Record> {
        let resolved = self.resolved(session, ViewMode::Audit)?;
        if !resolved.records.iter().any(|r| r.id() == Some(record_id)) {
            return Err(crate::Error::BranchTargetMissing {
                session: session.id().to_string(),
                record: record_id.to_string(),
            });
        }
        let now = ids::now_ms();
        let record = lca_protocol::branch_point_record(now, ids::record_id(now), record_id);
        self.append(session, record.clone())?;
        Ok(record)
    }

    /// Navigate like [`SessionStore::branch_at`] and record what the
    /// abandoned path learned (gh #37, FR-SESS-11, pi's
    /// `branchWithSummary`): the summary's parent names the navigation
    /// point explicitly and `from_id` the abandoned tip, so assembly
    /// injects it where the new branch continues.
    pub fn summarize_branch(
        &self,
        session: &Session,
        record_id: &str,
        summary: &str,
    ) -> Result<lca_protocol::Record> {
        self.summarize_branch_with_usage(session, record_id, summary, None)
    }

    /// [`Self::summarize_branch`] carrying the summarization call's usage
    /// (gh #402), stored on the branch-summary record for the cost line.
    pub fn summarize_branch_with_usage(
        &self,
        session: &Session,
        record_id: &str,
        summary: &str,
        usage: Option<lca_protocol::Usage>,
    ) -> Result<lca_protocol::Record> {
        let resolved = self.resolved(session, ViewMode::Audit)?;
        if !resolved.records.iter().any(|r| r.id() == Some(record_id)) {
            return Err(crate::Error::BranchTargetMissing {
                session: session.id().to_string(),
                record: record_id.to_string(),
            });
        }
        // Gh #625 §2: the abandoned tip is what the reader was looking at - the
        // **display** tip - not the file's last record. After an earlier branch,
        // or with a detached summary in the file, the two differ, and the
        // summary would then claim to come from a path the user had already
        // left.
        let displayed = self.resolved(session, ViewMode::Display)?;
        let from = displayed
            .records
            .iter()
            .rev()
            .find_map(|r| r.id().map(str::to_string));
        self.branch_at(session, record_id)?;
        let now = ids::now_ms();
        let record = lca_protocol::branch_summary_record_with_usage(
            now,
            ids::record_id(now),
            record_id,
            from.as_deref(),
            summary,
            usage,
        );
        self.append(session, record.clone())?;
        Ok(record)
    }
}

/// The session-relative directory staging leaves its markers in (gh #625 §2): a
/// file here names an attachment written for the next message, not yet referenced
/// by any record. Beside `log.jsonl`, never inside `attachments/`, which stays
/// pure content.
pub(crate) const STAGED_MARKERS: &str = ".staged";
