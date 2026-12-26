//! The `/diff` and `/revert` command behaviours, shared by the WASM guest's
//! command world and the unit rows (a fake filesystem and a scripted dialog
//! prompter drive the exact same code).
//!
//! `/diff` compares the **current** workspace against the **session-start**
//! baseline: that is the whole session's agent-made change, which is what the
//! issue asks a diff to show. `/revert` offers the latest recorded turn
//! (restore the files that turn changed to their pre-turn bytes and remove the
//! files it added), everything since session start, or a picked file set
//! restored to the session-start baseline.

use crate::diff;
use crate::restore::{self, Expected, FileState};
use crate::store::{
    self, LegacyTurns, Manifest, ManifestIndex, PathState, RevertFs, Summary, TurnIdentity,
    TurnLookup,
};

/// Option label: revert the most recent recorded turn checkpoint.
pub const MODE_LATEST: &str = "Revert the latest turn";
/// Option label: revert every change since the session-start baseline.
pub const MODE_START: &str = "Revert everything since the session start";
/// Option label: pick individual changed files to restore.
pub const MODE_FILES: &str = "Select specific files…";
/// Most changed files the picker offers in one modal.
pub const MAX_SELECTION_FILES: usize = 100;
/// Longest unified diff `/diff` returns before it says it was cut.
pub const MAX_DIFF_BYTES: usize = 128 * 1024;

/// One question in the picker, mirroring `lca:host/ui-dialogs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// The answer's key and the tab label.
    pub header: String,
    /// The prompt.
    pub prompt: String,
    /// The options.
    pub options: Vec<String>,
    /// Whether several options may be picked.
    pub multiple: bool,
}

/// One piece of an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    /// The option text as offered, or what the user typed.
    pub text: String,
    /// True when typed in the inline editor rather than picked.
    pub custom: bool,
}

/// One answer, in ask order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The question's header.
    pub header: String,
    /// The picked pieces.
    pub picks: Vec<Pick>,
}

/// The host dialog surface the command uses; the WASM adapter maps it onto
/// `lca:host/ui-dialogs`, and rows script it directly.
pub trait RevertDialogs {
    /// A searchable single-choice picker; `Ok(None)` is a dismissal.
    fn select(&mut self, title: &str, options: &[String]) -> Result<Option<String>, String>;
    /// A tabbed questionnaire; `Ok(None)` is a dismissal.
    fn questionnaire(
        &mut self,
        title: &str,
        questions: &[Question],
    ) -> Result<Option<Vec<Answer>>, String>;
}

/// Format a summary relative to the snapshot named in `target`.
fn describe(summary: &Summary, target: &str) -> String {
    let total = summary.restored + summary.removed;
    if total == 0 {
        return format!("nothing to revert to {target}: the workspace already matches");
    }
    let shown = if summary.paths.len() > 20 {
        let extra = summary.paths.len() - 20;
        format!("{} (+{extra} more)", summary.paths[..20].join(", "))
    } else {
        summary.paths.join(", ")
    };
    format!(
        "reverted {total} file(s) to {target} ({} restored, {} removed): {shown}; /revert undo brings the previous files back",
        summary.restored, summary.removed
    )
}

fn display_bytes(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn push_binary_diff(out: &mut Vec<String>, path: &str, old_exists: bool, new_exists: bool) {
    let old = if old_exists {
        format!("a/{path}")
    } else {
        "/dev/null".to_string()
    };
    let new = if new_exists {
        format!("b/{path}")
    } else {
        "/dev/null".to_string()
    };
    out.push(format!("Binary files {old} and {new} differ\n"));
}

/// The `/diff` answer: unified diffs of every tracked file whose bytes differ
/// from the session-start snapshot, unchanged files omitted, added/deleted
/// files shown against `/dev/null`, and a note for each omitted (over-cap) file.
///
/// # Errors
///
/// A store read or scan refusal, named.
pub fn diff_output(fs: &dyn RevertFs, session_id: Option<&str>) -> Result<String, String> {
    let Some((_, baseline)) = store::start_snapshot(fs, session_id)? else {
        return Ok("no snapshot yet; snapshots are taken before each turn".to_string());
    };
    let current = store::scan_workspace(fs)?;
    let old_index = ManifestIndex::new(&baseline);
    let new_index = ManifestIndex::new(&current.manifest);
    let changed = store::changed_paths(&baseline, &current.manifest);
    let mut diffs: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for (position, path) in changed.iter().enumerate() {
        let old_state = old_index.state(path);
        let new_state = new_index.state(path);
        // A path omitted on either side has no bytes to diff; it is reported
        // in the notes below instead.
        if matches!(old_state, PathState::Omitted(_)) || matches!(new_state, PathState::Omitted(_))
        {
            continue;
        }
        let (old_bytes, old_exists) = match old_state {
            PathState::Present(entry) => (store::read_blob(fs, session_id, &entry.hash)?, true),
            _ => (Vec::new(), false),
        };
        let (new_bytes, new_exists) = match new_state {
            PathState::Present(entry) => {
                let bytes = match current.blobs.get(&entry.hash) {
                    Some(bytes) => bytes.clone(),
                    None => store::read_blob(fs, session_id, &entry.hash)?,
                };
                (bytes, true)
            }
            _ => (Vec::new(), false),
        };
        if diff::is_binary(&old_bytes) || diff::is_binary(&new_bytes) {
            push_binary_diff(&mut diffs, path, old_exists, new_exists);
            continue;
        }
        let old_text = display_bytes(&old_bytes);
        let new_text = display_bytes(&new_bytes);
        if let Some(text) = diff::unified_file(path, &old_text, &new_text, old_exists, new_exists) {
            diffs.push(text);
        }
        // Keep the changed count for the truncation note below.
        let _ = position;
    }
    // Every omitted path is stated honestly, changed or not: the snapshot
    // does not cover it, so pretending silence means "unchanged" would lie.
    let changed_set: std::collections::BTreeSet<&str> =
        changed.iter().map(String::as_str).collect();
    let mut omitted_paths: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for item in &baseline.omitted {
        omitted_paths.insert(item.path.as_str());
    }
    for item in &current.manifest.omitted {
        omitted_paths.insert(item.path.as_str());
    }
    for path in omitted_paths {
        let reason = match new_index.state(path) {
            PathState::Omitted(reason) => reason.to_string(),
            _ => match old_index.state(path) {
                PathState::Omitted(reason) => reason.to_string(),
                _ => "over the snapshot cap".to_string(),
            },
        };
        if changed_set.contains(path) {
            notes.push(format!(
                "note: {path} changed, but was not snapshotted ({reason}); the change is not in the diff"
            ));
        } else {
            notes.push(format!("note: {path} was not snapshotted ({reason})"));
        }
    }
    if diffs.is_empty() && notes.is_empty() {
        return Ok("no changes since the session start snapshot".to_string());
    }
    let mut out = String::new();
    let mut truncated = false;
    let mut not_shown = 0usize;
    for (index, file_diff) in diffs.iter().enumerate() {
        if out.len() + file_diff.len() > MAX_DIFF_BYTES {
            let remaining = MAX_DIFF_BYTES.saturating_sub(out.len());
            let mut cut = remaining.min(file_diff.len());
            while cut > 0 && !file_diff.is_char_boundary(cut) {
                cut -= 1;
            }
            out.push_str(&file_diff[..cut]);
            truncated = true;
            not_shown = diffs.len() - index;
            break;
        }
        out.push_str(file_diff);
    }
    if truncated {
        out.push_str(&format!(
            "…(diff cut at the {MAX_DIFF_BYTES}-byte output cap; {not_shown} changed file(s) not fully shown)\n"
        ));
    }
    for note in notes {
        out.push_str(&note);
        out.push('\n');
    }
    Ok(out)
}

/// Revert the most recent recorded turn checkpoint: restore each file that
/// turn changed to its pre-turn bytes and remove the files it added.
///
/// # Errors
///
/// No checkpoint yet, a malformed store file, or a refused path/blob.
pub fn revert_latest(fs: &dyn RevertFs, session_id: Option<&str>) -> Result<String, String> {
    revert_latest_with_force(fs, session_id, false)
}

/// [`revert_latest`], optionally skipping the hand-edit check (`--force`,
/// gh #728).
///
/// # Errors
///
/// No checkpoint, an unfinished turn, a refused checkpoint, a hand-edit
/// conflict listing the files, or a refused path/blob.
pub fn revert_latest_with_force(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    force: bool,
) -> Result<String, String> {
    if let Some((_, reason)) = store::unfinished(fs, session_id)? {
        return Err(format!(
            "the latest turn has no checkpoint ({reason}); nothing was changed"
        ));
    }
    let Some(checkpoint) = store::latest_checkpoint(fs, session_id)? else {
        return Err(
            "no recorded turn checkpoint yet; a checkpoint is recorded after a turn changes files"
                .to_string(),
        );
    };
    if let Some(reason) = &checkpoint.refused {
        return Err(format!(
            "the latest turn has no checkpoint ({reason}); nothing was changed. /revert to-turn <N> \
             restores the state before an earlier turn"
        ));
    }
    let pre = store::read_snapshot(fs, session_id, &checkpoint.pre)?;
    let end = store::read_snapshot(fs, session_id, &checkpoint.end)?;
    let changed = store::changed_paths(&pre, &end);
    if changed.is_empty() {
        return Ok("the latest checkpoint recorded no file changes; nothing reverted".to_string());
    }
    let actions = store::plan_restore(fs, session_id, &pre, &changed)?;
    let expected = if force {
        None
    } else {
        let index = ManifestIndex::new(&end);
        let mut states = std::collections::BTreeMap::new();
        for path in &changed {
            let state = match index.state(path) {
                PathState::Present(entry) => FileState::File {
                    hash: entry.hash.clone(),
                    size: entry.size,
                },
                PathState::Absent => FileState::Absent,
                PathState::Omitted(_) => FileState::TooLarge,
            };
            states.insert(path.clone(), state);
        }
        Some(Expected {
            states,
            since: "after the latest turn",
            force: "/revert latest --force",
        })
    };
    let summary = restore::restore(fs, session_id, actions, expected.as_ref())?;
    Ok(describe(&summary, "the state before the latest turn"))
}

/// `/revert undo [--force]` (gh #728).
///
/// # Errors
///
/// No undo record, an unreadable record, a conflict, or an apply refusal.
pub fn revert_undo(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    force: bool,
) -> Result<String, String> {
    restore::revert_undo(fs, session_id, force)
}

fn no_snapshot_refusal(turn: u32, reason: Option<&str>) -> String {
    let reason = reason.unwrap_or("no snapshot was recorded");
    format!("turn {turn} has no snapshot ({reason}); nothing restored")
}

/// What the user asked to restore before: a branch-local ordinal (the
/// compatibility spelling) or a session-log record id (what `/tree` passes).
enum RestoreTarget<'a> {
    Ordinal(u32),
    Record(&'a str),
}

/// A resolved restore point: the snapshot to bring the workspace to, and the
/// branch-local turn number the notice names.
struct Resolution {
    snapshot: Manifest,
    turn: u32,
}

fn retention_refusal(turn: u32) -> String {
    format!(
        "checkpoint for turn {turn} is no longer retained (keeps the last {} turns); nothing restored",
        store::MAX_CHECKPOINTS
    )
}

fn resolution_from_hash(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    hash: &str,
    turn: u32,
) -> Result<Resolution, String> {
    Ok(Resolution {
        snapshot: store::read_snapshot(fs, session_id, hash)?,
        turn,
    })
}

fn baseline_resolution(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    turn: u32,
) -> Result<Resolution, String> {
    match store::start_snapshot(fs, session_id)? {
        Some((_, snapshot)) => Ok(Resolution { snapshot, turn }),
        None => Err(format!(
            "no baseline or recorded turn checkpoint to restore to before turn {turn}"
        )),
    }
}

/// The old linear-store resolver: exact `turn`/`seq` checkpoint, else the
/// nearest earlier checkpoint's end, else the session-start baseline only when
/// retention has never pruned a checkpoint (gh #676).
fn choose_legacy_snapshot(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    turn: u32,
) -> Result<Resolution, String> {
    if turn == 0 {
        return Err("turn numbers start at 1; nothing restored".to_string());
    }
    let checkpoints = store::checkpoints(fs, session_id)?;
    let exact = checkpoints
        .iter()
        .find(|checkpoint| checkpoint.turn_number() == turn);
    let earlier = checkpoints
        .iter()
        .filter(|checkpoint| checkpoint.turn_number() < turn)
        .max_by_key(|checkpoint| checkpoint.turn_number());
    let before = if let Some(checkpoint) = exact {
        if checkpoint.pre.trim().is_empty() {
            return Err(no_snapshot_refusal(turn, checkpoint.refused.as_deref()));
        }
        Some(checkpoint.pre.as_str())
    } else if let Some(checkpoint) = earlier {
        if checkpoint.end.trim().is_empty() {
            return Err(no_snapshot_refusal(turn, checkpoint.refused.as_deref()));
        }
        Some(checkpoint.end.as_str())
    } else {
        None
    };
    if let Some(hash) = before {
        return resolution_from_hash(fs, session_id, hash, turn);
    }
    if turn > 1 && store::retention(fs, session_id)?.pruned_count > 0 {
        return Err(retention_refusal(turn));
    }
    baseline_resolution(fs, session_id, turn)
}

/// Resolve a stable `turn_record_id` against the active branch (gh #667).
/// Checkpoints from abandoned branches are filtered through the same host
/// resolver `/tree` uses, and an evicted target refuses by name (gh #676)
/// rather than falling back to the session-start baseline.
fn choose_identity_snapshot(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    identity: &TurnIdentity,
    turns: &dyn TurnLookup,
) -> Result<Resolution, String> {
    if identity.number == 0 {
        return Err("turn numbers start at 1; nothing restored".to_string());
    }
    let checkpoints = store::checkpoints(fs, session_id)?;
    if !checkpoints
        .iter()
        .any(|checkpoint| checkpoint.turn_record_id.is_some())
    {
        // A pure legacy store (all checkpoint files predate gh #667): keep
        // the old linear `seq`/`turn` resolution, now with the retention
        // refusal guard above.
        return choose_legacy_snapshot(fs, session_id, identity.number);
    }
    if let Some(checkpoint) = checkpoints
        .iter()
        .filter(|checkpoint| {
            checkpoint.turn_record_id.as_deref() == Some(identity.record_id.as_str())
        })
        .max_by_key(|checkpoint| checkpoint.seq)
    {
        if checkpoint.pre.trim().is_empty() {
            return Err(no_snapshot_refusal(
                identity.number,
                checkpoint.refused.as_deref(),
            ));
        }
        return resolution_from_hash(fs, session_id, &checkpoint.pre, identity.number);
    }
    // No exact checkpoint: find the nearest earlier surviving checkpoint on
    // the same active branch. `turns.of_record` rejects every abandoned
    // branch's record id, and the shared resolver is the same one `/tree`'s
    // row numbering reads.
    let mut earlier: Option<(u32, &store::Checkpoint)> = None;
    for checkpoint in &checkpoints {
        let Some(record_id) = checkpoint.turn_record_id.as_deref() else {
            continue;
        };
        let Some(active) = turns.of_record(record_id) else {
            continue;
        };
        if active.record_id != record_id || active.number >= identity.number {
            continue;
        }
        if earlier.is_none_or(|(number, _)| active.number > number) {
            earlier = Some((active.number, checkpoint));
        }
    }
    if let Some((number, checkpoint)) = earlier {
        if checkpoint.end.trim().is_empty() {
            return Err(no_snapshot_refusal(number, checkpoint.refused.as_deref()));
        }
        // Pruning removes the oldest sequences (FIFO). Since this earlier
        // checkpoint survived, every checkpoint written after it survived
        // too, so no evicted checkpoint can lie between it and the target:
        // the missing exact checkpoint means the target turn changed nothing.
        return resolution_from_hash(fs, session_id, &checkpoint.end, identity.number);
    }
    if identity.number <= 1 {
        return baseline_resolution(fs, session_id, identity.number);
    }
    if store::retention(fs, session_id)?.pruned_count == 0 {
        // No checkpoint was ever pruned and no earlier active-branch turn
        // recorded one: the store proves nothing changed before the target,
        // so the session-start baseline is the honest pre-state.
        return baseline_resolution(fs, session_id, identity.number);
    }
    Err(retention_refusal(identity.number))
}

fn resolve_snapshot(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    target: RestoreTarget<'_>,
    turns: &dyn TurnLookup,
) -> Result<Resolution, String> {
    match target {
        RestoreTarget::Ordinal(turn) => {
            if turn == 0 {
                return Err("turn numbers start at 1; nothing restored".to_string());
            }
            if turns.available() {
                match turns.at(turn) {
                    Some(identity) => choose_identity_snapshot(fs, session_id, &identity, turns),
                    None => {
                        // A host without an active-branch source (or an older
                        // pure-legacy checkpoint store) still answers the old
                        // ordinal spelling. Once any checkpoint carries a
                        // record id, a missing branch turn is refused rather
                        // than falling back across branches.
                        let all_legacy = store::checkpoints(fs, session_id)?
                            .iter()
                            .all(|checkpoint| checkpoint.turn_record_id.is_none());
                        if all_legacy {
                            choose_legacy_snapshot(fs, session_id, turn)
                        } else {
                            Err(format!(
                                "turn {turn} is not on the active branch; nothing restored"
                            ))
                        }
                    }
                }
            } else {
                choose_legacy_snapshot(fs, session_id, turn)
            }
        }
        RestoreTarget::Record(record_id) => {
            if record_id.trim().is_empty() {
                return Err("a turn record id must not be empty; nothing restored".to_string());
            }
            if turns.available() {
                let Some(identity) = turns.of_record(record_id) else {
                    return Err(format!(
                        "no turn on the active branch contains record `{record_id}`; nothing restored"
                    ));
                };
                choose_identity_snapshot(fs, session_id, &identity, turns)
            } else {
                let checkpoints = store::checkpoints(fs, session_id)?;
                let Some(checkpoint) = checkpoints
                    .iter()
                    .find(|checkpoint| checkpoint.turn_record_id.as_deref() == Some(record_id))
                else {
                    return Err(format!(
                        "no recorded checkpoint for turn record `{record_id}`; nothing restored"
                    ));
                };
                if checkpoint.pre.trim().is_empty() {
                    return Err(no_snapshot_refusal(
                        checkpoint.turn_number(),
                        checkpoint.refused.as_deref(),
                    ));
                }
                resolution_from_hash(fs, session_id, &checkpoint.pre, checkpoint.turn_number())
            }
        }
    }
}

fn restore_resolved(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    resolution: Resolution,
) -> Result<String, String> {
    let current = store::scan_workspace(fs)?;
    let changed = store::changed_paths(&resolution.snapshot, &current.manifest);
    if changed.is_empty() {
        return Ok(format!(
            "nothing to revert to turn {}: the workspace already matches the code state before that turn",
            resolution.turn
        ));
    }
    let actions = store::plan_restore(fs, session_id, &resolution.snapshot, &changed)?;
    let summary = restore::restore(fs, session_id, actions, None)?;
    Ok(describe(
        &summary,
        &format!("the state before turn {}", resolution.turn),
    ))
}

/// Revert to the code state before `turn`, resolving through the active-branch
/// turn source when the host installed one (gh #667).
///
/// # Errors
///
/// A missing baseline/checkpoint, a retention refusal naming the turn, a
/// malformed store file, or a refused path/blob.
pub fn revert_to_turn_with(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    turn: u32,
    turns: &dyn TurnLookup,
) -> Result<String, String> {
    let resolution = resolve_snapshot(fs, session_id, RestoreTarget::Ordinal(turn), turns)?;
    restore_resolved(fs, session_id, resolution)
}

/// Compatibility spelling: `to-turn N` on a legacy/no-source host keeps the
/// old linear checkpoints-by-ordinal resolution.
///
/// # Errors
///
/// A missing baseline/checkpoint, a retention refusal, or a refused path/blob.
pub fn revert_to_turn(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    turn: u32,
) -> Result<String, String> {
    revert_to_turn_with(fs, session_id, turn, &LegacyTurns)
}

/// Revert to the code state before the turn containing `record_id` on the
/// active branch (`/tree`'s stable identity path, gh #667).
///
/// # Errors
///
/// A record not on the active branch, a missing/evicted checkpoint (named), a
/// malformed store file, or a refused path/blob.
pub fn revert_to_record_with(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    record_id: &str,
    turns: &dyn TurnLookup,
) -> Result<String, String> {
    let resolution = resolve_snapshot(fs, session_id, RestoreTarget::Record(record_id), turns)?;
    restore_resolved(fs, session_id, resolution)
}

/// Whether a restore target is available right now, for `/tree`'s dialog copy
/// (gh #676). Returns an `available`/`unavailable` sentence; never mutates the
/// workspace.
///
/// # Errors
///
/// Only malformed `checkpoint-status` arguments (never a store refusal, which
/// is reported as `unavailable`).
pub fn checkpoint_status(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    argument: &str,
    turns: &dyn TurnLookup,
) -> Result<String, String> {
    let mut words = argument.split_whitespace();
    let kind = words.next().unwrap_or("");
    let raw = words.next().unwrap_or("");
    if raw.is_empty() || words.next().is_some() {
        return Err(
            "usage: /revert checkpoint-status to-turn <N> | to-turn-record <ID>".to_string(),
        );
    }
    let target = match kind {
        "to-turn" => {
            let turn: u32 = raw.parse().map_err(|_| {
                format!(
                    "`{raw}` is not a turn number; usage: /revert checkpoint-status to-turn <N>"
                )
            })?;
            RestoreTarget::Ordinal(turn)
        }
        "to-turn-record" => RestoreTarget::Record(raw),
        _ => {
            return Err(
                "usage: /revert checkpoint-status to-turn <N> | to-turn-record <ID>".to_string(),
            );
        }
    };
    match resolve_snapshot(fs, session_id, target, turns) {
        Ok(resolution) => Ok(format!("checkpoint available for turn {}", resolution.turn)),
        Err(reason) => Ok(format!("checkpoint unavailable: {reason}")),
    }
}

/// Revert every tracked change since the session-start baseline.
///
/// # Errors
///
/// No session-start snapshot, a scan refusal, or a refused path/blob.
pub fn revert_since_start(fs: &dyn RevertFs, session_id: Option<&str>) -> Result<String, String> {
    let Some((_, baseline)) = store::start_snapshot(fs, session_id)? else {
        return Err("no snapshot yet; snapshots are taken before each turn".to_string());
    };
    let current = store::scan_workspace(fs)?;
    let changed = store::changed_paths(&baseline, &current.manifest);
    if changed.is_empty() {
        return Ok("no changes since the session start snapshot; nothing reverted".to_string());
    }
    let actions = store::plan_restore(fs, session_id, &baseline, &changed)?;
    let summary = restore::restore(fs, session_id, actions, None)?;
    Ok(describe(&summary, "the session start"))
}

/// Restore a picked file set to the session-start baseline.
fn revert_picked(
    fs: &dyn RevertFs,
    dialogs: &mut dyn RevertDialogs,
    session_id: Option<&str>,
    baseline: &Manifest,
    changed: &[String],
) -> Result<String, String> {
    if changed.len() > MAX_SELECTION_FILES {
        return Err(format!(
            "{} files changed since the session start, over the {MAX_SELECTION_FILES}-file picker cap; \
             use `{MODE_LATEST}` or `{MODE_START}` instead",
            changed.len()
        ));
    }
    let questions = vec![Question {
        header: "files".to_string(),
        prompt: "Pick the files to restore to the session start snapshot".to_string(),
        options: changed.to_vec(),
        multiple: true,
    }];
    let Some(answers) = dialogs.questionnaire("Revert selected files", &questions)? else {
        return Ok("revert cancelled; nothing changed".to_string());
    };
    let allowed: std::collections::BTreeSet<&str> = changed.iter().map(String::as_str).collect();
    let mut selected: Vec<String> = Vec::new();
    for answer in answers {
        for pick in answer.picks {
            if !pick.custom
                && allowed.contains(pick.text.as_str())
                && !selected.contains(&pick.text)
            {
                selected.push(pick.text);
            }
        }
    }
    if selected.is_empty() {
        return Ok("no files selected; nothing changed".to_string());
    }
    let actions = store::plan_restore(fs, session_id, baseline, &selected)?;
    let summary = restore::restore(fs, session_id, actions, None)?;
    Ok(describe(&summary, "the session start"))
}

fn interactive(
    fs: &dyn RevertFs,
    dialogs: &mut dyn RevertDialogs,
    session_id: Option<&str>,
) -> Result<String, String> {
    let Some((_, baseline)) = store::start_snapshot(fs, session_id)? else {
        return Ok("no snapshot yet; snapshots are taken before each turn".to_string());
    };
    let current = store::scan_workspace(fs)?;
    let changed = store::changed_paths(&baseline, &current.manifest);
    if changed.is_empty() {
        return Ok("no changes since the session start snapshot".to_string());
    }
    let options = [
        MODE_LATEST.to_string(),
        MODE_START.to_string(),
        MODE_FILES.to_string(),
    ];
    let Some(choice) = dialogs.select("Revert workspace changes", &options)? else {
        return Ok("revert cancelled; nothing changed".to_string());
    };
    match choice.as_str() {
        MODE_LATEST => revert_latest(fs, session_id),
        MODE_START => revert_since_start(fs, session_id),
        MODE_FILES => revert_picked(fs, dialogs, session_id, &baseline, &changed),
        _ => Ok("revert cancelled; nothing changed".to_string()),
    }
}

/// Run the extension's one command leaf with a host active-branch resolver
/// (gh #667). `to-turn N` resolves `N` through the same branch-local numbering
/// `/tree` shows; `to-turn-record <ID>` takes a row's record id directly.
///
/// # Errors
///
/// A named refusal from a store operation, a dialog, or the arguments.
pub fn run_command_with_turns(
    fs: &dyn RevertFs,
    dialogs: &mut dyn RevertDialogs,
    session_id: Option<&str>,
    argument: &str,
    turns: &dyn TurnLookup,
) -> Result<String, String> {
    let mut words = argument.split_whitespace();
    let head = words.next().unwrap_or("");
    let usage = "usage: /revert [latest [--force] | start | to-turn <N> | to-turn-record <ID> | undo [--force]] (no argument opens the selection modal)";
    match head {
        "diff" => diff_output(fs, session_id),
        "" => interactive(fs, dialogs, session_id),
        "latest" => match words.next() {
            None => revert_latest_with_force(fs, session_id, false),
            Some("--force") if words.next().is_none() => {
                revert_latest_with_force(fs, session_id, true)
            }
            Some(_) => Err(usage.to_string()),
        },
        "undo" => match words.next() {
            None => revert_undo(fs, session_id, false),
            Some("--force") if words.next().is_none() => revert_undo(fs, session_id, true),
            Some(_) => Err(usage.to_string()),
        },
        "start" if words.next().is_none() => revert_since_start(fs, session_id),
        "to-turn" => {
            let Some(raw) = words.next() else {
                return Err(usage.to_string());
            };
            if words.next().is_some() {
                return Err(usage.to_string());
            }
            let turn: u32 = raw
                .parse()
                .map_err(|_| format!("`{raw}` is not a turn number; usage: /revert to-turn <N>"))?;
            revert_to_turn_with(fs, session_id, turn, turns)
        }
        "to-turn-record" => {
            let Some(record_id) = words.next() else {
                return Err(usage.to_string());
            };
            if words.next().is_some() {
                return Err(usage.to_string());
            }
            revert_to_record_with(fs, session_id, record_id, turns)
        }
        "checkpoint-status" => {
            let rest: Vec<&str> = words.collect();
            checkpoint_status(fs, session_id, &rest.join(" "), turns)
        }
        other => Err(format!("unknown argument `{other}`; {usage}")),
    }
}

/// Run the extension's one command leaf on a legacy/no-source host (the old
/// linear `seq`/`turn` behaviour for unit rows and older callers).
///
/// # Errors
///
/// A named refusal from a store operation, a dialog, or the arguments.
pub fn run_command(
    fs: &dyn RevertFs,
    dialogs: &mut dyn RevertDialogs,
    session_id: Option<&str>,
    argument: &str,
) -> Result<String, String> {
    run_command_with_turns(fs, dialogs, session_id, argument, &LegacyTurns)
}
