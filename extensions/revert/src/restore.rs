//! One way to restore a workspace, with a check and an undo (gh #728).
//!
//! Every restore compares the files as they are now with what the turn (or the
//! last revert) left behind, refuses all-or-nothing when the user changed one of
//! them since, and writes an undo record before touching a single byte. The undo
//! record replaces any earlier one and lives in the extension's private store
//! beside the snapshots (`revert/v1/sessions/<key>/undo.json`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::store::{self, MAX_FILE_BYTES, RestoreAction, RevertFs, Summary};

/// One file as it is right now, or as a snapshot says it was (gh #728).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    /// The path does not exist.
    Absent,
    /// A regular file, by whole-file hash and length.
    File {
        /// SHA-256, lowercase hex.
        hash: String,
        /// Byte length.
        size: u64,
    },
    /// The path is a directory now.
    Folder,
    /// Over [`MAX_FILE_BYTES`]; its bytes are not read.
    TooLarge,
}

/// What a restore expects each file to still be (gh #728).
pub struct Expected<'a> {
    /// The state a file must still have, by path.
    pub states: BTreeMap<String, FileState>,
    /// `after the latest turn` or `since the last revert`.
    pub since: &'a str,
    /// The command that skips the check.
    pub force: &'a str,
}

/// Read one path in the workspace. A file over [`store::MAX_FILE_BYTES`] is
/// [`FileState::TooLarge`] and is not read.
///
/// # Errors
///
/// A stat or read refusal from the workspace scope.
pub fn current_state(
    fs: &dyn RevertFs,
    path: &str,
) -> Result<(FileState, Option<Vec<u8>>), String> {
    match fs.stat("workspace", path)? {
        None => Ok((FileState::Absent, None)),
        Some(stat) if stat.is_dir => Ok((FileState::Folder, None)),
        Some(stat) if stat.len > MAX_FILE_BYTES => Ok((FileState::TooLarge, None)),
        Some(_) => match fs.read("workspace", path)? {
            None => Ok((FileState::Absent, None)),
            Some(bytes) if bytes.len() as u64 > MAX_FILE_BYTES => Ok((FileState::TooLarge, None)),
            Some(bytes) => {
                let state = FileState::File {
                    hash: store::sha256_hex(&bytes),
                    size: bytes.len() as u64,
                };
                Ok((state, Some(bytes)))
            }
        },
    }
}

fn parent_dir(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.to_string(),
        _ => ".".to_string(),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct UndoBlob {
    hash: String,
    size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct UndoFile {
    path: String,
    before: Option<UndoBlob>,
    after: Option<UndoBlob>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct UndoRecord {
    version: u32,
    files: Vec<UndoFile>,
}

const UNDO_VERSION: u32 = 1;

fn undo_path(base: &str) -> String {
    format!("{base}/undo.json")
}

/// Apply `actions`. `expected` names what each file must still be; `None`
/// skips that check (gh #728).
///
/// # Errors
///
/// A conflict list, a folder / over-limit refusal, a malformed undo record,
/// or the first apply failure (with the undo hint appended).
pub fn restore(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    actions: Vec<RestoreAction>,
    expected: Option<&Expected<'_>>,
) -> Result<Summary, String> {
    for action in &actions {
        store::validate_rel_path(action.path())?;
    }
    let mut by_path: BTreeMap<String, RestoreAction> = BTreeMap::new();
    for action in actions {
        by_path.insert(action.path().to_string(), action);
    }
    // 0. On a case-insensitive file system a rename is a Delete of the new
    // spelling paired with a Write of the old one. When the parent folder lists
    // only one of the two names, both name one file (gh #728).
    let mut paired_writes: BTreeMap<String, String> = BTreeMap::new();
    for (write_path, action) in &by_path {
        if !matches!(action, RestoreAction::Write { .. }) {
            continue;
        }
        let lower = write_path.to_lowercase();
        let Some(delete_path) = by_path.iter().find_map(|(path, candidate)| {
            (matches!(candidate, RestoreAction::Delete { .. }) && path.to_lowercase() == lower)
                .then(|| path.clone())
        }) else {
            continue;
        };
        let parent = parent_dir(write_path);
        let listing = fs.list("workspace", &parent)?;
        let write_name = file_name(write_path).to_lowercase();
        let delete_name = file_name(&delete_path).to_lowercase();
        let held = listing
            .iter()
            .filter(|name| {
                let lower = name.to_lowercase();
                lower == write_name || lower == delete_name
            })
            .count();
        if held == 1 {
            paired_writes.insert(write_path.clone(), delete_path);
        }
    }
    // 1. Read the current state of every path; drop an action whose result is
    // already there.
    struct Changing {
        path: String,
        action: RestoreAction,
        state: FileState,
        bytes: Option<Vec<u8>>,
    }
    let mut changing: Vec<Changing> = Vec::new();
    for (path, action) in by_path {
        let (state, bytes) = current_state(fs, &path)?;
        let target = match &action {
            RestoreAction::Write { bytes, .. } => FileState::File {
                hash: store::sha256_hex(bytes),
                size: bytes.len() as u64,
            },
            RestoreAction::Delete { .. } => FileState::Absent,
        };
        if state == target && !paired_writes.contains_key(&path) {
            continue;
        }
        changing.push(Changing {
            path,
            action,
            state,
            bytes,
        });
    }
    if changing.is_empty() {
        return Ok(Summary::default());
    }
    // 2. With `expected`, a file whose state differs is a conflict; TooLarge
    // always is, because its content cannot be compared.
    if let Some(expected) = expected {
        let mut conflicts: Vec<(&str, &'static str)> = Vec::new();
        for item in &changing {
            let expected_key = paired_writes
                .get(&item.path)
                .map_or(item.path.as_str(), String::as_str);
            let Some(want) = expected.states.get(expected_key) else {
                continue;
            };
            let reason = match &item.state {
                FileState::Folder => Some("is a folder now"),
                FileState::TooLarge => Some("too large to compare"),
                state if state == want => None,
                FileState::Absent => Some("deleted or moved"),
                FileState::File { .. } => {
                    if matches!(want, FileState::Absent) {
                        Some("created again")
                    } else {
                        Some("edited")
                    }
                }
            };
            if let Some(reason) = reason {
                conflicts.push((item.path.as_str(), reason));
            }
        }
        if !conflicts.is_empty() {
            let mut out = format!(
                "{} file(s) changed {}, so nothing was reverted:",
                conflicts.len(),
                expected.since
            );
            for (path, reason) in conflicts.iter().take(20) {
                out.push_str(&format!("\n  {path} ({reason})"));
            }
            if conflicts.len() > 20 {
                out.push_str(&format!("\n  and {} more", conflicts.len() - 20));
            }
            out.push_str(&format!(
                "\n{} replaces them. /revert undo then brings your version back.",
                expected.force
            ));
            return Err(out);
        }
    }
    // 3. A file to be replaced must be a safe file to replace; this holds with
    // `--force` too.
    for item in &changing {
        match &item.state {
            FileState::Folder => {
                return Err(format!(
                    "`{}` is a folder now; nothing was changed",
                    item.path
                ));
            }
            FileState::TooLarge => {
                return Err(format!(
                    "the current `{}` is over the {MAX_FILE_BYTES} byte limit and could not be \
                     saved for an undo; move it away first; nothing was changed",
                    item.path
                ));
            }
            FileState::Absent | FileState::File { .. } => {}
        }
    }
    let base = store::session_base(session_id);
    // 4. Store the bytes the restore replaces as blobs, write the undo record
    // (delete first: the fs freshness rule), then apply.
    let mut files = Vec::with_capacity(changing.len());
    for item in &changing {
        let before = match &item.state {
            FileState::File { hash, size } => {
                if let Some(bytes) = &item.bytes {
                    let blob = format!("{base}/blob/{hash}");
                    if fs.stat("private", &blob)?.is_none() {
                        fs.write("private", &blob, bytes)?;
                    }
                }
                Some(UndoBlob {
                    hash: hash.clone(),
                    size: *size,
                })
            }
            FileState::Absent | FileState::Folder | FileState::TooLarge => None,
        };
        let after = match &item.action {
            RestoreAction::Write { bytes, .. } => Some(UndoBlob {
                hash: store::sha256_hex(bytes),
                size: bytes.len() as u64,
            }),
            RestoreAction::Delete { .. } => None,
        };
        files.push(UndoFile {
            path: item.path.clone(),
            before,
            after,
        });
    }
    let record = UndoRecord {
        version: UNDO_VERSION,
        files,
    };
    let bytes = serde_json::to_vec(&record)
        .map_err(|err| format!("cannot serialize the undo record: {err}"))?;
    let path = undo_path(&base);
    fs.delete("private", &path)?;
    fs.write("private", &path, &bytes)?;
    let applying: Vec<RestoreAction> = changing.into_iter().map(|item| item.action).collect();
    // 5.
    match store::apply_plan(fs, &applying) {
        Ok(summary) => Ok(summary),
        Err(err) => Err(format!(
            "{err}; /revert undo brings back what was already changed"
        )),
    }
}

/// `/revert undo [--force]` (gh #728): restore the files the last revert
/// replaced, checking they still have the state that revert made.
///
/// # Errors
///
/// No undo record, an unreadable record, a conflict, or an apply refusal.
pub fn revert_undo(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    force: bool,
) -> Result<String, String> {
    let base = store::session_base(session_id);
    let path = undo_path(&base);
    let Some(bytes) = fs.read("private", &path)? else {
        return Err("nothing to undo: no revert was made in this session".to_string());
    };
    let record: UndoRecord = serde_json::from_slice(&bytes)
        .map_err(|err| format!("the undo record is unreadable: {err}"))?;
    if record.version != UNDO_VERSION {
        return Err(format!(
            "the undo record is unreadable: version {} is not supported",
            record.version
        ));
    }
    let mut actions = Vec::with_capacity(record.files.len());
    let mut states = BTreeMap::new();
    for file in &record.files {
        store::validate_rel_path(&file.path)?;
        match &file.before {
            Some(blob) => {
                let bytes = store::read_blob(fs, session_id, &blob.hash)?;
                actions.push(RestoreAction::Write {
                    path: file.path.clone(),
                    bytes,
                });
            }
            None => actions.push(RestoreAction::Delete {
                path: file.path.clone(),
            }),
        }
        let after = match &file.after {
            Some(blob) => FileState::File {
                hash: blob.hash.clone(),
                size: blob.size,
            },
            None => FileState::Absent,
        };
        states.insert(file.path.clone(), after);
    }
    let expected = Expected {
        states,
        since: "since the last revert",
        force: "/revert undo --force",
    };
    let summary = restore(
        fs,
        session_id,
        actions,
        if force { None } else { Some(&expected) },
    )?;
    let total = summary.restored + summary.removed;
    if total == 0 {
        return Ok(
            "brought back 0 file(s) from before the last revert: the workspace already matches"
                .to_string(),
        );
    }
    let shown = if summary.paths.len() > 20 {
        let extra = summary.paths.len() - 20;
        format!("{} (+{extra} more)", summary.paths[..20].join(", "))
    } else {
        summary.paths.join(", ")
    };
    Ok(format!(
        "brought back {total} file(s) from before the last revert ({} restored, {} removed): {shown}",
        summary.restored, summary.removed
    ))
}
