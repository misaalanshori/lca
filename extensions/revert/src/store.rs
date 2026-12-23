//! The snapshot store: manifests, content-addressed blobs, checkpoints, and
//! restore planning in the extension's own `private` fs scope.
//!
//! Layout under the `private` scope, keyed by session id (so two sessions, in
//! one process or across tabs, never share a baseline):
//!
//! ```text
//! revert/v1/sessions/<key>/start              session-start snapshot hash
//! revert/v1/sessions/<key>/pre                the current turn's pre-turn hash
//! revert/v1/sessions/<key>/pre_turn           the current turn's 1-based turn number
//! revert/v1/sessions/<key>/pre_turn_record    the current turn's user record id (gh #667)
//! revert/v1/sessions/<key>/retention.json     fixed-size pruning count (gh #676)
//! revert/v1/sessions/<key>/snap/<hash>.json   one manifest per distinct tree
//! revert/v1/sessions/<key>/blob/<hash>        file bytes, content-addressed
//! revert/v1/sessions/<key>/ckpt/<seq>.json    recorded end-of-turn checkpoints
//! ```
//!
//! Checkpoints written before gh #394 AC4 carry no `turn` field. Such a
//! checkpoint is read at its sequence number (`seq`), the old store's only
//! ordering, so an existing store keeps working for `to-turn`. Since gh #667 a
//! new checkpoint also carries `turn_record_id`, the record id of the non-steer
//! user record that started the turn; old checkpoints without it stay valid and
//! read exactly as before. `retention.json` holds only one fixed-size counter
//! (`pruned_count`) so an absent checkpoint can be told from an evicted one
//! (gh #676) without keeping old snapshots or per-checkpoint tombstones.
//!
//! The turn counter itself lives in the extension's `state` bag, keyed by
//! session id, because the `hooks` and `command` worlds are separate guest
//! instances with separate memories; the store's `pre_turn` marker carries the
//! active turn from `pre-turn` to `post-turn-end` within one turn.
//!
//! Nothing here touches the workspace's `.git`; `.git`, `target` and
//! `node_modules` are skipped by the walk exactly as the agent's own walker
//! skips them ([`SKIP_DIRS`]). Files over [`MAX_FILE_BYTES`] are **omitted**
//! from snapshots and listed honestly by `/diff`; a restore that would need one
//! refuses naming the path and the cap. Retention is [`MAX_CHECKPOINTS`] turn
//! checkpoints per session plus the session-start baseline; unreferenced
//! snapshots and blobs are garbage-collected on every checkpoint.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Per-file snapshot cap: one mebibyte.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Most files one snapshot tracks before refusing the snapshot.
pub const MAX_FILES: usize = 2000;
/// Total tracked bytes one snapshot may hold before refusing it.
pub const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// Turn checkpoints kept per session (the session-start baseline is always kept).
pub const MAX_CHECKPOINTS: usize = 8;
/// Directory names never walked (the same three the agent's own walker skips).
pub const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules"];
/// Nesting cap so a symlink loop cannot recurse forever.
pub const MAX_DEPTH: usize = 32;
const MANIFEST_VERSION: u32 = 1;

/// One filesystem stat as the capability returns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    /// Whether the path is a directory.
    pub is_dir: bool,
    /// Byte length.
    pub len: u64,
}

/// The extension's always-granted `state` bag surface, needed only for the
/// per-session turn counter. The WASM adapter and the unit rows' in-memory bag
/// both implement it, so the counter logic is testable without a runtime.
pub trait StateBag {
    /// Read one key from this extension's own state bag (`None` when absent).
    fn read_state(&self, key: &str) -> Option<Vec<u8>>;
    /// Write one key into this extension's own state bag.
    fn write_state(&self, key: &str, value: &[u8]) -> Result<(), String>;
}

/// One active-branch turn identity (gh #667): sees the same branch-local
/// numbering the host `/tree` uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnIdentity {
    /// 1-based branch-local turn number.
    pub number: u32,
    /// Session-log record id of the turn's non-steer user record.
    pub record_id: String,
}

/// The host's active-branch turn resolver (gh #667): the WASM adapter maps it
/// onto `lca:host/session-turns`; unit rows script it directly. The default
/// implementation is the legacy no-source host: everything is `None` and
/// `available` is false, so old linear checkpoint files keep the old
/// `seq`/`turn` behaviour.
pub trait TurnLookup {
    /// Whether the host installed an active-branch resolver at all. False in
    /// legacy unit rows and a host with no turn source.
    fn available(&self) -> bool {
        false
    }
    /// The current turn on the active branch.
    fn current(&self) -> Option<TurnIdentity> {
        None
    }
    /// The branch-local turn `number`.
    fn at(&self, _number: u32) -> Option<TurnIdentity> {
        None
    }
    /// The active-branch turn containing `record_id`.
    fn of_record(&self, _record_id: &str) -> Option<TurnIdentity> {
        None
    }
}

/// The legacy no-source resolver: old linear `to-turn N` keeps matching
/// checkpoint `turn`/`seq` ordinals as it did before gh #667.
#[derive(Debug, Clone, Copy, Default)]
pub struct LegacyTurns;

impl TurnLookup for LegacyTurns {}

/// The filesystem surface the store needs; the WASM adapter and the tests'
/// in-memory filesystem both implement it, so the logic runs identically in
/// the sandbox and in unit rows.
pub trait RevertFs {
    /// Read one file; `Ok(None)` when it does not exist.
    fn read(&self, scope: &str, path: &str) -> Result<Option<Vec<u8>>, String>;
    /// Write one file (creating parents).
    fn write(&self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), String>;
    /// Delete one file; a missing file is a no-op.
    fn delete(&self, scope: &str, path: &str) -> Result<(), String>;
    /// List one directory's entry names; a missing directory is empty.
    fn list(&self, scope: &str, path: &str) -> Result<Vec<String>, String>;
    /// Stat one path; `Ok(None)` when it does not exist.
    fn stat(&self, scope: &str, path: &str) -> Result<Option<Stat>, String>;
}

/// One tracked file in a snapshot manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Workspace-relative path with `/` separators.
    pub path: String,
    /// SHA-256 of the bytes, lowercase hex.
    pub hash: String,
    /// Byte length.
    pub size: u64,
}

/// One file the snapshot could not take, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Omitted {
    /// Workspace-relative path.
    pub path: String,
    /// Guest-readable reason (size cap, refusal, ...).
    pub reason: String,
}

/// One snapshot: every tracked file's hash and every omitted file's reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Format version (`1`).
    pub version: u32,
    /// Tracked files, sorted by path.
    pub entries: Vec<Entry>,
    /// Files that could not be tracked, sorted by path.
    pub omitted: Vec<Omitted>,
}

/// One turn checkpoint: the pre-turn and end-of-turn snapshot hashes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Monotonic sequence within the session (1-based).
    pub seq: u32,
    /// Snapshot hash the turn started from (the restore point).
    pub pre: String,
    /// Snapshot hash the turn ended on.
    pub end: String,
    /// Turn status label (`ok` / `error`), for the record.
    #[serde(default)]
    pub status: String,
    /// 1-based turn number this checkpoint belongs to; absent on checkpoints
    /// written before gh #394 AC4, which are read at their `seq` order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u32>,
    /// Record id of the non-steer user record that started this turn (gh #667);
    /// absent on legacy checkpoints written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_record_id: Option<String>,
}

impl Checkpoint {
    /// The turn number this checkpoint belongs to: its recorded `turn`, or its
    /// `seq` for a pre-existing checkpoint that predates the field.
    #[must_use]
    pub fn turn_number(&self) -> u32 {
        self.turn.unwrap_or(self.seq)
    }
}

/// Fixed-size retention metadata (gh #676): how many checkpoints have ever been
/// pruned for this session. One scalar keeps the metadata bounded while still
/// distinguishing "no checkpoint ever existed" from "the checkpoint was
/// evicted"; the FIFO pruning order proves any surviving earlier checkpoint is
/// not separated from a later target by an evicted one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retention {
    /// Total checkpoints removed by retention for this session.
    #[serde(default)]
    pub pruned_count: u64,
}

/// A scanned workspace: its manifest, its hash, and the bytes of every tracked
/// file (deduplicated by content hash).
#[derive(Debug, Clone)]
pub struct Scanned {
    /// The workspace tree manifest.
    pub manifest: Manifest,
    /// SHA-256 of the canonical manifest JSON.
    pub hash: String,
    /// Content hash -> bytes for every entry.
    pub blobs: BTreeMap<String, Vec<u8>>,
}

impl Manifest {
    /// Whether a tracked file's content is known in this manifest.
    #[must_use]
    pub fn entry(&self, path: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.path == path)
    }
}

/// The state of one path in a manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathState<'a> {
    /// Absent from the workspace.
    Absent,
    /// Tracked, with its entry.
    Present(&'a Entry),
    /// Not snapshotted, with the reason.
    Omitted(&'a str),
}

/// A path-indexed view of a manifest.
pub struct ManifestIndex<'a> {
    entries: BTreeMap<&'a str, &'a Entry>,
    omitted: BTreeMap<&'a str, &'a str>,
}

impl<'a> ManifestIndex<'a> {
    /// Index one manifest by path.
    #[must_use]
    pub fn new(manifest: &'a Manifest) -> Self {
        ManifestIndex {
            entries: manifest
                .entries
                .iter()
                .map(|entry| (entry.path.as_str(), entry))
                .collect(),
            omitted: manifest
                .omitted
                .iter()
                .map(|item| (item.path.as_str(), item.reason.as_str()))
                .collect(),
        }
    }

    /// The path's state in this manifest.
    #[must_use]
    pub fn state(&self, path: &str) -> PathState<'a> {
        if let Some(entry) = self.entries.get(path) {
            PathState::Present(entry)
        } else if let Some(reason) = self.omitted.get(path) {
            PathState::Omitted(reason)
        } else {
            PathState::Absent
        }
    }

    /// Every path the manifest knows about, tracked or omitted.
    fn paths(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.entries.keys().chain(self.omitted.keys()).copied()
    }
}

/// Lowercase hex SHA-256.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// One action a restore plan applies to the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreAction {
    /// Write these exact bytes to this workspace-relative path.
    Write {
        /// Workspace-relative path.
        path: String,
        /// Bytes from the snapshot blob.
        bytes: Vec<u8>,
    },
    /// Remove this workspace-relative path (it did not exist in the target).
    Delete {
        /// Workspace-relative path.
        path: String,
    },
}

impl RestoreAction {
    /// The workspace-relative path this action targets.
    #[must_use]
    pub fn path(&self) -> &str {
        match self {
            RestoreAction::Write { path, .. } | RestoreAction::Delete { path } => path,
        }
    }
}

/// What applying a restore plan changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    /// Files written back from the snapshot.
    pub restored: usize,
    /// Files added after the snapshot that were removed.
    pub removed: usize,
    /// Every path the plan touched, sorted.
    pub paths: Vec<String>,
}

/// A session store key, safe as a filename: the id itself when it is already
/// filename-safe and short, else a hash-prefixed token; `default` without one.
#[must_use]
pub fn session_key(session_id: Option<&str>) -> String {
    match session_id {
        Some(id)
            if !id.is_empty()
                && id.len() <= 64
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_') =>
        {
            id.to_string()
        }
        Some(id) if !id.is_empty() => {
            let hash = sha256_hex(id.as_bytes());
            format!("s-{}", hash.get(..32).unwrap_or(&hash))
        }
        _ => "default".to_string(),
    }
}

/// The private-scope directory one session's snapshots live under.
#[must_use]
pub fn session_base(session_id: Option<&str>) -> String {
    format!("revert/v1/sessions/{}", session_key(session_id))
}

/// Validate a workspace-relative path before it is used to read, write, or
/// delete anything: no absolute path, no drive letter, no NUL, no backslash,
/// no `.`/`..`/empty segment, and never inside an ignored directory (so a
/// corrupted store can never be aimed at `.git/index`).
///
/// # Errors
///
/// A named refusal saying which rule the path broke.
pub fn validate_rel_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("an empty path is refused".to_string());
    }
    if path.contains('\0') {
        return Err(format!("path `{path}` contains a NUL byte; refused"));
    }
    if path.contains('\\') {
        return Err(format!(
            "path `{path}` contains a backslash; workspace paths use `/`"
        ));
    }
    if path.starts_with('/') {
        return Err(format!(
            "path `{path}` is absolute; snapshot paths must stay inside the workspace"
        ));
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!(
            "path `{path}` names a drive; snapshot paths must stay inside the workspace"
        ));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!(
                "path `{path}` leaves the workspace (segment `{segment}`); refused"
            ));
        }
        if SKIP_DIRS.contains(&segment) {
            return Err(format!(
                "path `{path}` is inside ignored directory `{segment}`; refused"
            ));
        }
    }
    Ok(())
}

/// The SHA-256 of a manifest's canonical JSON.
fn manifest_hash(manifest: &Manifest) -> Result<String, String> {
    let bytes = serde_json::to_vec(manifest)
        .map_err(|err| format!("cannot serialize snapshot manifest: {err}"))?;
    Ok(sha256_hex(&bytes))
}

fn parse_manifest(bytes: &[u8]) -> Result<Manifest, String> {
    let manifest: Manifest = serde_json::from_slice(bytes)
        .map_err(|err| format!("snapshot manifest is unreadable: {err}"))?;
    if manifest.version != MANIFEST_VERSION {
        return Err(format!(
            "snapshot manifest version {} is not supported (expected {MANIFEST_VERSION})",
            manifest.version
        ));
    }
    for entry in &manifest.entries {
        validate_rel_path(&entry.path)?;
    }
    for item in &manifest.omitted {
        validate_rel_path(&item.path)?;
    }
    Ok(manifest)
}

struct ScanState<'a> {
    fs: &'a dyn RevertFs,
    entries: Vec<Entry>,
    omitted: Vec<Omitted>,
    blobs: BTreeMap<String, Vec<u8>>,
    total: usize,
}

fn walk(state: &mut ScanState<'_>, dir: &str, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        state.omitted.push(Omitted {
            path: dir.to_string(),
            reason: format!("directory nesting exceeds {MAX_DEPTH} levels"),
        });
        return Ok(());
    }
    let listed = state
        .fs
        .list("workspace", if dir.is_empty() { "." } else { dir });
    let mut names = match listed {
        Ok(names) => names,
        Err(err) => {
            if dir.is_empty() {
                return Err(format!("cannot read the workspace: {err}"));
            }
            state.omitted.push(Omitted {
                path: dir.to_string(),
                reason: format!("directory refused: {err}"),
            });
            return Ok(());
        }
    };
    names.sort();
    for name in names {
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
            || name.contains('\0')
        {
            state.omitted.push(Omitted {
                path: name,
                reason: "unsafe entry name; refused".to_string(),
            });
            continue;
        }
        if SKIP_DIRS.contains(&name.as_str()) {
            continue;
        }
        let path = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        let stat = match state.fs.stat("workspace", &path) {
            Ok(Some(stat)) => stat,
            Ok(None) => continue,
            Err(err) => {
                state.omitted.push(Omitted {
                    path,
                    reason: format!("cannot stat: {err}"),
                });
                continue;
            }
        };
        if stat.is_dir {
            walk(state, &path, depth + 1)?;
            continue;
        }
        if stat.len > MAX_FILE_BYTES {
            state.omitted.push(Omitted {
                path,
                reason: format!(
                    "{len} bytes exceeds the {MAX_FILE_BYTES} byte per-file snapshot cap",
                    len = stat.len
                ),
            });
            continue;
        }
        let bytes = match state.fs.read("workspace", &path) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(err) => {
                state.omitted.push(Omitted {
                    path,
                    reason: format!("cannot read: {err}"),
                });
                continue;
            }
        };
        if state.entries.len() >= MAX_FILES {
            return Err(format!(
                "the workspace tracks more than {MAX_FILES} files; snapshot refused"
            ));
        }
        state.total = state.total.saturating_add(bytes.len());
        if state.total > MAX_TOTAL_BYTES {
            return Err(format!(
                "the workspace exceeds the {MAX_TOTAL_BYTES} byte snapshot cap; snapshot refused"
            ));
        }
        let hash = sha256_hex(&bytes);
        state.entries.push(Entry {
            path: path.clone(),
            hash: hash.clone(),
            size: bytes.len() as u64,
        });
        state.blobs.entry(hash).or_insert(bytes);
    }
    Ok(())
}

/// Scan the physical workspace through the granted `workspace` scope.
///
/// # Errors
///
/// A named refusal when the workspace cannot be listed or a cap is crossed.
pub fn scan_workspace(fs: &dyn RevertFs) -> Result<Scanned, String> {
    let mut state = ScanState {
        fs,
        entries: Vec::new(),
        omitted: Vec::new(),
        blobs: BTreeMap::new(),
        total: 0,
    };
    walk(&mut state, "", 0)?;
    state
        .entries
        .sort_by(|left, right| left.path.cmp(&right.path));
    state
        .omitted
        .sort_by(|left, right| left.path.cmp(&right.path));
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        entries: state.entries,
        omitted: state.omitted,
    };
    let hash = manifest_hash(&manifest)?;
    Ok(Scanned {
        manifest,
        hash,
        blobs: state.blobs,
    })
}

fn read_text(fs: &dyn RevertFs, path: &str) -> Result<Option<String>, String> {
    match fs.read("private", path)? {
        None => Ok(None),
        Some(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| format!("store file `{path}` is not UTF-8")),
    }
}

fn write_text(fs: &dyn RevertFs, path: &str, text: &str) -> Result<(), String> {
    fs.write("private", path, text.as_bytes())
}

fn blob_path(base: &str, hash: &str) -> String {
    format!("{base}/blob/{hash}")
}

fn snap_path(base: &str, hash: &str) -> String {
    format!("{base}/snap/{hash}.json")
}

fn persist_scanned(fs: &dyn RevertFs, base: &str, scanned: &Scanned) -> Result<(), String> {
    for (hash, bytes) in &scanned.blobs {
        let path = blob_path(base, hash);
        if fs.stat("private", &path)?.is_none() {
            fs.write("private", &path, bytes)?;
        }
    }
    let snapshot = snap_path(base, &scanned.hash);
    if fs.stat("private", &snapshot)?.is_none() {
        let bytes = serde_json::to_vec(&scanned.manifest)
            .map_err(|err| format!("cannot serialize snapshot manifest: {err}"))?;
        fs.write("private", &snapshot, &bytes)?;
    }
    Ok(())
}

fn read_blob_at(fs: &dyn RevertFs, base: &str, hash: &str) -> Result<Vec<u8>, String> {
    match fs.read("private", &blob_path(base, hash))? {
        Some(bytes) => Ok(bytes),
        None => Err(format!(
            "snapshot blob `{hash}` is missing from this extension's private store"
        )),
    }
}

/// Read one snapshot blob by content hash.
///
/// # Errors
///
/// A missing blob names the hash.
pub fn read_blob(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    hash: &str,
) -> Result<Vec<u8>, String> {
    read_blob_at(fs, &session_base(session_id), hash)
}

fn checkpoint_path(base: &str, seq: u32) -> String {
    format!("{base}/ckpt/{seq:04}.json")
}

fn checkpoint_seqs(fs: &dyn RevertFs, base: &str) -> Result<Vec<u32>, String> {
    let mut seqs: Vec<u32> = fs
        .list("private", &format!("{base}/ckpt"))?
        .into_iter()
        .filter_map(|name| {
            name.strip_suffix(".json")
                .and_then(|stem| stem.parse::<u32>().ok())
        })
        .collect();
    seqs.sort_unstable();
    Ok(seqs)
}

/// The state-bag key holding one session's turn counter.
#[must_use]
pub fn turn_state_key(session_id: Option<&str>) -> String {
    format!("turn.{}", session_key(session_id))
}

fn parse_turn_bytes(bytes: &[u8]) -> Option<u32> {
    std::str::from_utf8(bytes)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|turn| *turn > 0)
}

fn pre_turn_marker(base: &str) -> String {
    format!("{base}/pre_turn")
}

fn pre_turn_record_marker(base: &str) -> String {
    format!("{base}/pre_turn_record")
}

fn retention_file(base: &str) -> String {
    format!("{base}/retention.json")
}

/// The session's retention metadata; absence is a fresh/unpruned store.
///
/// # Errors
///
/// A malformed retention file.
pub fn retention(fs: &dyn RevertFs, session_id: Option<&str>) -> Result<Retention, String> {
    let base = session_base(session_id);
    let Some(text) = read_text(fs, &retention_file(&base))? else {
        return Ok(Retention::default());
    };
    serde_json::from_str(&text)
        .map_err(|err| format!("revert retention metadata is unreadable: {err}"))
}

/// The highest turn recorded in the private store, from the pending pre-turn
/// marker and every checkpoint (whose missing `turn` reads as `seq`). Used to
/// seed the state-bag counter when an older store is upgraded.
fn recorded_turn(fs: &dyn RevertFs, session_id: Option<&str>) -> Result<u32, String> {
    let base = session_base(session_id);
    let mut highest = read_text(fs, &pre_turn_marker(&base))?
        .and_then(|text| text.trim().parse::<u32>().ok())
        .unwrap_or(0);
    highest = highest.max(
        checkpoints(fs, session_id)?
            .iter()
            .map(Checkpoint::turn_number)
            .max()
            .unwrap_or(0),
    );
    Ok(highest)
}

/// Increment and return the per-session turn number in the `state` bag.
///
/// The read is compared with the private store's recorded turn so a store
/// written before the state counter existed continues from its last recorded
/// checkpoint instead of restarting at 1. A state write failure is ignored
/// here: the turn still gets its number and its snapshot.
pub fn begin_turn(fs: &dyn RevertFs, state: &dyn StateBag, session_id: Option<&str>) -> u32 {
    let key = turn_state_key(session_id);
    let counter = state
        .read_state(&key)
        .and_then(|bytes| parse_turn_bytes(&bytes))
        .unwrap_or(0);
    let recorded = recorded_turn(fs, session_id).unwrap_or(0);
    let next = counter.max(recorded).saturating_add(1);
    let _ = state.write_state(&key, next.to_string().as_bytes());
    next
}

/// The current turn number recorded by [`begin_turn`] for this session, when
/// one exists.
#[must_use]
pub fn current_turn(state: &dyn StateBag, session_id: Option<&str>) -> Option<u32> {
    state
        .read_state(&turn_state_key(session_id))
        .and_then(|bytes| parse_turn_bytes(&bytes))
}

/// Persist a pre-turn snapshot and point the turn's `pre` marker at it. The
/// first pre-turn of a session also writes the session-start baseline.
///
/// This old two-argument entry point keeps the store's own turn sequence for
/// tests and callers without a state bag; the extension hooks use
/// [`begin_turn`] plus [`take_pre_turn_with_turn`].
///
/// # Errors
///
/// A named refusal from the scan or the store write.
pub fn take_pre_turn(fs: &dyn RevertFs, session_id: Option<&str>) -> Result<(), String> {
    let next = recorded_turn(fs, session_id)?.saturating_add(1);
    take_pre_turn_with_turn(fs, session_id, next)
}

/// Persist a pre-turn snapshot for a known turn number and point the turn's
/// `pre` and `pre_turn` markers at it (legacy entry point without a record id).
///
/// # Errors
///
/// A named refusal from the scan or the store write.
pub fn take_pre_turn_with_turn(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    turn: u32,
) -> Result<(), String> {
    take_pre_turn_for_turn(fs, session_id, turn, None)
}

/// Persist a pre-turn snapshot for a known turn number and optional stable
/// turn record id (gh #667). A stale `pre_turn_record` marker from an older
/// turn is deleted when the new turn has no record id, so no turn inherits a
/// previous identity.
///
/// # Errors
///
/// A named refusal from the scan or the store write.
pub fn take_pre_turn_for_turn(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    turn: u32,
    turn_record_id: Option<&str>,
) -> Result<(), String> {
    let base = session_base(session_id);
    let scanned = scan_workspace(fs)?;
    persist_scanned(fs, &base, &scanned)?;
    write_text(fs, &format!("{base}/pre"), &scanned.hash)?;
    write_text(fs, &pre_turn_marker(&base), &turn.to_string())?;
    let record_marker = pre_turn_record_marker(&base);
    match turn_record_id.filter(|id| !id.is_empty()) {
        Some(record_id) => write_text(fs, &record_marker, record_id)?,
        None => fs.delete("private", &record_marker)?,
    }
    if read_text(fs, &format!("{base}/start"))?.is_none() {
        write_text(fs, &format!("{base}/start"), &scanned.hash)?;
    }
    Ok(())
}

/// What [`take_post_turn`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostTurn {
    /// No pre-turn snapshot existed for this session (the pre-turn hook was
    /// refused or skipped).
    NoBaseline,
    /// The physical tree equals the pre-turn snapshot: no checkpoint recorded.
    Unchanged,
    /// A checkpoint was recorded at this sequence number.
    Recorded {
        /// Sequence number of the checkpoint.
        seq: u32,
    },
}

/// Record an end-of-turn checkpoint only when the physical tree changed.
///
/// # Errors
///
/// A named refusal from the scan or the store write.
pub fn take_post_turn(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    status: &str,
) -> Result<PostTurn, String> {
    let base = session_base(session_id);
    let Some(pre) = read_text(fs, &format!("{base}/pre"))? else {
        return Ok(PostTurn::NoBaseline);
    };
    let pre = pre.trim().to_string();
    let scanned = scan_workspace(fs)?;
    if scanned.hash == pre {
        return Ok(PostTurn::Unchanged);
    }
    persist_scanned(fs, &base, &scanned)?;
    let seq = checkpoint_seqs(fs, &base)?.last().copied().unwrap_or(0) + 1;
    let turn = read_text(fs, &pre_turn_marker(&base))?
        .and_then(|text| text.trim().parse::<u32>().ok())
        .filter(|turn| *turn > 0);
    let turn_record_id = read_text(fs, &pre_turn_record_marker(&base))?
        .map(|text| text.trim().to_string())
        .filter(|id| !id.is_empty());
    let checkpoint = Checkpoint {
        seq,
        pre,
        end: scanned.hash,
        status: status.to_string(),
        turn,
        turn_record_id,
    };
    let bytes = serde_json::to_vec(&checkpoint)
        .map_err(|err| format!("cannot serialize checkpoint: {err}"))?;
    fs.write("private", &checkpoint_path(&base, seq), &bytes)?;
    prune_and_gc(fs, &base)?;
    Ok(PostTurn::Recorded { seq })
}

/// Drop checkpoints beyond [`MAX_CHECKPOINTS`] and delete snapshots and blobs
/// no surviving checkpoint, the session-start baseline, or the pending pre-turn
/// snapshot references.
fn prune_and_gc(fs: &dyn RevertFs, base: &str) -> Result<(), String> {
    let seqs = checkpoint_seqs(fs, base)?;
    let mut pruned = 0u64;
    if seqs.len() > MAX_CHECKPOINTS {
        for seq in seqs.iter().take(seqs.len() - MAX_CHECKPOINTS) {
            fs.delete("private", &checkpoint_path(base, *seq))?;
            pruned = pruned.saturating_add(1);
        }
    }
    if pruned > 0 {
        let path = retention_file(base);
        let mut current = match read_text(fs, &path)? {
            Some(text) => serde_json::from_str::<Retention>(&text)
                .map_err(|err| format!("revert retention metadata is unreadable: {err}"))?,
            None => Retention::default(),
        };
        current.pruned_count = current.pruned_count.saturating_add(pruned);
        let bytes = serde_json::to_vec(&current)
            .map_err(|err| format!("cannot serialize retention metadata: {err}"))?;
        fs.write("private", &path, &bytes)?;
    }
    let surviving = checkpoint_seqs(fs, base)?;
    let mut referenced: BTreeSet<String> = BTreeSet::new();
    if let Some(start) = read_text(fs, &format!("{base}/start"))? {
        referenced.insert(start.trim().to_string());
    }
    if let Some(pre) = read_text(fs, &format!("{base}/pre"))? {
        referenced.insert(pre.trim().to_string());
    }
    for seq in surviving {
        if let Some(bytes) = fs.read("private", &checkpoint_path(base, seq))? {
            let checkpoint: Checkpoint = serde_json::from_slice(&bytes)
                .map_err(|err| format!("checkpoint {seq} is unreadable: {err}"))?;
            referenced.insert(checkpoint.pre);
            referenced.insert(checkpoint.end);
        }
    }
    for name in fs.list("private", &format!("{base}/snap"))? {
        let hash = name.strip_suffix(".json").unwrap_or(&name);
        if !referenced.contains(hash) {
            fs.delete("private", &format!("{base}/snap/{name}"))?;
        }
    }
    let mut blobs: BTreeSet<String> = BTreeSet::new();
    for hash in &referenced {
        let Some(bytes) = fs.read("private", &snap_path(base, hash))? else {
            continue;
        };
        let manifest = parse_manifest(&bytes)?;
        for entry in manifest.entries {
            blobs.insert(entry.hash);
        }
    }
    for name in fs.list("private", &format!("{base}/blob"))? {
        if !blobs.contains(&name) {
            fs.delete("private", &format!("{base}/blob/{name}"))?;
        }
    }
    Ok(())
}

/// Read one snapshot manifest by hash.
///
/// # Errors
///
/// A missing or malformed manifest.
pub fn read_snapshot(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    hash: &str,
) -> Result<Manifest, String> {
    let base = session_base(session_id);
    let Some(bytes) = fs.read("private", &snap_path(&base, hash))? else {
        return Err(format!("snapshot `{hash}` is missing from the store"));
    };
    parse_manifest(&bytes)
}

/// The session-start snapshot hash and manifest, when one has been taken.
///
/// # Errors
///
/// A malformed store file.
pub fn start_snapshot(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
) -> Result<Option<(String, Manifest)>, String> {
    let base = session_base(session_id);
    let Some(hash) = read_text(fs, &format!("{base}/start"))? else {
        return Ok(None);
    };
    let hash = hash.trim().to_string();
    let manifest = read_snapshot(fs, session_id, &hash)?;
    Ok(Some((hash, manifest)))
}

/// Every recorded checkpoint for this session, ordered by `seq`.
///
/// # Errors
///
/// A malformed checkpoint file.
pub fn checkpoints(fs: &dyn RevertFs, session_id: Option<&str>) -> Result<Vec<Checkpoint>, String> {
    let base = session_base(session_id);
    let mut out = Vec::new();
    for seq in checkpoint_seqs(fs, &base)? {
        let Some(bytes) = fs.read("private", &checkpoint_path(&base, seq))? else {
            continue;
        };
        let checkpoint: Checkpoint = serde_json::from_slice(&bytes)
            .map_err(|err| format!("checkpoint {seq} is unreadable: {err}"))?;
        out.push(checkpoint);
    }
    Ok(out)
}

/// The most recent recorded turn checkpoint, when one exists.
///
/// # Errors
///
/// A malformed checkpoint file.
pub fn latest_checkpoint(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
) -> Result<Option<Checkpoint>, String> {
    Ok(checkpoints(fs, session_id)?.pop())
}

fn states_equal(left: PathState<'_>, right: PathState<'_>) -> bool {
    match (left, right) {
        (PathState::Absent, PathState::Absent) => true,
        (PathState::Present(a), PathState::Present(b)) => a.hash == b.hash && a.size == b.size,
        (PathState::Omitted(a), PathState::Omitted(b)) => a == b,
        _ => false,
    }
}

/// Paths whose state differs between two manifests, sorted.
#[must_use]
pub fn changed_paths(old: &Manifest, new: &Manifest) -> Vec<String> {
    let old_index = ManifestIndex::new(old);
    let new_index = ManifestIndex::new(new);
    let mut all: BTreeSet<&str> = BTreeSet::new();
    all.extend(old_index.paths());
    all.extend(new_index.paths());
    all.into_iter()
        .filter(|path| !states_equal(old_index.state(path), new_index.state(path)))
        .map(str::to_string)
        .collect()
}

/// Build the restore actions that bring `paths` back to `target`.
///
/// Every path is validated and every blob is read before any action is
/// returned, so a refusal leaves the workspace untouched.
///
/// # Errors
///
/// A refused path, a target path that was not snapshotted, or a missing blob.
pub fn plan_restore(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    target: &Manifest,
    paths: &[String],
) -> Result<Vec<RestoreAction>, String> {
    let base = session_base(session_id);
    let index = ManifestIndex::new(target);
    let unique: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
    let mut actions = Vec::new();
    for path in unique {
        validate_rel_path(path)?;
        match index.state(path) {
            PathState::Present(entry) => {
                let bytes = read_blob_at(fs, &base, &entry.hash)?;
                actions.push(RestoreAction::Write {
                    path: path.to_string(),
                    bytes,
                });
            }
            PathState::Absent => actions.push(RestoreAction::Delete {
                path: path.to_string(),
            }),
            PathState::Omitted(reason) => {
                return Err(format!(
                    "cannot restore `{path}`: it was not snapshotted ({reason})"
                ));
            }
        }
    }
    Ok(actions)
}

/// Apply a restore plan to the workspace, returning what changed. Each write
/// reads the current file first (the host's freshness rule for overwrites, and
/// an observation the rule requires); a file that is already gone is not an
/// error for a planned delete.
///
/// # Errors
///
/// The first write/delete failure, naming the path it happened on.
pub fn apply_plan(fs: &dyn RevertFs, actions: &[RestoreAction]) -> Result<Summary, String> {
    let mut sorted: Vec<&RestoreAction> = actions.iter().collect();
    sorted.sort_by(|left, right| left.path().cmp(right.path()));
    let mut summary = Summary::default();
    for action in sorted {
        match action {
            RestoreAction::Write { path, bytes } => {
                let _ = fs.read("workspace", path)?;
                fs.write("workspace", path, bytes)
                    .map_err(|err| format!("cannot restore `{path}`: {err}"))?;
                summary.restored += 1;
                summary.paths.push(path.clone());
            }
            RestoreAction::Delete { path } => {
                if fs.stat("workspace", path)?.is_some() {
                    fs.delete("workspace", path)
                        .map_err(|err| format!("cannot remove `{path}`: {err}"))?;
                    summary.removed += 1;
                    summary.paths.push(path.clone());
                }
            }
        }
    }
    Ok(summary)
}
