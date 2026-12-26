//! The turn checkpoint lifecycle (gh #224, gh #667, gh #676, gh #728): the
//! pre-turn and post-turn markers, refused checkpoints, retention pruning and
//! garbage collection, split from `store/mod.rs` at the 1,200-line ceiling.

use super::{
    Checkpoint, MAX_CHECKPOINTS, Retention, RevertFs, StateBag, TurnIdentity, checkpoints,
    latest_checkpoint, parse_manifest, persist_scanned, read_text, scan_workspace, session_base,
    session_key, snap_path, write_text,
};
use std::collections::BTreeSet;

pub(super) fn checkpoint_path(base: &str, seq: u32) -> String {
    format!("{base}/ckpt/{seq:04}.json")
}

pub(super) fn checkpoint_seqs(fs: &dyn RevertFs, base: &str) -> Result<Vec<u32>, String> {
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

fn pre_refused_marker(base: &str) -> String {
    format!("{base}/pre_refused")
}

fn read_turn_markers(
    fs: &dyn RevertFs,
    base: &str,
) -> Result<(Option<u32>, Option<String>), String> {
    let turn = read_text(fs, &pre_turn_marker(base))?
        .and_then(|text| text.trim().parse::<u32>().ok())
        .filter(|turn| *turn > 0);
    let record = read_text(fs, &pre_turn_record_marker(base))?
        .map(|text| text.trim().to_string())
        .filter(|id| !id.is_empty());
    Ok((turn, record))
}

fn next_checkpoint_seq(fs: &dyn RevertFs, base: &str) -> Result<u32, String> {
    Ok(checkpoint_seqs(fs, base)?
        .last()
        .copied()
        .unwrap_or(0)
        .saturating_add(1))
}

fn write_checkpoint(fs: &dyn RevertFs, base: &str, checkpoint: &Checkpoint) -> Result<(), String> {
    let bytes = serde_json::to_vec(checkpoint)
        .map_err(|err| format!("cannot serialize checkpoint: {err}"))?;
    fs.write("private", &checkpoint_path(base, checkpoint.seq), &bytes)?;
    prune_and_gc(fs, base)
}

/// Record a turn that has no usable snapshot, so `/revert latest` refuses it
/// instead of pairing it with an older turn (gh #728).
fn write_refused_checkpoint(
    fs: &dyn RevertFs,
    base: &str,
    status: &str,
    pre: String,
    turn: Option<u32>,
    turn_record_id: Option<String>,
    reason: String,
) -> Result<u32, String> {
    let seq = next_checkpoint_seq(fs, base)?;
    let checkpoint = Checkpoint {
        seq,
        pre,
        end: String::new(),
        status: status.to_string(),
        turn,
        turn_record_id,
        refused: Some(reason),
    };
    write_checkpoint(fs, base, &checkpoint)?;
    Ok(seq)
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
/// The latest turn has begun and not ended: it is running, or LCA was stopped
/// in the middle. Returns the `pre` hash (empty when no snapshot existed) and
/// the reason, or `None` when no turn is pending (gh #728).
///
/// A store written by an older version may still carry a `pre` marker after a
/// recorded turn; when the last checkpoint has the same `pre` and the same
/// record id as the markers, that is not an unfinished turn.
///
/// # Errors
///
/// A malformed store file.
pub fn unfinished(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
) -> Result<Option<(String, String)>, String> {
    let base = session_base(session_id);
    let pre = read_text(fs, &format!("{base}/pre"))?
        .map(|text| text.trim().to_string())
        .filter(|hash| !hash.is_empty());
    let refused = read_text(fs, &pre_refused_marker(&base))?
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    if pre.is_none() && refused.is_none() {
        return Ok(None);
    }
    if refused.is_none()
        && let Some(hash) = pre.as_deref()
        && let Some(last) = latest_checkpoint(fs, session_id)?
    {
        let record_marker = read_text(fs, &pre_turn_record_marker(&base))?
            .map(|text| text.trim().to_string())
            .filter(|id| !id.is_empty());
        if last.refused.is_none()
            && last.pre == hash
            && last.turn_record_id.as_deref() == record_marker.as_deref()
        {
            return Ok(None);
        }
    }
    let reason =
        refused.unwrap_or_else(|| "it is still running, or it was interrupted".to_string());
    Ok(Some((pre.unwrap_or_default(), reason)))
}

/// Persist a pre-turn snapshot for a known turn number and optional stable
/// turn record id (gh #667, gh #728). A previous unfinished turn is recorded as
/// a refused checkpoint first; every marker is deleted before it is written;
/// a failed scan leaves `pre_refused` naming why.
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
    // Gh #728: the previous turn never ended. Record it as refused now, so no
    // later checkpoint can reuse its markers.
    if let Some((pre, reason)) = unfinished(fs, session_id)? {
        let (prev_turn, prev_record) = read_turn_markers(fs, &base)?;
        write_refused_checkpoint(fs, &base, "error", pre, prev_turn, prev_record, reason)?;
    }
    // Every marker is deleted before it is written, so a resumed session's
    // edit rule is satisfied and no old value can survive a failure.
    fs.delete("private", &format!("{base}/pre"))?;
    fs.delete("private", &pre_turn_marker(&base))?;
    fs.delete("private", &pre_turn_record_marker(&base))?;
    fs.delete("private", &pre_refused_marker(&base))?;
    write_text(fs, &pre_turn_marker(&base), &turn.to_string())?;
    if let Some(record_id) = turn_record_id.filter(|id| !id.is_empty()) {
        write_text(fs, &pre_turn_record_marker(&base), record_id)?;
    }
    write_text(
        fs,
        &pre_refused_marker(&base),
        "the snapshot before the turn did not finish",
    )?;
    let stored = scan_workspace(fs).and_then(|scanned| {
        persist_scanned(fs, &base, &scanned)?;
        Ok(scanned)
    });
    let scanned = match stored {
        Ok(scanned) => scanned,
        Err(err) => {
            let _ = write_text(fs, &pre_refused_marker(&base), &err);
            return Err(err);
        }
    };
    write_text(fs, &format!("{base}/pre"), &scanned.hash)?;
    if read_text(fs, &format!("{base}/start"))?.is_none() {
        write_text(fs, &format!("{base}/start"), &scanned.hash)?;
    }
    fs.delete("private", &pre_refused_marker(&base))?;
    Ok(())
}

/// What [`take_post_turn`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostTurn {
    /// The turn ended without a usable pre-turn snapshot (gh #728): a refused
    /// checkpoint recorded the reason at this sequence number.
    Refused {
        /// Sequence number of the refused checkpoint.
        seq: u32,
    },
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
    take_post_turn_for(fs, session_id, status, None)
}

/// [`take_post_turn`] with the turn's current identity, used when no pre-turn
/// markers exist (a skipped hook): a refused checkpoint still names its turn
/// (gh #728).
///
/// # Errors
///
/// A named refusal from the scan or the store write.
pub fn take_post_turn_for(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    status: &str,
    identity: Option<&TurnIdentity>,
) -> Result<PostTurn, String> {
    let base = session_base(session_id);
    // Read every marker and delete the two that could pair a later turn with
    // them, before anything else can fail.
    let pre = read_text(fs, &format!("{base}/pre"))?
        .map(|text| text.trim().to_string())
        .filter(|hash| !hash.is_empty());
    let pre_refused = read_text(fs, &pre_refused_marker(&base))?
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let (marker_turn, marker_record) = read_turn_markers(fs, &base)?;
    fs.delete("private", &format!("{base}/pre"))?;
    fs.delete("private", &pre_refused_marker(&base))?;
    let Some(pre) = pre else {
        // Without a pre snapshot the markers belong to an older turn; the
        // refused checkpoint names only the identity the host just handed us.
        let reason =
            pre_refused.unwrap_or_else(|| "no snapshot was taken before the turn".to_string());
        let seq = write_refused_checkpoint(
            fs,
            &base,
            status,
            String::new(),
            identity.map(|identity| identity.number),
            identity
                .map(|identity| identity.record_id.clone())
                .filter(|id| !id.is_empty()),
            reason,
        )?;
        return Ok(PostTurn::Refused { seq });
    };
    let turn = marker_turn.or_else(|| identity.map(|identity| identity.number));
    let turn_record_id = marker_record
        .or_else(|| identity.map(|identity| identity.record_id.clone()))
        .filter(|id| !id.is_empty());
    let scanned = match scan_workspace(fs) {
        Ok(scanned) => scanned,
        Err(err) => {
            write_refused_checkpoint(fs, &base, status, pre, turn, turn_record_id, err.clone())?;
            return Err(err);
        }
    };
    if scanned.hash == pre {
        return Ok(PostTurn::Unchanged);
    }
    persist_scanned(fs, &base, &scanned)?;
    let seq = next_checkpoint_seq(fs, &base)?;
    let checkpoint = Checkpoint {
        seq,
        pre,
        end: scanned.hash,
        status: status.to_string(),
        turn,
        turn_record_id,
        refused: None,
    };
    write_checkpoint(fs, &base, &checkpoint)?;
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
    // Gh #728: keep the blobs the last revert's undo record names, so
    // `/revert undo` can still read them after later turns prune snapshots.
    let undo_path = format!("{base}/undo.json");
    if let Some(text) = read_text(fs, &undo_path)?
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(files) = value.get("files").and_then(|v| v.as_array())
    {
        for file in files {
            for key in ["before", "after"] {
                if let Some(hash) = file
                    .get(key)
                    .and_then(|v| v.get("hash"))
                    .and_then(|v| v.as_str())
                {
                    blobs.insert(hash.to_string());
                }
            }
        }
    }
    for name in fs.list("private", &format!("{base}/blob"))? {
        if !blobs.contains(&name) {
            fs.delete("private", &format!("{base}/blob/{name}"))?;
        }
    }
    Ok(())
}
