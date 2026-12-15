//! Gh #617: **every spawn that creates a process group also arms the floor.**
//!
//! # Why this is a structural row and not four more behavioural ones
//!
//! `crates/lca-tools/tests/death_watch.rs` proves the *behaviour* for the three
//! POSIX seams and the interactive handoff, by killing a helper process and checking
//! the command died. This file guards the **class**: the defect was never one
//! spawn missing a kill, it was that "the tree dies with its handle" was believed
//! everywhere and true nowhere a `Drop` could not run. A future spawn site - a new
//! transport, a new platform path - would be correct-looking, pass every behavioural
//! row written for the old ones, and orphan its children exactly like gh #617.
//!
//! So the rule is a shape rule: **a call to `process_group(0)` is a claim that the
//! caller can kill the tree, and the claim is only true if the same file also arms
//! the death-of-owner floor** (a `DeathWatch`, or `spawn_inherited`, which arms one
//! inside `lca-tools`). The seam list is pinned, so a fifth seam fails this row
//! rather than being silently uncovered.
//!
//! Two limits, stated rather than papered over: the scan is textual (a
//! `process_group` call spelled through a helper would not be found), and it reads
//! comment-stripped text, so prose about `process_group(0)` cannot satisfy it.
//!
//! Verifies: FR-TOOL-5, gh #617.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use crate::code_lines;

/// Every file in the workspace that creates a process group, and the floor it arms.
///
/// Adding a row here is a deliberate act: a new seam must say *why* it is covered,
/// which is the whole point of pinning the list instead of only scanning for the
/// pairing.
const SEAMS: [(&str, &str); 4] = [
    (
        "crates/lca-tools/src/process.rs",
        "the tree seam and the interactive handoff both arm a DeathWatch here",
    ),
    (
        "crates/lca-tools/src/pty/unix.rs",
        "the pty session arms a DeathWatch beside its slave, and refuses a session \
         whose tree it cannot kill",
    ),
    (
        "crates/lca-tools/src/ops.rs",
        "the shell tool's piped transport arms a DeathWatch beside its pgid",
    ),
    (
        "crates/lca-tools/src/delegate.rs",
        "the delegate worker arms a DeathWatch beside its child process group (and a \
         Job Object on Windows), refusing to run a tree it could not kill",
    ),
];

/// Every `.rs` file under `crates/*/src`, as `(relative path, source)`.
fn workspace_sources() -> Vec<(String, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    let crates = root.join("crates");
    for entry in std::fs::read_dir(&crates).expect("read crates/") {
        let dir = entry.expect("a crates/ entry").path().join("src");
        if dir.is_dir() {
            walk(root, &dir, &mut out);
        }
    }
    out
}

fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).expect("read a source dir") {
        let path = entry.expect("a source entry").path();
        if path.is_dir() {
            walk(root, &path, out);
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .expect("every source is under the workspace root")
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(&path).expect("read a source file");
        out.push((rel, text));
    }
}

/// The process groups the workspace creates, as `(file, line)` pairs - code only.
fn group_creations() -> Vec<(String, usize)> {
    let mut found = Vec::new();
    for (path, text) in workspace_sources() {
        // Comment lines are skipped (through `crate::code_lines`' one rule) so the
        // prose in this repo about `process_group(0)` - deliberately everywhere - can
        // neither satisfy the pairing nor invent a seam. The index is kept on the
        // **original** line list, so a failure names the line a reader can open.
        let is_comment = |line: &str| code_lines(line).trim().is_empty() && !line.trim().is_empty();
        for (index, line) in text.lines().enumerate() {
            if !is_comment(line) && line.contains("process_group(0)") {
                found.push((path.clone(), index + 1));
            }
        }
    }
    found
}

/// Verifies: gh #617 - a spawn that creates a process group arms the floor, and the
/// seam list is the complete set.
#[test]
fn every_process_group_spawn_arms_the_death_of_owner_floor() {
    let found = group_creations();
    assert!(
        !found.is_empty(),
        "the scan found no `process_group(0)` at all: the walk is broken, not the tree"
    );
    let mut files: Vec<String> = found.iter().map(|(path, _)| path.clone()).collect();
    files.sort();
    files.dedup();

    let pinned: Vec<String> = SEAMS.iter().map(|(path, _)| path.to_string()).collect();
    let mut missing: Vec<&String> = pinned.iter().filter(|path| !files.contains(path)).collect();
    missing.sort();
    assert!(
        missing.is_empty(),
        "these seams no longer create a process group, so their floor entry is stale: {missing:?}"
    );

    for file in &files {
        let (_, reason) = SEAMS
            .iter()
            .find(|(path, _)| path == file)
            .unwrap_or_else(|| {
                panic!(
                    "{file} creates a process group and is not in this row's seam list. A tree \
                     that only dies with its handle is gh #617: arm `DeathWatch` (POSIX) / attach \
                     a kill-on-close Job Object (Windows) in the same file, then add the seam \
                     here with the reason it is covered."
                )
            });
        let text =
            std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file))
                .expect("read the seam file");
        assert!(
            text.contains("DeathWatch::arm")
                || text.contains("spawn_inherited")
                || text.contains("Job::attach"),
            "{file} is pinned as {reason}, but nothing in it arms the floor: a group it creates \
             would outlive a killed LCA"
        );
    }
}

/// Verifies: gh #617 - the helper's kill works on **every** `sh` we ship.
///
/// The first version of the script was a single `kill -9 -- "-$0"`, and it silently
/// did nothing under dash (`/bin/sh` on Debian/Ubuntu): `kill: Illegal number: -`. The
/// helper exited without killing, which is the defect it exists to prevent, and the
/// behavioural row caught it. This row pins the two spellings so the fallback is not
/// "tidied away" later: `--` is what procps needs (without it `-1234` truncates to
/// `-1` and kills every process of our uid), and it is exactly what dash rejects.
#[test]
fn the_helper_script_keeps_both_kill_spellings() {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/lca-tools/src/process.rs"),
    )
    .expect("read the tree seam");
    let start = text
        .find("const WATCHDOG_SCRIPT")
        .expect("the helper's script is declared");
    let line = text[start..].lines().next().expect("the constant's line");
    assert!(
        line.contains("kill -9 -- \"-$0\""),
        "the procps-safe spelling (`kill -9 -- -PGID`) is gone from the helper: {line}"
    );
    assert!(
        line.contains("|| kill -9 \"-$0\""),
        "the dash fallback is gone. dash's builtin `kill` refuses `--` (`Illegal number: -`), \
         and a helper whose kill silently fails is gh #617 unfixed: {line}"
    );
}
