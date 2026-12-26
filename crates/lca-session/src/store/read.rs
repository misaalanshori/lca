//! Reading the log (gh #564, FR-SESS-2/6/7): the raw read and its line decoder,
//! the ancestor walk a fork needs, and the listing cache rebuilt from the
//! directories.
//!
//! Every function here rests on the append-only assumption: a record read once
//! never changes, so `rebuild_index` may cache and `read` may stop at the first
//! corrupt line (FR-SESS-6). `docs/session-log-format.md` is that contract.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use crate::Result;
use crate::view::ViewMode;

use super::lines::{last_id_in, project_dir_of, write_atomic};
use super::rows::{IndexFile, ReadOutcome, SessionSummary};
use super::{Session, SessionStore};

// The record variant is large by nature (it mirrors the log schema);
// boxing it would tax every parse for a private type's lint comfort.
#[allow(clippy::large_enum_variant)]
pub(super) enum Line {
    Record(lca_protocol::Record),
    Skipped { reason: String },
    Corrupt { reason: String },
}

pub(super) fn parse_line(line: &[u8]) -> Line {
    let text = match std::str::from_utf8(line) {
        Ok(text) => text,
        Err(err) => {
            return Line::Corrupt {
                reason: format!("invalid utf-8: {err}"),
            };
        }
    };
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(err) => {
            return Line::Corrupt {
                reason: format!("unparseable record: {err}"),
            };
        }
    };
    let Some(version) = value.get("v").and_then(serde_json::Value::as_u64) else {
        return Line::Corrupt {
            reason: "record has no version field".to_string(),
        };
    };
    if version > u64::from(lca_protocol::FORMAT_VERSION) {
        return Line::Skipped {
            reason: format!("record version {version} is newer than this reader"),
        };
    }
    // The type tag comes from the parsed value, not a fragile split of the
    // raw text: a known record that fails to deserialize is corruption the
    // reader must stop at (FR-SESS-6), while a genuinely unknown type is
    // skipped so a newer agent's log stays readable.
    let tag = value
        .get("t")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    match serde_json::from_value::<lca_protocol::Record>(value) {
        Ok(record) => Line::Record(record),
        Err(err) => {
            if KNOWN_TYPES.contains(&tag.as_str()) {
                Line::Corrupt {
                    reason: format!("known record type `{tag}` failed to parse: {err}"),
                }
            } else {
                Line::Skipped {
                    reason: format!("unknown record type `{tag}`"),
                }
            }
        }
    }
}

pub(super) const KNOWN_TYPES: &[&str] = &[
    "session-start",
    "user",
    "assistant",
    "tool-call",
    "tool-result",
    "permission",
    "extension-event",
    "compaction",
    "fork-point",
    "model-change",
    "thinking-level-change",
    "usage",
    "label",
    "session-info",
    "custom",
    "custom-message",
    "context-edit",
    "session-end",
    "branch-point",
    "branch-summary",
];

/// Parse the complete lines of a log tail into `(id, parent)` links in file order.
fn links_in(buf: &[u8]) -> Vec<(String, Option<String>)> {
    let mut links = Vec::new();
    for line in String::from_utf8_lossy(buf).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(id) = value.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let parent = value
            .get("parent")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        links.push((id.to_string(), parent));
    }
    links
}

/// The record `t` tags the reader treats as known (gh #108): a
/// malformed line of one of these stops the reader as corruption
/// (FR-SESS-6); any other tag skips as a newer agent's record. The
/// vocabulary test pins this list against every tag the writer emits.
pub fn known_record_types() -> &'static [&'static str] {
    KNOWN_TYPES
}

impl SessionStore {
    /// Read this session's raw log: records until the first failure, then a
    /// truncation report (FR-SESS-6).
    pub fn read(&self, session: &Session) -> Result<ReadOutcome> {
        let path = session.log_path();
        let file = std::fs::File::open(&path)?;
        let reader = BufReader::new(file);
        let mut outcome = ReadOutcome::default();
        for (index, line) in reader.split(b'\n').enumerate() {
            let line = line?;
            if line.is_empty() {
                continue;
            }
            // Gh #625: the warning names **where**. A reader that stops at a
            // corrupt line without a position leaves the user with "something is
            // wrong in a 4000-line file"; the position is what makes the report
            // actionable (and what tells a torn tail from a foreign record).
            let at = index + 1;
            match parse_line(&line) {
                Line::Record(record) => outcome.records.push(record),
                Line::Skipped { reason } => {
                    outcome.skipped_unknown += 1;
                    outcome.warnings.push(format!("line {at}: {reason}"));
                }
                Line::Corrupt { reason } => {
                    outcome.truncated = true;
                    outcome
                        .warnings
                        .push(format!("line {at}: {reason}; the reader stops here"));
                    break;
                }
            }
        }
        Ok(outcome)
    }

    /// The ancestor chain of `session`, nearest first: the session itself,
    /// then its parent, and so on to the root. A missing parent ends the
    /// chain (the reader reports truncation for that same case); a cycle is
    /// an error (`docs/session-log-format.md` § Fork).
    pub(super) fn ancestors(&self, session: &Session) -> Result<Vec<Session>> {
        let mut chain = vec![session.clone()];
        // gh #122: a session with no directory yet has no parents
        // (a missing dir means never materialized, never corrupt -
        // a present dir without meta still errors below).
        if !session.dir().is_dir() {
            return Ok(chain);
        }
        let mut visited = BTreeSet::new();
        visited.insert(session.id().to_string());
        let mut current = session.clone();
        while let Some(parent_id) = self.meta(&current)?.parent_session {
            if !visited.insert(parent_id.clone()) {
                return Err(crate::Error::ForkCycle { session: parent_id });
            }
            let dir = project_dir_of(&current)?.join(&parent_id);
            if !dir.is_dir() {
                break;
            }
            let parent = Session::new(parent_id, dir)?;
            chain.push(parent.clone());
            current = parent;
        }
        Ok(chain)
    }

    /// The session directories of one project directory: a legal id with a
    /// `meta.json` in it. Skips anything else, such as `x copy` or `.stversions`,
    /// sorts by id, and returns an empty list for a missing directory.
    pub(super) fn session_dirs(&self, project_key_dir: &Path) -> Result<Vec<Session>> {
        let mut sessions = Vec::new();
        if !project_key_dir.is_dir() {
            return Ok(sessions);
        }
        for entry in std::fs::read_dir(project_key_dir)? {
            let entry = entry?;
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            if !crate::valid_session_id(&id) || !dir.join("meta.json").is_file() {
                continue;
            }
            sessions.push(Session::trusted(id, dir));
        }
        sessions.sort_by(|left, right| left.id().cmp(right.id()));
        Ok(sessions)
    }

    /// The last id-bearing record in this session's own log (gh #37):
    /// a short backward scan, so appends link without re-reading the
    /// whole file. A partial crash tail is skipped like the reader
    /// skips it; a missing log means a first write (`None`).
    pub(super) fn tip_id(&self, session: &Session) -> Result<Option<String>> {
        use std::io::{Read, Seek, SeekFrom};
        const TAIL: u64 = 1_048_576;
        let path = session.log_path();
        let mut file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(crate::Error::Io(source));
            }
        };
        let len = file.metadata()?.len();
        let start = len.saturating_sub(TAIL);
        file.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        if let Some(id) = last_id_in(&buf) {
            return Ok(Some(id));
        }
        if start == 0 {
            return Ok(None);
        }
        // A single line over a megabyte (pathological: spills cap far
        // below it): correctness first, forward scan.
        let full = std::fs::read(&path)?;
        Ok(last_id_in(&full))
    }

    /// The record a turn should link to (gh #625 §2): the log's tip when it is a
    /// **continuation** of `anchor` (a compaction that landed mid-turn), or
    /// `None` when the tip belongs to a detached chain (a `/tree` branch summary,
    /// which navigated away before appending).
    ///
    /// The turn keeps its own tail (`Agent::own_tail`) so its records stay
    /// contiguous; a compaction that lands during the turn must nevertheless stay
    /// on the path, because it replaced records the model needs to see summarized.
    /// A detached summary must not pull the turn after it. `None` means the tip
    /// belongs to another branch, never that the search gave up (gh #720).
    pub fn continuing_tip(&self, session: &Session, anchor: &str) -> Result<Option<String>> {
        use std::io::{Read, Seek, SeekFrom};
        const FIRST: u64 = 16 * 1024;
        let path = session.log_path();
        let mut file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(crate::Error::Io(source)),
        };
        let len = file.metadata()?.len();
        let mut take = FIRST;
        let links = loop {
            let start = len.saturating_sub(take);
            file.seek(SeekFrom::Start(start))?;
            let mut buf = Vec::new();
            file.read_to_end(&mut buf)?;
            let links = links_in(&buf);
            if start == 0 || links.iter().any(|(id, _)| id == anchor) {
                break links;
            }
            take = take.saturating_mul(4);
        };
        let Some(floor) = links.iter().rposition(|(id, _)| id == anchor) else {
            return Ok(None);
        };
        let mut at = links.len() - 1;
        while at > floor {
            let Some(parent) = links[at].1.as_deref() else {
                return Ok(None);
            };
            // Search only before the child: this also ends a damaged log's cycle.
            let Some(next) = links[..at].iter().rposition(|(id, _)| id == parent) else {
                return Ok(None);
            };
            at = next;
        }
        Ok((at == floor).then(|| links[links.len() - 1].0.clone()))
    }

    /// A record by id from anywhere in `session`'s **ancestry** (gh #625 §3).
    ///
    /// A `fork-point` names a record in its parent's file, so a fork of a fork
    /// names one in a grandparent's: "does this id exist" is a question about
    /// the chain, not about one log. `fork` used to read the parent's own log
    /// and answered `ForkPointMissing` for every inherited id.
    ///
    /// The walk is [`Self::ancestors`] - the chain walk the resolver already
    /// uses - nearest first, cycle-checked, and bounded by its length. Each log
    /// is read only until the id is found, so a hit in the own log costs one read.
    pub(crate) fn record_in_chain(
        &self,
        session: &Session,
        record_id: &str,
    ) -> Result<Option<lca_protocol::Record>> {
        for member in self.ancestors(session)? {
            if !member.dir().is_dir() {
                continue; // never materialized: contributes nothing
            }
            let own = self.read(&member)?;
            if let Some(record) = own.records.into_iter().find(|r| r.id() == Some(record_id)) {
                return Ok(Some(record));
            }
        }
        Ok(None)
    }

    /// The chain's session ids, nearest first, joined for an error that names
    /// what it searched (gh #625 §3).
    pub(crate) fn chain_label(&self, session: &Session) -> Result<String> {
        let ids: Vec<String> = self
            .ancestors(session)?
            .iter()
            .map(|member| member.id().to_string())
            .collect();
        Ok(ids.join(" <- "))
    }

    /// Read this session's records in the requested view.
    pub fn resolved(&self, session: &Session, mode: ViewMode) -> Result<ReadOutcome> {
        self.read_with(session, mode)
    }

    /// List this project's sessions, newest first (FR-SESS-2). Rebuilds
    /// `index.json` when it is missing or unreadable.
    /// List a project's sessions, newest first. Rebuilt from the session
    /// directories on every call: the index cache is only refreshed on
    /// create, rename, and gc, so trusting it showed a session's message
    /// count frozen at creation (`lca resume` said `0 messages` for a
    /// session that had grown). ponytail: O(sessions) directory scan; this
    /// is a human-facing listing, so add an mtime-guarded cache only if a
    /// huge project ever makes it slow.
    pub fn list_sessions(&self, project_dir: &Path) -> Result<Vec<SessionSummary>> {
        self.rebuild_index(project_dir)
    }

    pub(super) fn rebuild_index(&self, project_dir: &Path) -> Result<Vec<SessionSummary>> {
        self.rebuild_index_from_key(&self.project_dir(project_dir))
    }

    /// The project's session ids, **newest first**.
    ///
    /// One `read_dir`, no log reads: the streaming `/resume` list (gh #395
    /// slice 3) needs the count before it needs the rows, and this is the only
    /// part of a listing that is cheap. Ids are `<ms>-<entropy>`, so sorting them
    /// descending is the newest-first order (FR-SESS-2) without reading a log -
    /// and it is what makes a query typed *while* the list streams list its
    /// matches newest first instead of in `read_dir` order (gh #395 slice 4).
    pub fn session_ids(&self, project_dir: &Path) -> Result<Vec<String>> {
        self.ids_in(&self.project_dir(project_dir))
    }

    /// Every session in the data home, across projects (gh #395 slice 4): the
    /// **all projects** scope's cheap half.
    ///
    /// One `read_dir` of `sessions/` plus one per project, no log reads, so the
    /// picker's denominator arrives before any row does. Each pair is the
    /// project's directory **inside the store** (the keyed directory, not the
    /// workspace path) and the session id - [`Self::summary_in`] takes the first
    /// half back. The list is one order across projects: newest first, so a
    /// query that spans them reads the same way the current-folder list does.
    pub fn all_session_ids(&self) -> Result<Vec<(PathBuf, String)>> {
        let mut all = Vec::new();
        let root = self.sessions_dir();
        if !root.is_dir() {
            return Ok(all);
        }
        for entry in std::fs::read_dir(&root)? {
            let entry = entry?;
            let project = entry.path();
            if !project.is_dir() {
                continue;
            }
            for id in self.ids_in(&project)? {
                all.push((project.clone(), id));
            }
        }
        all.sort_by(|left, right| right.1.cmp(&left.1));
        Ok(all)
    }

    /// The session ids of one project **directory inside the store**, newest
    /// first. The one body both listings share, so they cannot order differently.
    fn ids_in(&self, project_key_dir: &Path) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        if project_key_dir.is_dir() {
            for entry in std::fs::read_dir(project_key_dir)? {
                let entry = entry?;
                if !entry.path().is_dir() {
                    continue;
                }
                ids.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        ids.sort_by(|left, right| right.cmp(left));
        Ok(ids)
    }

    /// One session's listing summary, built exactly as [`Self::list_sessions`]
    /// builds it - the same resolved view, the same empty-session filter, the
    /// same label fallback. `None` for a session the listing hides.
    ///
    /// This is the streaming path's unit of work (gh #395 slice 3): the picker
    /// asks for one session at a time instead of waiting for the whole project,
    /// and it goes through the same per-session body as the synchronous listing,
    /// so the streamed row and the listing can never disagree about what a
    /// session is.
    pub fn summary(&self, project_dir: &Path, id: &str) -> Option<SessionSummary> {
        self.summary_in(&self.project_dir(project_dir), id)
    }

    /// One session's handle from a project directory **already in hand** - the
    /// store's keyed directory, which is what [`Self::all_session_ids`] returns
    /// (gh #395 slice 4).
    ///
    /// The all-projects listing has no workspace path for a project it has only
    /// seen as a directory, and re-deriving the key from a key would be a second
    /// mapping with its own way to be wrong. The label read and the summary both
    /// start here, so the two paths cannot disagree about which session a row is.
    pub fn session_in(&self, project_key_dir: &Path, id: &str) -> Result<Session> {
        if !crate::valid_session_id(id) {
            return Err(crate::Error::InvalidId { id: id.to_string() });
        }
        let dir = project_key_dir.join(id);
        if !dir.join("meta.json").is_file() {
            return Err(crate::Error::UnknownSession { id: id.to_string() });
        }
        Session::new(id.to_string(), dir)
    }

    /// One session's listing summary from a project directory **already in
    /// hand** - the store's keyed directory, which is what
    /// [`Self::all_session_ids`] returns (gh #395 slice 4).
    ///
    /// The all-projects stream cannot name a workspace path for a project it has
    /// only seen as a directory, and re-deriving the key from a key would be a
    /// second mapping with its own way to be wrong. One body, one filter.
    pub fn summary_in(&self, project_key_dir: &Path, id: &str) -> Option<SessionSummary> {
        let handle = self.session_in(project_key_dir, id).ok()?;
        self.summary_for(&handle)
    }

    /// The listing summary for one handle: meta, the resolved display view, the
    /// message count, the first prompt, and the last activity stamp.
    ///
    /// Shared by the synchronous listing and the streaming one - one body, so a
    /// rule added here (the empty-session filter, the compaction count) reaches
    /// both.
    fn summary_for(&self, handle: &Session) -> Option<SessionSummary> {
        let meta = self.meta(handle).ok()?;
        let outcome = self.read(handle).unwrap_or_default();
        // A fork's own log holds only its framing records; its history lives in
        // the ancestor chain, so count the resolved view (FR-SESS-3), the same
        // one `lca resume` shows.
        let resolved = self
            .read_with(handle, ViewMode::Display)
            .unwrap_or_default();
        let message_count = resolved
            .records
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    lca_protocol::Record::User { .. }
                        | lca_protocol::Record::Assistant { .. }
                        // gh #253: a compaction summary is resumable content -
                        // continuing the session appends after it. Counting
                        // only User/Assistant skipped compacted sessions with
                        // nothing after the compaction (count 0) even though
                        // their summary lists and resumes.
                        | lca_protocol::Record::Compaction { .. }
                )
            })
            .count();
        // A session with no messages has nothing to resume. The interface
        // creates one at every launch, so listing them buries real sessions
        // under a wall of `0 messages` rows - the manual side-by-side against
        // pi's picker (which never shows an empty session) is what surfaced it,
        // 2026-10-01. Hidden from the list only: `lca resume <id>` still opens
        // one directly (FR-SESS-2).
        if message_count == 0 {
            return None;
        }
        let first_user = resolved.records.iter().find_map(|record| match record {
            lca_protocol::Record::User { content, .. } => Some(content.clone()),
            _ => None,
        });
        let modified_ms = outcome
            .records
            .iter()
            .filter_map(|r| match r {
                lca_protocol::Record::User { ts, .. }
                | lca_protocol::Record::Assistant { ts, .. }
                | lca_protocol::Record::ToolCall { ts, .. }
                | lca_protocol::Record::ToolResult { ts, .. } => Some(*ts),
                _ => None,
            })
            .max()
            .unwrap_or(meta.created_ms);
        Some(SessionSummary {
            id: handle.id.clone(),
            title: meta.title,
            created_ms: meta.created_ms,
            modified_ms,
            message_count,
            parent_session: meta.parent_session,
            first_user,
        })
    }

    pub(super) fn rebuild_index_from_key(&self, project_dir: &Path) -> Result<Vec<SessionSummary>> {
        lca_permissions::ensure_private_dir(&self.sessions_dir())?;
        let mut sessions = Vec::new();
        if project_dir.is_dir() {
            for entry in std::fs::read_dir(project_dir)? {
                let entry = entry?;
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let id = entry.file_name().to_string_lossy().into_owned();
                let handle = Session::new(id, dir)?;
                if let Some(summary) = self.summary_for(&handle) {
                    sessions.push(summary);
                }
            }
        }
        sessions.sort_by(|a, b| b.id.cmp(&a.id));
        let index = IndexFile {
            version: 1,
            sessions: sessions.clone(),
        };
        // The project directory may not exist yet - a first `lca resume` on
        // a project with no sessions must list an empty set, not fail with
        // ENOENT while writing the index cache (FR-SESS-2).
        lca_permissions::ensure_private_dir(project_dir)?;
        write_atomic(
            &project_dir.join("index.json"),
            &serde_json::to_vec_pretty(&index)?,
        )?;
        Ok(sessions)
    }
}
