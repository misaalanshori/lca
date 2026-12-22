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
use crate::store::{self, Manifest, ManifestIndex, PathState, RevertFs, Summary};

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
        "reverted {total} file(s) to {target} ({} restored, {} removed): {shown}",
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
    let Some(checkpoint) = store::latest_checkpoint(fs, session_id)? else {
        return Err(
            "no recorded turn checkpoint yet; a checkpoint is recorded after a turn changes files"
                .to_string(),
        );
    };
    let pre = store::read_snapshot(fs, session_id, &checkpoint.pre)?;
    let end = store::read_snapshot(fs, session_id, &checkpoint.end)?;
    let changed = store::changed_paths(&pre, &end);
    if changed.is_empty() {
        return Ok("the latest checkpoint recorded no file changes; nothing reverted".to_string());
    }
    let actions = store::plan_restore(fs, session_id, &pre, &changed)?;
    let summary = store::apply_plan(fs, &actions)?;
    Ok(describe(&summary, "the state before the latest turn"))
}

/// Revert the workspace to the code state before turn `turn`: the turn's `pre`
/// snapshot when that turn recorded a checkpoint, else the nearest earlier
/// checkpoint's `end`, else the session-start baseline.
///
/// # Errors
///
/// A missing baseline/checkpoint, a malformed store file, or a refused
/// path/blob.
pub fn revert_to_turn(
    fs: &dyn RevertFs,
    session_id: Option<&str>,
    turn: u32,
) -> Result<String, String> {
    if turn == 0 {
        return Err("turn numbers start at 1; nothing restored".to_string());
    }
    let checkpoints = store::checkpoints(fs, session_id)?;
    let before = checkpoints
        .iter()
        .find(|checkpoint| checkpoint.turn_number() == turn)
        .map(|checkpoint| checkpoint.pre.as_str())
        .or_else(|| {
            checkpoints
                .iter()
                .filter(|checkpoint| checkpoint.turn_number() < turn)
                .max_by_key(|checkpoint| checkpoint.turn_number())
                .map(|checkpoint| checkpoint.end.as_str())
        });
    let snapshot = match before {
        Some(hash) => store::read_snapshot(fs, session_id, hash)?,
        None => match store::start_snapshot(fs, session_id)? {
            Some((_, baseline)) => baseline,
            None => {
                return Err(format!(
                    "no baseline or recorded turn checkpoint to restore to before turn {turn}"
                ));
            }
        },
    };
    let current = store::scan_workspace(fs)?;
    let changed = store::changed_paths(&snapshot, &current.manifest);
    if changed.is_empty() {
        return Ok(format!(
            "nothing to revert to turn {turn}: the workspace already matches the code state before that turn"
        ));
    }
    let actions = store::plan_restore(fs, session_id, &snapshot, &changed)?;
    let summary = store::apply_plan(fs, &actions)?;
    Ok(describe(&summary, &format!("the state before turn {turn}")))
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
    let summary = store::apply_plan(fs, &actions)?;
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
    let summary = store::apply_plan(fs, &actions)?;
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

/// Run the extension's one command leaf.
///
/// Arguments: empty opens the selection modal; `diff` shows the unified diff;
/// `latest` and `start` perform the two non-interactive restores; `to-turn N`
/// restores the state before turn N (usable from the CLI verb and from tests).
/// Anything else is refused with the usage.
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
    let mut words = argument.split_whitespace();
    let head = words.next().unwrap_or("");
    match head {
        "diff" => diff_output(fs, session_id),
        "" => interactive(fs, dialogs, session_id),
        "latest" if words.next().is_none() => revert_latest(fs, session_id),
        "start" if words.next().is_none() => revert_since_start(fs, session_id),
        "to-turn" => {
            let Some(raw) = words.next() else {
                return Err(
                    "usage: /revert [latest | start | to-turn <N>] (no argument opens the selection modal)"
                        .to_string(),
                );
            };
            if words.next().is_some() {
                return Err(
                    "usage: /revert [latest | start | to-turn <N>] (no argument opens the selection modal)"
                        .to_string(),
                );
            }
            let turn: u32 = raw
                .parse()
                .map_err(|_| format!("`{raw}` is not a turn number; usage: /revert to-turn <N>"))?;
            revert_to_turn(fs, session_id, turn)
        }
        other => Err(format!(
            "unknown argument `{other}`; usage: /revert [latest | start | to-turn <N>] (no argument opens the selection modal)"
        )),
    }
}
