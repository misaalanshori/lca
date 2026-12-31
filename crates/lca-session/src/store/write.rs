//! Writing the log (gh #564): session creation, the one append path, the
//! clean-exit marker, and the import / `raw_start` helpers.
//!
//! **`append` writes one line and flushes it** - `docs/session-log-format.md`.
//! A record is never rewritten in place; compaction appends a marker that names
//! the range it replaces. If you touch this file, that is the rule you are
//! touching.

use std::io::Write;
use std::path::Path;

use crate::ids;
use crate::{ABI_VERSION, Result};

use super::lines::{last_byte, last_line_start, read_range, write_atomic};
use super::rows::{SessionMeta, display_path};
use super::{Session, SessionStore};

impl SessionStore {
    /// Create a session for `project_dir` and write its `session-start`.
    pub fn create_session(&self, project_dir: &Path, title: &str) -> Result<Session> {
        self.create_session_with_id(project_dir, &ids::session_id(ids::now_ms()), title)
    }

    /// Create a session with a chosen id (gh #69: `--session-id`
    /// creates it when absent). The id validates first, so it can
    /// never escape its project directory.
    pub fn create_session_with_id(
        &self,
        project_dir: &Path,
        id: &str,
        title: &str,
    ) -> Result<Session> {
        if !crate::valid_session_id(id) {
            return Err(crate::Error::InvalidId { id: id.to_string() });
        }
        let now = ids::now_ms();
        let id = id.to_string();
        let project = self.project_dir(project_dir);
        lca_permissions::ensure_private_dir(&self.sessions_dir())?;
        lca_permissions::ensure_private_dir(&project)?;
        let dir = project.join(&id);
        lca_permissions::ensure_private_dir(&dir)?;

        // R7b: identity and project keys use the canonical (possibly
        // verbatim) path; what lands in `meta.json` and the session-start
        // record is the display form. A `\\?\C:\Users\me` in the stored
        // `working_dir` is what the owner's log showed, and it is a
        // Windows implementation detail, not a path a human or a model
        // should ever read.
        let canonical =
            std::fs::canonicalize(project_dir).unwrap_or_else(|_| project_dir.to_path_buf());
        let display = display_path(&canonical);
        let meta = SessionMeta {
            format_version: lca_protocol::FORMAT_VERSION,
            created_ms: now,
            agent_version: env!("CARGO_PKG_VERSION").to_string(),
            model: None,
            provider: None,
            working_dir: display.clone(),
            title: title.to_string(),
            parent_session: None,
            parent_record: None,
            truncated_session: false,
            extensions: std::collections::BTreeMap::new(),
        };
        write_atomic(&dir.join("meta.json"), &serde_json::to_vec_pretty(&meta)?)?;

        // The id was validated at the top of this function.
        let session = Session::trusted(id, dir);
        // The header is this function's own record on a brand-new directory, so
        // it goes through the line path: `append` would run the pending/header
        // belt first and write a second `session-start` (gh #625).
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
        Ok(session)
    }

    /// Append one record: **one** write of the full line, then flush.
    /// A pending session materializes first (gh #122): the directory,
    /// meta, and session-start land ahead of the record.
    ///
    /// Gh #625: the file is made to end on a newline **first**. `append` used to
    /// `write_all(line)` then `write_all(b"\n")` - two syscalls, with the
    /// half-written window between them - and it wrote straight onto whatever
    /// bytes a crashed writer left, so a resumed turn glued its record onto a
    /// torn line. `read` then stopped at that line, which hid every later turn of
    /// the session, permanently: the corruption is at line k and the log is
    /// append-only. A crash now costs the record in flight, and nothing after it.
    pub fn append(&self, session: &Session, mut record: lca_protocol::Record) -> Result<()> {
        self.materialize(session)?;
        // gh #37 (FR-SESS-11): stamp the ancestry link from the log tip
        // when the writer left it empty. Junction types (`BranchPoint`
        // and friends) ignore the stamp; the walk never follows theirs.
        // The tip is re-read per append (a short backward scan), so a
        // second process appending the same session still links truly.
        if record.parent().is_none()
            && let Some(tip) = self.tip_id(session)?
        {
            record.set_parent(&tip);
        }
        self.append_line(session, &record)
    }

    /// The log write alone (gh #625): heal the tail, serialise, one write.
    ///
    /// Split from [`Self::append`] so materialization can write the session's
    /// header while it still holds the pending entry - `append` would call
    /// `materialize` again, and the store's single pending lock is not
    /// re-entrant.
    pub(crate) fn append_line(
        &self,
        session: &Session,
        record: &lca_protocol::Record,
    ) -> Result<()> {
        let mut line = serde_json::to_string(record)?;
        line.push('\n');
        let log = session.log_path();
        let first = {
            let mut secured = self
                .secured
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            secured.insert(log.clone())
        };
        if first {
            let _ = lca_permissions::ensure_private_dir(&self.sessions_dir());
            if let Some(parent) = log.parent() {
                let _ = lca_permissions::make_private(parent);
            }
            let _ = lca_permissions::make_private(&log);
        }
        let mut file = lca_permissions::open_private_append(&log)?;
        let mut buffer = Vec::with_capacity(line.len() + 256);
        match self.heal_tail(session, &mut file)? {
            Tail::Complete => {}
            Tail::MissingNewline => buffer.push(b'\n'),
            Tail::Torn { dropped, offset } => {
                // Windows: a handle opened for **append** holds append access
                // only, and `SetEndOfFile` is refused on it (`Access is denied`,
                // measured on the windows-latest runner). Truncation therefore
                // goes through its own handle, opened for write; the append
                // handle keeps the atomic end-of-file semantics the doc relies
                // on for concurrent writers.
                let truncating = std::fs::OpenOptions::new()
                    .write(true)
                    .open(session.log_path())?;
                truncating.set_len(offset)?;
                // The repair is part of the log, not a silent truncation: a
                // reader sees one `extension-event` naming the bytes, and the
                // turn that was in flight is the only thing lost.
                let repair = lca_protocol::Record::ExtensionEvent {
                    v: lca_protocol::FORMAT_VERSION,
                    ts: ids::now_ms(),
                    id: ids::record_id(ids::now_ms()),
                    parent: record.parent().map(str::to_string),
                    extension: "host".to_string(),
                    event: "log-tail-repaired".to_string(),
                    detail: format!(
                        "dropped {dropped} byte{} of a torn record from the end of the log \
                         (a crash mid-write); the log is appendable again",
                        if dropped == 1 { "" } else { "s" }
                    ),
                };
                buffer.extend_from_slice(serde_json::to_string(&repair)?.as_bytes());
                buffer.push(b'\n');
            }
        }
        buffer.extend_from_slice(line.as_bytes());
        file.write_all(&buffer)?;
        file.flush()?;
        // Gh #258: the write (type + id + bytes, never content).
        crate::debug::trace_append(record, line.len());
        Ok(())
    }

    /// What the end of the log looks like to the writer (gh #625).
    ///
    /// `Complete` is the everyday case: the last byte is a newline, so the next
    /// record starts on its own line. `MissingNewline` is a complete record whose
    /// terminator never landed - additive, nothing is lost. `Torn` is a partial
    /// record: the caller truncates to `offset` (the byte after the last complete
    /// line) and says so in the log.
    fn heal_tail(&self, session: &Session, file: &mut std::fs::File) -> Result<Tail> {
        let len = file.metadata()?.len();
        if len == 0 {
            return Ok(Tail::Complete);
        }
        if last_byte(file, len)? == Some(b'\n') {
            return Ok(Tail::Complete);
        }
        // A file that does not end on a newline may still hold a complete record
        // whose terminator was lost (a single short write that never flushed the
        // newline). Parse the tail before deciding to drop it.
        let boundary = last_line_start(file, len)?.unwrap_or(0);
        let tail_len = len - boundary;
        let parsed = tail_len <= MAX_TAIL_PARSE
            && read_range(file, boundary, tail_len).is_ok_and(|bytes| {
                std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                    .is_some()
            });
        if parsed {
            return Ok(Tail::MissingNewline);
        }
        // Torn: keep the bytes (a backup beside the log) and truncate to the
        // boundary, so the next record starts on a clean line.
        let dropped = tail_len;
        if let Ok(bytes) = read_range(file, boundary, tail_len) {
            let backup = session.dir().join("backups");
            let _ = lca_permissions::ensure_private_dir(&backup);
            let path = backup.join(format!("truncated-{}-{boundary}.bin", ids::now_ms()));
            if let Ok(mut copy) = lca_permissions::create_private(&path) {
                let _ = copy.write_all(&bytes);
            }
        }
        Ok(Tail::Torn {
            dropped,
            offset: boundary,
        })
    }

    /// Write the clean-exit `session-end` marker (`docs/session-log-format.md`:
    /// its absence means the session ended without one, normal after a crash).
    /// The CLI calls this when a session ends. A session that never
    /// materialized has no records to end (gh #122): skip it, so
    /// launch-and-quit leaves no directory.
    pub fn close(&self, session: &Session) -> Result<()> {
        if !session.log_path().is_file() {
            return Ok(());
        }
        let now = ids::now_ms();
        self.append(
            session,
            lca_protocol::Record::SessionEnd {
                v: lca_protocol::FORMAT_VERSION,
                ts: now,
                id: ids::record_id(now),
                parent: None,
            },
        )
    }

    /// Parse an import file's records in either accepted shape (gh #255):
    /// Parse an import file's records in either accepted shape (gh #255):
    /// the export document (`{"records": [...]}`) or raw JSONL lines.
    /// Returns the records plus the position word error messages use
    /// (`"line"` for JSONL, `"record"` for the document, whose pretty
    /// printing makes line numbers meaningless). Detection is strict:
    /// the whole file must parse as an object with a `records` array to
    /// take the document path, else every line must parse as a record —
    /// a half-document shape fails loudly rather than half-importing.
    fn parse_import_records(
        lines: &[&str],
    ) -> std::result::Result<(Vec<lca_protocol::Record>, &'static str), crate::Error> {
        let joined = lines.join("\n");
        if let Ok(document) = serde_json::from_str::<serde_json::Value>(&joined)
            && let Some(array) = document.get("records").and_then(|value| value.as_array())
        {
            let mut records = Vec::with_capacity(array.len());
            for (index, entry) in array.iter().enumerate() {
                match serde_json::from_value::<lca_protocol::Record>(entry.clone()) {
                    Ok(record) => records.push(record),
                    Err(err) => {
                        return Err(crate::Error::InvalidImport(format!(
                            "record {}: {err}",
                            index + 1
                        )));
                    }
                }
            }
            return Ok((records, "record"));
        }
        let mut records = Vec::with_capacity(lines.len());
        for (index, line) in lines.iter().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            serde_json::from_str::<lca_protocol::Record>(line)
                .map(|record| records.push(record))
                .map_err(|err| crate::Error::InvalidImport(format!("line {}: {err}", index + 1)))?;
        }
        Ok((records, "line"))
    }

    /// Import sessions from a file (gh #57's `/import`, gh #255): raw
    /// JSONL lines (one record per line, the log's own shape) or the
    /// export document this store writes. Every record parses before
    /// anything is created, so a corrupt entry aborts with its
    /// position and no half-imported session exists. The first
    /// record must open the session (`session-start`).
    ///
    /// Attachments travel as path references, not bytes, so hashes
    /// the new session cannot resolve stay dangling exactly like a
    /// raw-JSONL import of the same records; restoring bytes is out
    /// of scope.
    ///
    /// # Errors
    ///
    /// [`crate::Error::InvalidImport`] when a document or line refuses (naming
    /// the shape and its 1-based position), or the session store's own
    /// [`crate::Error`] when creating or appending fails.
    pub fn import_jsonl(
        &self,
        project_dir: &Path,
        title: &str,
        lines: &[&str],
    ) -> crate::Result<Session> {
        let (records, shape) = Self::parse_import_records(lines)?;
        match records.first() {
            Some(lca_protocol::Record::SessionStart { .. }) => {}
            _ => {
                return Err(crate::Error::InvalidImport(format!(
                    "{shape} 1: a session must open with session-start"
                )));
            }
        }
        let session = self.create_session(project_dir, title).map_err(|err| {
            crate::Error::InvalidImport(format!("cannot create the session: {err}"))
        })?;
        // The created session stamps its own start; the file's opener
        // only proved the shape.
        for record in records.into_iter().skip(1) {
            self.append(&session, record).map_err(|err| {
                crate::Error::InvalidImport(format!("cannot write the session: {err}"))
            })?;
        }
        Ok(session)
    }

    /// The session's own `session-start` record, for tests that need the
    /// exact stored form.
    pub fn raw_start(&self, session: &Session) -> Result<lca_protocol::Record> {
        let Some(record) = self.read(session)?.records.into_iter().next() else {
            return Err(crate::Error::Io(std::io::Error::other(
                "the session log has no records",
            )));
        };
        Ok(record)
    }
}

/// What the end of the log looks like to [`SessionStore::append`] (gh #625).
enum Tail {
    /// The last byte is a newline.
    Complete,
    /// A complete record whose newline never landed: add the newline.
    MissingNewline,
    /// A partial record: truncate to `offset` and record the repair.
    Torn { dropped: u64, offset: u64 },
}

/// The largest torn tail this writer parses before calling it torn. A record
/// larger than this is not a record this store wrote (spilled tool output lives
/// in attachments), so treating it as garbage is the safe reading.
const MAX_TAIL_PARSE: u64 = 4 * 1024 * 1024;
