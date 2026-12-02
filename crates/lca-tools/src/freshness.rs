//! File freshness: which files this session has seen, and the one gate a write
//! or edit must pass (FR-TOOL-2, gh #117, gh #628).
//!
//! # One tracker, one scope, one rule
//!
//! The gate used to live in **two unsynchronized tables** - a per-executor
//! `ReadTracker` and a process-global `READ_REGISTRY` - plus a process-wide
//! `EDIT_REQUIRES_READ` atomic. Whichever path wrote recorded into one of them
//! and whichever path checked consulted the other, so a read through an
//! extension's `fs_read` was invisible to the built-in `edit` (spurious refusal)
//! and a session's reads leaked into the next session's (spurious allowance).
//!
//! Now there is one object with one lifetime, the session's:
//!
//! * [`FileFreshnessTracker`] is owned by the tool executor's session - the same
//!   lifetime the old per-executor tracker had - and handed to the extension
//!   host so `fs_read`/`fs_write` consult the same instance. There is no global.
//! * The gate value lives **inside** it (`require_read_before_overwrite`), so the
//!   flag and the table cannot disagree and one session's setting cannot leak
//!   into another's.
//! * The interface shares one executor across its tabs, so the executor clears
//!   the tracker when the session it is driving changes
//!   (`ToolExecutor::enter_session`).
//!
//! # What "fresh" means
//!
//! **A content fingerprint**: the 64-bit hash of the file's bytes
//! ([`fingerprint`]). Not an mtime - an mtime says "something touched this",
//! and `git checkout`, a `touch`, or a formatter that rewrites identical bytes
//! all move it without changing what the model was shown. A file is fresh when
//! the bytes on disk hash to the same value as the bytes this session observed.
//! The fingerprint never leaves the process (nothing persists it), so its
//! stability across Rust versions is irrelevant.
//!
//! # What does not count as a read
//!
//! Only a path that **presents the file's contents to the model** records an
//! observation: the `read` tool's returned window, an extension's `fs_read`, a
//! `write`/`edit`'s own new bytes (the model wrote them), and the host's
//! post-hook re-observation of a file a formatter rewrote. A read the model
//! never saw does not count: `read` records **after** the offset and line-cap
//! checks, so `read(offset: 99999)` - which returns "beyond end of file" - and a
//! first line too long to show leave the path unread. The gate exists to make
//! the model read what it edits.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The bytes' fingerprint: two sessions that read the same bytes agree, and a
/// file that changed at all does not.
pub(crate) fn fingerprint(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// The key a path is filed under.
///
/// Canonicalized so the *same file* reached by two spellings is one entry: the
/// built-in tools record the path they resolved, `fs_write` records the path its
/// scope resolved, and on macOS `/var` is a symlink to `/private/var` while
/// Windows mixes `\\?\` verbatim prefixes with plain paths. Falls back to the
/// path as given when it cannot be canonicalized (a file about to be created).
fn key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[derive(Debug, Default)]
struct Inner {
    require_read: bool,
    observed: HashMap<PathBuf, u64>,
}

/// A session's file-freshness record and its gate (FR-TOOL-2).
///
/// Cheap to share: every field is behind one mutex, and the critical sections
/// are a hash-map hit.
#[derive(Debug)]
pub struct FileFreshnessTracker {
    inner: Mutex<Inner>,
}

impl FileFreshnessTracker {
    /// A tracker whose gate is `require_read`.
    ///
    /// The tool executor starts with it **on** (the historical behavior every
    /// row pins, gh #117); a bare capability engine starts with it **off**,
    /// which is what extension writes did before there was a session setting to
    /// follow (gh #436).
    pub fn new(require_read: bool) -> Self {
        FileFreshnessTracker {
            inner: Mutex::new(Inner {
                require_read,
                observed: HashMap::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether a write or edit must have seen the file first.
    pub fn require_read(&self) -> bool {
        self.lock().require_read
    }

    /// Set the gate (the host applies `tool.edit_requires_read` per session).
    pub fn set_require_read(&self, required: bool) {
        self.lock().require_read = required;
    }

    /// Record that this session observed `path` with these bytes.
    pub fn observe(&self, path: &Path, bytes: &[u8]) {
        let digest = fingerprint(bytes);
        self.lock().observed.insert(key(path), digest);
    }

    /// Whether this session observed `path` **as** these bytes.
    pub fn is_fresh(&self, path: &Path, current: &[u8]) -> bool {
        let digest = fingerprint(current);
        self.lock()
            .observed
            .get(&key(path))
            .is_some_and(|known| *known == digest)
    }

    /// The one rule every writer asks: may this session overwrite `path`?
    ///
    /// Allowed when the gate is off, when there is nothing to overwrite (a new
    /// file is nothing to be stale against), or when the bytes on disk are the
    /// bytes this session observed. A refusal is a marker, not a message: the
    /// caller words it with the path spelling **it** was given, so the model
    /// reads the name it asked for rather than an absolute path it never saw
    /// ([`stale_read_refusal`] is that sentence).
    pub fn check(&self, path: &Path, existing: Option<&[u8]>) -> Result<(), StaleRead> {
        match existing {
            Some(existing) if self.require_read() && !self.is_fresh(path, existing) => {
                Err(StaleRead)
            }
            _ => Ok(()),
        }
    }

    /// Forget every observation (a new session in a shared executor).
    ///
    /// The **gate value stays**: it is the operator's setting, not session state.
    pub fn clear(&self) {
        self.lock().observed.clear();
    }
}

/// A write or edit refused because this session has not seen the file's current
/// bytes (the gate is on and the observation is missing or older than what is on
/// disk). Carries no data: the caller words the refusal with the path it was
/// given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaleRead;

/// The refusal every writer gives when the gate is on and the read is not fresh
/// (gh #436). One string, so a user cannot meet two messages for one rule.
pub fn stale_read_refusal(path: &str) -> String {
    format!(
        "The file {path} changed since it was last read (or was never read this session). \
         Read it again before editing."
    )
}
