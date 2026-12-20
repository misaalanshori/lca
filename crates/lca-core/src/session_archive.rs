//! The session archive (gh #5): prior sessions of this workspace's project,
//! read through the display view the transcript uses.
//!
//! This is the host's implementation of [`lca_tools::SessionArchiveSource`],
//! installed into every extension handle beside the session-turn feed. Its
//! scope is the `/resume` picker's current-folder scope: the sessions in this
//! workspace's project directory, newest first. Sessions of another project
//! are invisible, and the **current** session is excluded from listing and
//! search (no self-echo).
//!
//! Every read goes through `SessionStore::read_with(ViewMode::Display)` - the
//! same resolved view the transcript reads (fork ancestry followed, context
//! edits applied, compaction summaries substituted) - and the same
//! `turns::recent_turns` projection `session-turns` uses, so a prior session
//! cannot be described differently here than it would be if it were resumed.
//! Reasoning blocks never reach the answer (`flatten` keeps text blocks only).
//!
//! The guest-visible ceilings (row counts, hits, query length, turn/text/feed
//! budgets) live in `lca-tools`'s capability engine; the per-search budgets
//! that bound *work* - sessions scanned and message-text bytes examined per
//! session - are enforced here, where the reads happen, using the same
//! constants the capability catalog documents.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::CapabilityError;
use lca_session::{Session, SessionStore, ViewMode};
use lca_tools::{
    ArchiveHit, ArchiveSession, MAX_ARCHIVE_LIST, MAX_ARCHIVE_SCAN_SESSIONS,
    MAX_ARCHIVE_SESSION_TEXT_BYTES, MAX_ARCHIVE_SNIPPET_CHARS, MAX_ARCHIVE_TITLE_CHARS,
    SessionArchiveSource,
};

use crate::lock;

/// A [`SessionArchiveSource`] over the workspace's project sessions (gh #5).
pub struct StoreSessionArchive {
    store: Arc<SessionStore>,
    cwd: PathBuf,
    session: Arc<Mutex<Session>>,
}

impl StoreSessionArchive {
    /// Build a source over the store, the workspace directory, and the live
    /// session cell (whose id is excluded from listing and search).
    pub fn new(
        store: Arc<SessionStore>,
        cwd: PathBuf,
        session: Arc<Mutex<Session>>,
    ) -> StoreSessionArchive {
        StoreSessionArchive {
            store,
            cwd,
            session,
        }
    }

    /// The current session's id, read at call time so a switch is honoured
    /// without reinstalling the source.
    fn current_id(&self) -> String {
        lock(&self.session).id().to_string()
    }
}

impl SessionArchiveSource for StoreSessionArchive {
    fn list(&self, limit: usize) -> Vec<ArchiveSession> {
        let limit = limit.min(MAX_ARCHIVE_LIST as usize);
        if limit == 0 {
            return Vec::new();
        }
        let current = self.current_id();
        let ids = match self.store.session_ids(&self.cwd) {
            Ok(ids) => ids,
            Err(err) => {
                lca_debug::core::event(
                    "session-archive",
                    &format!("cannot list the project's sessions: {err}"),
                );
                return Vec::new();
            }
        };
        let mut rows = Vec::new();
        for id in ids {
            if rows.len() >= limit {
                break;
            }
            if id == current {
                continue;
            }
            let Some(summary) = self.store.summary(&self.cwd, &id) else {
                continue;
            };
            let title = sanitize_preview(&summary.display_title(), MAX_ARCHIVE_TITLE_CHARS);
            rows.push(ArchiveSession {
                id: summary.id,
                title,
                updated_ms: summary.modified_ms,
                messages: u32::try_from(summary.message_count).unwrap_or(u32::MAX),
            });
        }
        rows
    }

    fn read_turns(
        &self,
        session_id: &str,
        max_turns: usize,
    ) -> Result<Vec<Vec<lca_tools::TurnMessage>>, CapabilityError> {
        let handle = self.resolve(session_id)?;
        if max_turns == 0 {
            return Ok(Vec::new());
        }
        let read = self
            .store
            .read_with(&handle, ViewMode::Display)
            .map_err(|err| {
                CapabilityError::Io(format!("cannot read session `{session_id}`: {err}"))
            })?;
        Ok(crate::turns::recent_turns(&read.records, max_turns))
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<ArchiveHit>, CapabilityError> {
        let needle: Vec<char> = query.to_lowercase().chars().collect();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.min(lca_tools::MAX_ARCHIVE_HITS as usize);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let current = self.current_id();
        let ids = self.store.session_ids(&self.cwd).map_err(|err| {
            CapabilityError::Io(format!("cannot list the project's sessions: {err}"))
        })?;
        let mut hits = Vec::new();
        let mut scanned = 0usize;
        for id in ids {
            if hits.len() >= limit || scanned >= MAX_ARCHIVE_SCAN_SESSIONS {
                break;
            }
            if id == current {
                continue;
            }
            let Ok(handle) = self.store.session(&self.cwd, &id) else {
                continue;
            };
            scanned += 1;
            let read = match self.store.read_with(&handle, ViewMode::Display) {
                Ok(read) => read,
                Err(err) => {
                    // One unreadable session is skipped, never a failed search:
                    // a moved or corrupt log is a session the query cannot see
                    // into (the picker's index follows the same rule).
                    lca_debug::core::event(
                        "session-archive",
                        &format!("skipping unreadable session `{id}` during search: {err}"),
                    );
                    continue;
                }
            };
            // Spend the session's text budget from the newest turn backwards,
            // so recent conversation survives a huge old session.
            let turns = crate::turns::display_turns(&read.records);
            let mut budget = MAX_ARCHIVE_SESSION_TEXT_BYTES;
            'turns: for (index, turn) in turns.iter().enumerate().rev() {
                for message in turn.iter().rev() {
                    if budget == 0 || hits.len() >= limit {
                        break 'turns;
                    }
                    let mut take = message.text.len().min(budget);
                    while take > 0 && !message.text.is_char_boundary(take) {
                        take -= 1;
                    }
                    budget -= take;
                    let window = &message.text[..take];
                    if let Some(at) = find_ci(window, &needle) {
                        let snippet = snippet_around(window, at);
                        hits.push(ArchiveHit {
                            session_id: id.clone(),
                            role: message.role,
                            turn: u32::try_from(index + 1).unwrap_or(u32::MAX),
                            snippet,
                        });
                    }
                }
            }
        }
        Ok(hits)
    }
}

impl StoreSessionArchive {
    /// Resolve a session id inside this project, naming invalid and unknown
    /// ids by name (`invalid`) instead of collapsing them.
    fn resolve(&self, session_id: &str) -> Result<Session, CapabilityError> {
        if !lca_session::valid_session_id(session_id) {
            return Err(CapabilityError::Invalid(format!(
                "invalid session id `{session_id}`: use letters, numbers, `.`, `_`, `-`"
            )));
        }
        self.store
            .session(&self.cwd, session_id)
            .map_err(|err| match err {
                lca_session::Error::UnknownSession { .. } => CapabilityError::Invalid(format!(
                    "unknown session `{session_id}` in this project"
                )),
                lca_session::Error::InvalidId { .. } => CapabilityError::Invalid(format!(
                    "invalid session id `{session_id}`: use letters, numbers, `.`, `_`, `-`"
                )),
                other => {
                    CapabilityError::Io(format!("cannot open session `{session_id}`: {other}"))
                }
            })
    }
}

/// Hold a title preview to one line and `cap` characters: control characters
/// and whitespace collapse to single spaces, and a cut ends in an ellipsis
/// that counts toward the cap (the engine applies the same bound again).
fn sanitize_preview(text: &str, cap: usize) -> String {
    let mut collapsed = String::new();
    let mut last_space = false;
    for ch in text.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !last_space && !collapsed.is_empty() {
                collapsed.push(' ');
                last_space = true;
            }
        } else {
            collapsed.push(ch);
            last_space = false;
        }
    }
    let trimmed = collapsed.trim_end();
    if trimmed.chars().count() <= cap {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(cap.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Case-insensitive substring search; returns the byte offset in `hay` where
/// the match starts.
fn find_ci(hay: &str, needle: &[char]) -> Option<usize> {
    let &first = needle.first()?;
    for (at, ch) in hay.char_indices() {
        if !ch.to_lowercase().next().is_some_and(|lower| lower == first) {
            continue;
        }
        let mut expanded = hay[at..].chars().flat_map(char::to_lowercase);
        if needle.iter().all(|want| expanded.next() == Some(*want)) {
            return Some(at);
        }
    }
    None
}

/// A bounded single-line preview around a match: at most 40 characters before
/// it and the rest after, at most [`MAX_ARCHIVE_SNIPPET_CHARS`] characters in
/// all, with ellipses where the text was cut and whitespace collapsed.
fn snippet_around(hay: &str, at: usize) -> String {
    let chars: Vec<char> = hay.chars().collect();
    let match_char = hay[..at].chars().count();
    let total = chars.len();
    // Room for one ellipsis on each side, inside the cap.
    let inner = MAX_ARCHIVE_SNIPPET_CHARS.saturating_sub(2);
    let before = 40usize.min(match_char);
    let start = match_char - before;
    let end = (start + inner).min(total);
    let prefix = start > 0;
    let suffix = end < total;
    let raw: String = chars[start..end].iter().collect();
    let mut collapsed = String::new();
    let mut last_space = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !last_space && !collapsed.is_empty() {
                collapsed.push(' ');
                last_space = true;
            }
        } else {
            collapsed.push(ch);
            last_space = false;
        }
    }
    let collapsed = collapsed.trim().to_string();
    let mut out = String::new();
    if prefix {
        out.push('…');
    }
    let room = MAX_ARCHIVE_SNIPPET_CHARS.saturating_sub(usize::from(prefix) + usize::from(suffix));
    out.extend(collapsed.chars().take(room));
    if suffix {
        out.push('…');
    }
    out
}
