//! Lazy session creation (gh #122, EFG-034): a fresh session is a
//! handle plus a pending creation spec - no directory, no meta, no
//! log - until the first record lands. Split from `store.rs` under
//! the workspace's 1,200-line file ceiling.
//!
//! The pending registry lives on the store (shared across clones),
//! keyed by session id. `append` consumes the spec and materializes
//! (directory, meta, session-start, then the record); `rename` and
//! `record_model_used` edit the spec when nothing exists yet;
//! readers treat a missing directory as an empty root (never an
//! error); `close` skips what never materialized. Forks and clones
//! always write records at creation, so they stay eager.

use std::path::Path;

use super::store::{Session, SessionStore};
use crate::{Result, ids};

/// Creation intent for a session with no directory yet (gh #122).
#[derive(Debug, Clone)]
pub(crate) struct PendingSpec {
    /// Display title (renames rewrite this until materialize).
    pub title: String,
    /// Display form of the working directory (R7b).
    pub display_dir: String,
    /// Model last used, when chosen pre-materialize.
    pub model: Option<String>,
    /// Provider last used, when chosen pre-materialize.
    pub provider: Option<String>,
    /// Per-session extension overrides (gh #3), written with the meta on
    /// materialization.
    pub extensions: std::collections::BTreeMap<String, bool>,
}

impl SessionStore {
    /// A fresh session without touching disk (gh #122): the id is
    /// real, the directory lands on the first record.
    ///
    /// **Infallible without swallowing anything** (gh #339 finding 6). This used to
    /// be `new_pending_with_id(..).unwrap_or_else(|_| Session::new(String::new(),
    /// PathBuf::new()))`, and that fallback was a data-location bug rather than a
    /// tidy-up: an empty directory joins to the *relative* path `log.jsonl`, so the
    /// first append would have written a session log into whatever directory the
    /// process happened to be standing in, with no session root above it and nothing
    /// to tell the user. The only error `new_pending_with_id` can return is
    /// `InvalidId`, and the id here is **generated**, not read: `{now:013}-{entropy:08x}`
    /// is digits, a dash, and lowercase hex, which `valid_session_id` accepts for
    /// every `u64` of clock and entropy. So the constructor that cannot fail is the
    /// one that takes a generated id, and validation stays on the path that takes an
    /// id from outside.
    ///
    /// `a_pending_session_lands_under_the_sessions_root` pins the property the old
    /// fallback broke.
    pub fn new_pending(&self, project_dir: &Path, title: &str) -> Session {
        self.register_pending(project_dir, &ids::session_id(ids::now_ms()), title)
    }

    /// A fresh session under a chosen id, validating first like the
    /// eager creation (gh #69's rule - an id never escapes its
    /// project directory).
    pub fn new_pending_with_id(
        &self,
        project_dir: &Path,
        id: &str,
        title: &str,
    ) -> Result<Session> {
        if !crate::valid_session_id(id) {
            return Err(crate::Error::InvalidId { id: id.to_string() });
        }
        Ok(self.register_pending(project_dir, id, title))
    }

    /// Register the pending spec and hand back the handle: the half that cannot
    /// fail, private so no caller reaches it without `valid_session_id` unless it
    /// generated the id itself (`new_pending`, the only such caller).
    fn register_pending(&self, project_dir: &Path, id: &str, title: &str) -> Session {
        let canonical =
            std::fs::canonicalize(project_dir).unwrap_or_else(|_| project_dir.to_path_buf());
        let display = super::store::display_path(&canonical);
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.insert(
            id.to_string(),
            PendingSpec {
                title: title.to_string(),
                display_dir: display,
                model: None,
                provider: None,
                extensions: std::collections::BTreeMap::new(),
            },
        );
        // `register_pending`'s two callers guarantee a legal id: one generated
        // it, the other checked it (`new_pending_with_id`).
        Session::trusted(id.to_string(), self.project_dir(project_dir).join(id))
    }

    /// Materialize a pending session for an append (gh #122): the
    /// directory, meta, and session-start land first, in that order.
    /// `Ok(false)` when already real; the record follows.
    pub(crate) fn materialize(&self, session: &Session) -> Result<bool> {
        // Gh #625: **the pending entry is held until the header exists.** It
        // used to be removed first, so a failure between the removal and the
        // header left a session that no retry could materialize: the retry saw
        // no spec, wrote its record at line 1, and the log began with a `user`
        // (or a racing thread's `model-change`) instead of `session-start`.
        //
        // The lock is the store's one pending map, held across three small
        // writes. That serialises materialization for every session, which is
        // the price of not needing a per-id lock for a path that runs once per
        // session; the critical section is a directory create, a `meta.json` and
        // one line.
        // ponytail: one map lock; a per-id lock if materialization ever grows a
        // slow step (an fsync, a network call).
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(spec) = pending.get(session.id()).cloned() else {
            // Not pending: a real session (or a directory an older build left
            // behind). The belt below still guarantees the header.
            drop(pending);
            self.ensure_header(session)?;
            return Ok(false);
        };
        if session.meta_path().is_file() {
            // A present meta wins over a stale spec, so two creators never
            // clobber each other - but the log may still lack its header if the
            // previous attempt failed between the two writes (gh #625).
            pending.remove(session.id());
            drop(pending);
            self.ensure_header(session)?;
            return Ok(false);
        }
        let now = ids::now_ms();
        let dir = session.dir();
        lca_permissions::ensure_private_dir(&self.sessions_dir())?;
        if let Some(parent) = dir.parent() {
            lca_permissions::ensure_private_dir(parent)?;
        }
        lca_permissions::ensure_private_dir(dir)?;
        let meta = super::store::SessionMeta {
            format_version: lca_protocol::FORMAT_VERSION,
            created_ms: now,
            agent_version: env!("CARGO_PKG_VERSION").to_string(),
            model: spec.model,
            provider: spec.provider,
            working_dir: spec.display_dir.clone(),
            title: spec.title,
            parent_session: None,
            parent_record: None,
            truncated_session: false,
            extensions: spec.extensions.clone(),
        };
        super::store::write_atomic(&session.meta_path(), &serde_json::to_vec_pretty(&meta)?)?;
        // The header is written through the line path, not `append`: `append`
        // takes this same lock.
        self.append_line(
            session,
            &lca_protocol::Record::SessionStart {
                v: lca_protocol::FORMAT_VERSION,
                ts: now,
                agent_version: env!("CARGO_PKG_VERSION").to_string(),
                abi_version: super::ABI_VERSION.to_string(),
                working_dir: spec.display_dir,
            },
        )?;
        // Only now is the session real: the spec leaves and the lock releases.
        pending.remove(session.id());
        Ok(true)
    }

    /// A log that exists begins with its header (gh #625).
    ///
    /// Two states need this: a retry that failed between `meta.json` and the
    /// header (the meta is there, the log is not), and a directory an older
    /// build left behind. The first is repaired from the meta the store itself
    /// wrote; the second is refused, because the store cannot invent a working
    /// directory for a session it never created - and writing a record there is
    /// how a headerless log happens.
    fn ensure_header(&self, session: &Session) -> Result<()> {
        if !session.dir().is_dir() {
            return Ok(());
        }
        let has_header =
            session.log_path().is_file() && std::fs::metadata(session.log_path())?.len() > 0;
        if has_header {
            return Ok(());
        }
        if !session.meta_path().is_file() {
            return Err(crate::Error::Io(std::io::Error::other(format!(
                "session directory {} has no meta.json, so it is not a session this store \
                 created; refusing to write a record into it",
                session.dir().display()
            ))));
        }
        let meta = self.meta(session)?;
        self.append_line(
            session,
            &lca_protocol::Record::SessionStart {
                v: lca_protocol::FORMAT_VERSION,
                ts: meta.created_ms,
                agent_version: meta.agent_version.clone(),
                abi_version: super::ABI_VERSION.to_string(),
                working_dir: meta.working_dir,
            },
        )
    }

    /// Open a session that may never have materialized (gh #122): an
    /// existing directory opens strictly (corruption still errors; a
    /// deleted session still refuses); a pending id from this run
    /// yields a bare handle that reads empty until the first record
    /// lands.
    pub fn open_or_pending(&self, project_dir: &Path, id: &str) -> Result<Session> {
        match self.session(project_dir, id) {
            Ok(session) => Ok(session),
            Err(_) => {
                if !crate::valid_session_id(id) {
                    return Err(crate::Error::InvalidId { id: id.to_string() });
                }
                let pending = self
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if !pending.contains_key(id) {
                    return Err(crate::Error::UnknownSession { id: id.to_string() });
                }
                drop(pending);
                Ok(Session::trusted(
                    id.to_string(),
                    self.project_dir(project_dir).join(id),
                ))
            }
        }
    }

    /// Ensure a session exists on disk (gh #122): materialize when
    /// pending (attachment staging takes this path - content stages
    /// only into a real directory).
    pub fn ensure_materialized(&self, session: &Session) -> Result<bool> {
        self.materialize(session)
    }
}
