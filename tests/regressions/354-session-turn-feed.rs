//! Gh #354's structural guard: **the seam is gone, no guest rebuilds the session
//! log, and the world that needs the feed declares it.**
//!
//! The behavioural rows are elsewhere (`lca-core`'s `turns_354`, `lca-tools`'s
//! `turn_feed_tests`, the conformance diff's cross-mode row, and the real-pane
//! `/handoff` row). This file guards three things a behaviour row cannot see,
//! because a behaviour row measures the *current* code rather than the shape it
//! was built in:
//!
//! 1. **the SEAM markers are gone.** `SEAM (gh #196)` was the honest flag that the
//!    command carried no session turns. A guest that starts reporting the same
//!    absence again has regressed, and no row would redden: the notice is a valid
//!    answer.
//! 2. **no guest re-reads the log.** The rejected workaround was reading
//!    `log.jsonl` through `fs`, which bypasses branch ancestry, context edits and
//!    the state-dir exclusion. A guest that does it builds a document describing a
//!    conversation the agent never had, and no test of the *feed* can see it.
//! 3. **the `command` world declares the feed** (and the two imports the guest had
//!    always declared in its manifest and could never call). A guest cannot import
//!    what the world does not offer, and the failure would be a link error only at
//!    load time, in a build nothing here runs.
//!
//! Verifies: FR-EXT-1, FR-EXT-10, gh #354, ADR-0052.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every `.rs` file under a directory, skipping build output.
fn sources_under(dir: &Path) -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == "target") {
                    continue;
                }
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                out.push((path, text));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    assert!(!out.is_empty(), "{} is where it was", dir.display());
    out
}

/// Code lines only: a marker named in a comment *about* its removal is history,
/// not a return of it.
fn code_only(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Verifies: gh #354 - **the SEAM markers are gone.** The honest notice was the
/// flag for a missing channel; the channel exists, so the flag must not.
#[test]
fn no_seam_marker_survives_in_any_guest() {
    let mut offenders = Vec::new();
    for (path, text) in sources_under(&root().join("extensions")) {
        for (index, line) in code_only(&text).lines().enumerate() {
            if line.contains("SEAM (gh #196)") {
                offenders.push(format!("{}:{}", path.display(), index + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "the turn feed exists now, so no guest may report it missing:\n{}",
        offenders.join("\n")
    );
}

/// Verifies: gh #354 - **no guest reads the session log itself.** The feed's whole
/// reason to exist is that a second reader drifts: it would miss branch ancestry,
/// context edits, and the state-dir exclusion, and the resulting document would be
/// quietly wrong rather than loudly broken.
///
/// Scoped to `extensions/`: `lca-session` owns the log and `lca-cli` prints paths
/// into it, which are different jobs.
#[test]
fn no_guest_reads_the_session_log() {
    // Gh #5 sanctions one exception: `session-query` reads a sessions
    // directory the user explicitly attached through the generic ad hoc `fs`
    // path grant (scope `sessions`), never a host path of its own. Every other
    // guest still reads its current session through `session-turns`.
    let sanctioned = root().join("extensions/session-query");
    let mut offenders = Vec::new();
    for (path, text) in sources_under(&root().join("extensions")) {
        if path.starts_with(&sanctioned) {
            continue;
        }
        for (index, line) in code_only(&text).lines().enumerate() {
            if line.contains("log.jsonl") {
                offenders.push(format!("{}:{}", path.display(), index + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "read the session through `lca:host/session-turns`, never from the log file:\n{}",
        offenders.join("\n")
    );
    let sanctioned_source = std::fs::read_to_string(sanctioned.join("src/lib.rs"))
        .expect("the sanctioned session-query guest");
    assert!(
        sanctioned_source.contains("pub const SCOPE: &str = \"sessions\";")
            && sanctioned_source.contains("fs::read(super::SCOPE, path)"),
        "session-query reads the log only through its user-attached fs scope"
    );
}

/// Verifies: gh #354 - **the `command` world declares the feed**, and the two
/// capabilities `/handoff` needs. The second half is the reason the seam existed:
/// `completion` and `fs` were reachable from the tool and compaction worlds only,
/// so a command guest could declare `[capabilities.completion]` and have no way to
/// call it.
#[test]
fn the_command_world_declares_the_feed_and_the_capabilities_it_needs() {
    let wit = std::fs::read_to_string(root().join("wit/world-command.wit"))
        .expect("the command world's WIT");
    for import in [
        "import lca:host/session-turns@0.7.0;",
        "import lca:host/completion@0.7.0;",
        "import lca:host/fs@0.7.0;",
    ] {
        assert!(
            wit.contains(import),
            "the command world must declare `{import}`:\n{wit}"
        );
    }
}

/// Verifies: gh #354, gh #667 - the host installs the feed at the **one**
/// registry-build seam (startup and `/reload`), and fans it out to every handle.
/// The source lives over the live session cell, so hooks (`current-turn`) and
/// commands (`turn-at`/`turn-of-record`) resolve through the same active-branch
/// read. A second install site would be a second place to forget; a missing
/// fan-out would leave one extension blind while another worked.
#[test]
fn the_feed_is_installed_once_and_fanned_out_to_every_handle() {
    let dispatch = std::fs::read_to_string(root().join("crates/lca-cli/src/tui/startup.rs"))
        .expect("the registry-build seam");
    assert!(
        dispatch.contains("SharedTurns(Arc::new(lca_core::StoreTurns::new("),
        "the seam builds the source over the live session:\n{dispatch}"
    );
    assert!(
        dispatch.contains("for handle in registry.handles()")
            && dispatch.contains("handle.set_turn_source(&turn_source)"),
        "and installs it on every handle, not just the one being invoked"
    );
    // One install site in the whole CLI: a second would be a second place to
    // forget when a third front end appears.
    let mut sites = Vec::new();
    for (path, text) in sources_under(&root().join("crates/lca-cli/src")) {
        for (index, line) in code_only(&text).lines().enumerate() {
            if line.contains(".set_turn_source(") && !line.contains("fn set_turn_source") {
                sites.push(format!("{}:{}", path.display(), index + 1));
            }
        }
    }
    assert_eq!(sites.len(), 1, "one install site, found: {sites:?}");
}

/// Verifies: gh #354 - the in-tree guest that reads the feed is `/handoff`, and it
/// reads it through the import in the sandbox and through the engine natively, so
/// the two delivery modes are one implementation behind two channels.
#[test]
fn the_handoff_guest_reads_the_feed_in_both_delivery_modes() {
    let guest = std::fs::read_to_string(root().join("extensions/handoff/src/lib.rs"))
        .expect("the handoff guest");
    assert!(
        guest.contains("session_turns::get_recent_turns(u32::MAX)"),
        "the sandboxed half reads the feed through the import"
    );
    assert!(
        guest.contains(".recent_turns(u32::MAX)"),
        "and the native half through the same engine the import uses"
    );
    assert!(
        guest.contains("handoff_plan(") && guest.matches("handoff_plan(").count() >= 3,
        "both modes answer through the one plan builder"
    );
}
