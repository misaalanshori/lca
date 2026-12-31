//! Mid-session instruction updates (gh #217, OpenCode's
//! `InstructionDiscovery.renderUpdate` shape): the host snapshots
//! instruction sources at startup; a change appends a unified diff as a
//! trailing message while `messages[0]` stays byte-identical (FR-CACHE-5,
//! ADR-0017).
//!
//! Gh #623 made the baseline a **snapshot**, not an accumulator. It used to
//! advance to the newly seen bodies on every scan, which meant that an edit was
//! announced once - in the round that happened to run the check - and never
//! again: `messages[0]` still carried the *startup* text, so round 3 of the same
//! turn, and every later turn, received the old instructions with no diff. The
//! baseline is now what the request's system prompt was built from and it never
//! moves, so the delta is a function of the round: every request that needs it
//! carries it, and the check is no longer first-round-only.
//!
//! The baseline lives behind an `Arc<Mutex<..>>` in
//! [`crate::AgentConfig`],
//! so hosts that rebuild the config per generation keep one session
//! snapshot without extra state.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lca_protocol::{ChatMessage, MessageRole};

/// The session's instruction baseline: the bodies the request's system prompt
/// was built from (the first scan), or `None` before that scan.
///
/// It is a snapshot on purpose (gh #623): the diff a request carries is measured
/// against what `messages[0]` says, so it must not advance as the files change.
#[derive(Debug, Default)]
pub struct InstructionBaseline {
    snapshot: Option<HashMap<PathBuf, String>>,
}

/// The shareable baseline handle [`crate::AgentConfig`] carries.
pub type SharedBaseline = Arc<Mutex<InstructionBaseline>>;

/// Re-scan `sources` against the snapshot, returning one trailing message per
/// difference: a unified diff for an edit (the full text when shorter than its
/// diff), the full text for a file that did not exist at startup, and a
/// retirement note naming the path for one that is gone.
///
/// The first scan adopts the files silently and never changes again, so a
/// caller may run this on **every** round: unchanged files produce nothing, and
/// a change keeps producing the same cumulative delta for as long as the
/// request's system prompt disagrees with the disk (gh #623).
pub async fn check_instructions(
    sources: &[PathBuf],
    baseline: &SharedBaseline,
) -> Vec<ChatMessage> {
    let mut seen: HashMap<PathBuf, String> = HashMap::new();
    for path in sources {
        if let Ok(body) = lca_tools::rt::fs::read_to_string(path).await {
            seen.insert(path.clone(), body);
        }
    }
    let mut guard = lock(baseline);
    let mut deltas = Vec::new();
    let Some(snapshot) = guard.snapshot.as_ref() else {
        // The priming scan adopts what `messages[0]` is built from. It says
        // nothing: the request already carries the text.
        guard.snapshot = Some(seen);
        return deltas;
    };
    for (path, body) in &seen {
        match snapshot.get(path) {
            None => deltas.push(new_instructions(path, body)),
            Some(before) if before != body => deltas.push(changed_instructions(path, before, body)),
            _ => {}
        }
    }
    for path in snapshot.keys() {
        if !seen.contains_key(path) {
            // Gh #623: name the file. This used to send the literal text "The
            // instructions from {} no longer apply." - a `{}` placeholder that
            // reached the model as punctuation.
            deltas.push(wrapped(format!(
                "The instructions from {} no longer apply.",
                path.display()
            )));
        }
    }
    deltas
}

/// A new instruction file's full text (OpenCode's added shape).
fn new_instructions(path: &Path, body: &str) -> ChatMessage {
    wrapped(format!(
        "New instructions apply from {}:\n{}",
        path.display(),
        capped(body)
    ))
}

/// An edit's unified diff (OpenCode's changed shape): the hunk when
/// more compact than the full text, the full text otherwise.
fn changed_instructions(path: &Path, before: &str, after: &str) -> ChatMessage {
    let patch = similar::TextDiff::from_lines(before, after)
        .unified_diff()
        .header("before", "after")
        .to_string();
    let hunk = patch
        .find("@@")
        .map(|at| patch[at..].trim_end())
        .unwrap_or("");
    let full = format!(
        "Project instructions in `{}` changed:\n{}",
        path.display(),
        capped(after)
    );
    let text = if hunk.is_empty() || full.len() <= diff_wrapped(path, hunk).len() {
        full
    } else {
        diff_wrapped(path, hunk)
    };
    wrapped(text)
}

/// One instruction delta as an appended message.
///
/// The role is `User`, not `System` (gh #299's builder audit). This file's
/// own comment used to call the position "the skills-merge position",
/// meaning the trailing slot -- but a trailing `System` message is not
/// trailing on the wire at all: every provider builder joins
/// `role == System` messages into the vendor's root `system` /
/// `systemInstruction`, so each instruction edit grew the ROOT prompt and
/// busted the KV cache. That is precisely the class gh #299 fixed for
/// skills, and this is the identical shape (role + wrapper), so it is fixed
/// the same way. The `[instructions changed]` wrapper keeps the delta
/// legible as injected context rather than user speech.
fn wrapped(text: String) -> ChatMessage {
    ChatMessage::text(MessageRole::User, format!("[instructions changed]\n{text}"))
}

/// The diff-shaped delta body.
fn diff_wrapped(path: &Path, hunk: &str) -> String {
    format!(
        "Project instructions in `{}` changed. Here is the diff:\n```diff\n{hunk}\n```",
        path.display()
    )
}

/// Bound one delta's bytes: instruction files are small, but a
/// pathological one must not eat the context window.
fn capped(body: &str) -> String {
    const DELTA_LIMIT_BYTES: usize = 16384;
    if body.len() <= DELTA_LIMIT_BYTES {
        return body.to_string();
    }
    let (kept, _) =
        lca_tools::truncate::truncate_head_tail(body, DELTA_LIMIT_BYTES, usize::MAX, None);
    kept
}

fn lock(baseline: &SharedBaseline) -> std::sync::MutexGuard<'_, InstructionBaseline> {
    baseline.lock().unwrap_or_else(|poison| poison.into_inner())
}
