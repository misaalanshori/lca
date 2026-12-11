//! Gh #395: **a session directory is removed in exactly one way.**
//!
//! Deleting from `/resume` must be recoverable, and recoverability is not a
//! property of the UI's copy - it is a property of *who owns the removal*. The
//! store's `trash` **renames** the session's directory into
//! `<root>/trash/<id>-<ts>/`, which is what makes "move it back and it resumes
//! again" true (`lca-session/tests/log/forks.rs::a_trashed_session_is_resumable...`),
//! and it is also the only place that knows the layout (`sessions/<project>/<id>`,
//! `meta.json`, the fork tree naming the same ids).
//!
//! This is a **source scan**, the shape this repo uses for "one owner" rules
//! (#333's overlay registry, the ceiling checker). It is deliberately about
//! *session* directories rather than about every `remove_dir_all` in the tree: a
//! temp file or a scratch root is not a session, and a guard that listed all
//! twenty of them with a reason each would teach the next reader nothing. So:
//!
//! 1. nothing outside the session store removes a directory whose argument names
//!    a session;
//! 2. inside the store, exactly **one** removal exists, and it is the failed-fork
//!    guard - named here with its reason;
//! 3. the store's delete is a rename into `trash/` (the recovery mechanism), and
//! 4. the interface has no removal at all: it asks the host.

use std::path::{Path, PathBuf};

/// The repository root.
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every production `.rs` file under `crates/*/src`, recursively.
///
/// Test code is excluded twice over, because both shapes exist here: a file whose
/// name ends `_tests.rs` (declared with `#[path]` from a barrel) and a `mod tests`
/// at the bottom of a production file. A scratch directory torn down in a test is
/// not a delete path.
fn sources() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && !path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with("_tests.rs"))
            {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root().join("crates")) {
        for entry in entries.flatten() {
            let src = entry.path().join("src");
            if src.is_dir() {
                walk(&src, &mut out);
            }
        }
    }
    out
}

/// A file's text with its inline `mod tests` cut off (the tree's convention: the
/// test module is last).
fn production_text(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    match text.find("#[cfg(test)]") {
        Some(cut) => text[..cut].to_string(),
        None => text,
    }
}

/// The argument text of every `remove_dir_all(...)` / `remove_dir(...)` call, on
/// the line the call starts, paired with its line number.
fn directory_removals(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (number, line) in text.lines().enumerate() {
        for needle in ["remove_dir_all(", "remove_dir("] {
            if let Some(at) = line.find(needle) {
                out.push((number + 1, line[at..].trim().to_string()));
            }
        }
    }
    out
}

/// The one removal the store is allowed to have: a fork that failed before it
/// landed leaves a half-made copy that was never a resumable session.
const FAILED_FORK_GUARD: &str = "remove_dir_all(&self.dir);";

/// Whether a removal's argument names a session directory.
fn names_a_session(argument: &str) -> bool {
    ["session", ".dir()", "log_path", "meta_path"]
        .iter()
        .any(|token| argument.contains(token))
}

// Verifies: gh #395 - **nothing outside the session store removes a directory that
// names a session.** The scan is anchored on the *argument*, so a temp file or a
// scratch root passes and a second session-delete path cannot: it would either
// call `.dir()`/`session` (naming what it deletes) or sit in the store, and both
// are checked.
#[test]
fn no_path_outside_the_store_removes_a_session_directory() {
    let mut offenders = Vec::new();
    for path in sources() {
        let relative = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if relative.starts_with("crates/lca-session/src/store/") {
            continue;
        }
        for (line, argument) in directory_removals(&production_text(&path)) {
            if names_a_session(&argument) {
                offenders.push(format!("{relative}:{line}: {argument}"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these files remove a directory that names a session - a delete must go \
         through `SessionStore::trash` so it stays recoverable: {offenders:?}"
    );
}

// Verifies: gh #395 - **the store has exactly one directory removal, and it is the
// failed-fork guard.** A session's own deletion is a `rename` (the next row), so a
// second `remove_dir_all` here is either a new delete path or a cleanup that
// forgot what it was touching - and both deserve the reader's attention.
#[test]
fn the_store_has_one_directory_removal_and_it_is_the_failed_fork_guard() {
    let mut found = Vec::new();
    for path in sources() {
        let relative = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if !relative.starts_with("crates/lca-session/src/store/") {
            continue;
        }
        for (line, argument) in directory_removals(&production_text(&path)) {
            found.push((relative.clone(), line, argument));
        }
    }
    assert_eq!(
        found.len(),
        1,
        "the store removes a directory in exactly one place: {found:?}"
    );
    let (file, line, argument) = &found[0];
    assert_eq!(
        (file.as_str(), argument.as_str()),
        ("crates/lca-session/src/store/forks.rs", FAILED_FORK_GUARD),
        "and it is `ForkDirGuard`'s Drop at {file}:{line}: a fork that failed before \
         it landed leaves a half-made copy that was never a resumable session \
         (`disarm` on success)"
    );
}

// Verifies: gh #395 - **the delete is a rename into `trash/`.** That is the whole
// recovery mechanism (move the directory back and the session resumes), so a
// copy-then-delete or a `remove_dir_all` would pass "the session is gone" and lose
// the promise.
#[test]
fn deleting_a_session_moves_it_into_trash() {
    let text = std::fs::read_to_string(root().join("crates/lca-session/src/store/forks.rs"))
        .unwrap_or_default();
    let trash = text
        .split("pub fn trash(")
        .nth(1)
        .and_then(|rest| rest.split("\n    /// ").next())
        .expect("`SessionStore::trash` exists");
    assert!(
        trash.contains("std::fs::rename(session.dir(), &target)"),
        "the trash **moves** the directory, it does not copy and delete:\n{trash}"
    );
    assert!(
        trash.contains(r#".join("trash")"#),
        "and the target is the store's own `trash/`, so recovery is a move back:\n{trash}"
    );
    assert!(
        !trash.contains("remove_dir"),
        "a removal here would delete what the notice tells the reader to recover:\n{trash}"
    );
}

// Verifies: gh #395 - **the interface never deletes a session itself.** `lca-ui`
// has no filesystem route to a session: the `/resume` keys ask the host through
// the `delete_session` hook, which is the store's own `trash`. A `remove_*` here
// would be a delete that recovery cannot reach.
#[test]
fn the_interface_deletes_sessions_only_through_the_hook() {
    let mut offenders = Vec::new();
    for path in sources() {
        let relative = path
            .strip_prefix(root())
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if !relative.starts_with("crates/lca-ui/src/") {
            continue;
        }
        let text = production_text(&path);
        for needle in [
            "remove_dir_all(",
            "remove_dir(",
            "std::fs::remove_file(",
            "std::fs::remove(",
        ] {
            if text.contains(needle) {
                offenders.push(format!("{relative}: {needle}"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "the interface must ask the host to delete a session, never do it: {offenders:?}"
    );

    let keys = std::fs::read_to_string(root().join("crates/lca-ui/src/chat_modal_keys.rs"))
        .unwrap_or_default();
    assert!(
        keys.contains("request_resume_delete") && keys.contains("commit_resume_delete"),
        "the `/resume` keys route through the delete request/commit pair"
    );
    let commands =
        std::fs::read_to_string(root().join("crates/lca-ui/src/chat_session_commands.rs"))
            .unwrap_or_default();
    assert!(
        commands.contains("hooks.delete_session"),
        "and that pair goes through the host's `delete_session` hook, which is the \
         store's `trash`"
    );
}
