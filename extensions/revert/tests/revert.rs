//! Unit rows for the snapshot store, the diff engine, and the command logic
//! (gh #224): driven over an in-memory filesystem and a scripted dialog
//! prompter, so every branch is deterministic and needs no WASM runtime.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::BTreeMap;
use std::sync::Mutex;

use revert::commands::{self, Answer, Pick, Question, RevertDialogs};
use revert::diff;
use revert::store::{self, RevertFs, Stat};

#[derive(Debug, Clone)]
enum Node {
    Dir,
    File(Vec<u8>),
}

#[derive(Default)]
struct MemState {
    scopes: BTreeMap<String, BTreeMap<String, Node>>,
}

struct MemFs {
    state: Mutex<MemState>,
}

impl MemFs {
    fn new() -> MemFs {
        let mut scopes = BTreeMap::new();
        for scope in ["workspace", "private"] {
            let mut root = BTreeMap::new();
            root.insert(String::new(), Node::Dir);
            scopes.insert(scope.to_string(), root);
        }
        MemFs {
            state: Mutex::new(MemState { scopes }),
        }
    }

    fn ws(&self, path: &str, bytes: &str) {
        self.ws_bytes(path, bytes.as_bytes());
    }

    fn ws_bytes(&self, path: &str, bytes: &[u8]) {
        let mut state = self.state.lock().unwrap();
        let scope = state.scopes.get_mut("workspace").unwrap();
        ensure_parents(scope, path);
        scope.insert(path.to_string(), Node::File(bytes.to_vec()));
    }

    fn remove_ws(&self, path: &str) {
        let mut state = self.state.lock().unwrap();
        state.scopes.get_mut("workspace").unwrap().remove(path);
    }

    fn ws_text(&self, path: &str) -> Option<String> {
        let state = self.state.lock().unwrap();
        match state.scopes.get("workspace")?.get(path)? {
            Node::File(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
            Node::Dir => None,
        }
    }

    fn ws_exists(&self, path: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .scopes
            .get("workspace")
            .unwrap()
            .contains_key(path)
    }

    fn private_files(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        state
            .scopes
            .get("private")
            .unwrap()
            .iter()
            .filter(|(_, node)| matches!(node, Node::File(_)))
            .map(|(path, _)| path.clone())
            .collect()
    }
}

fn ensure_parents(scope: &mut BTreeMap<String, Node>, path: &str) {
    let mut prefix = String::new();
    let parts: Vec<&str> = path.split('/').collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        scope.entry(prefix.clone()).or_insert(Node::Dir);
    }
}

fn normalize(path: &str) -> String {
    let trimmed = path.trim_start_matches("./");
    if trimmed == "." {
        String::new()
    } else {
        trimmed.to_string()
    }
}

impl RevertFs for MemFs {
    fn read(&self, scope: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
        let state = self.state.lock().unwrap();
        let map = state
            .scopes
            .get(scope)
            .ok_or_else(|| format!("unknown scope {scope}"))?;
        match map.get(&normalize(path)) {
            Some(Node::File(bytes)) => Ok(Some(bytes.clone())),
            Some(Node::Dir) => Err(format!("`{path}` is a directory")),
            None => Ok(None),
        }
    }

    fn write(&self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let map = state
            .scopes
            .get_mut(scope)
            .ok_or_else(|| format!("unknown scope {scope}"))?;
        let key = normalize(path);
        ensure_parents(map, &key);
        map.insert(key, Node::File(bytes.to_vec()));
        Ok(())
    }

    fn delete(&self, scope: &str, path: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let map = state
            .scopes
            .get_mut(scope)
            .ok_or_else(|| format!("unknown scope {scope}"))?;
        map.remove(&normalize(path));
        Ok(())
    }

    fn list(&self, scope: &str, path: &str) -> Result<Vec<String>, String> {
        let state = self.state.lock().unwrap();
        let map = state
            .scopes
            .get(scope)
            .ok_or_else(|| format!("unknown scope {scope}"))?;
        let dir = normalize(path);
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        let mut names = Vec::new();
        for key in map.keys() {
            if key.is_empty() || !key.starts_with(&prefix) {
                continue;
            }
            let rest = &key[prefix.len()..];
            if rest.is_empty() {
                continue;
            }
            let name = rest.split('/').next().unwrap_or("");
            if !names.iter().any(|existing: &String| existing == name) {
                names.push(name.to_string());
            }
        }
        names.sort();
        Ok(names)
    }

    fn stat(&self, scope: &str, path: &str) -> Result<Option<Stat>, String> {
        let state = self.state.lock().unwrap();
        let map = state
            .scopes
            .get(scope)
            .ok_or_else(|| format!("unknown scope {scope}"))?;
        match map.get(&normalize(path)) {
            Some(Node::Dir) => Ok(Some(Stat {
                is_dir: true,
                len: 0,
            })),
            Some(Node::File(bytes)) => Ok(Some(Stat {
                is_dir: false,
                len: bytes.len() as u64,
            })),
            None => Ok(None),
        }
    }
}

#[derive(Default)]
struct ScriptDialogs {
    select_choice: Option<String>,
    select_options: Vec<String>,
    select_calls: usize,
    answers: Option<Vec<Answer>>,
    questions: Vec<Question>,
}

impl RevertDialogs for ScriptDialogs {
    fn select(&mut self, _title: &str, options: &[String]) -> Result<Option<String>, String> {
        self.select_calls += 1;
        self.select_options = options.to_vec();
        Ok(self.select_choice.clone())
    }

    fn questionnaire(
        &mut self,
        _title: &str,
        questions: &[Question],
    ) -> Result<Option<Vec<Answer>>, String> {
        self.questions = questions.to_vec();
        Ok(self.answers.clone())
    }
}

/// Run one pre-turn and post-turn hook pair with the given mutation.
fn turn(fs: &MemFs, mutate: impl FnOnce(&MemFs)) -> store::PostTurn {
    store::take_pre_turn(fs, Some("s1")).unwrap();
    mutate(fs);
    store::take_post_turn(fs, Some("s1"), "ok").unwrap()
}

// Verifies: gh #224 AC2 - `/diff` shows a unified diff with file headers and
// `@@` hunks against the session-start snapshot; unchanged files are omitted.
#[test]
fn diff_shows_a_unified_diff_of_files_changed_since_the_session_start() {
    let fs = MemFs::new();
    fs.ws("keep.txt", "same\n");
    fs.ws("a.txt", "one\ntwo\nthree\n");
    fs.ws("gone.txt", "bye\n");
    store::take_pre_turn(&fs, Some("s1")).unwrap();

    fs.ws("a.txt", "one\nTWO\nthree\n");
    fs.remove_ws("gone.txt");
    fs.ws("new.txt", "hello\nworld\n");

    let out = commands::diff_output(&fs, Some("s1")).unwrap();
    assert!(
        out.contains("--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n"),
        "{out}"
    );
    assert!(
        out.contains("--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+hello\n+world\n"),
        "new file shown as added:\n{out}"
    );
    assert!(
        out.contains("--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n"),
        "deleted file shown as deleted:\n{out}"
    );
    assert!(!out.contains("keep.txt"), "unchanged files omitted:\n{out}");
}

// Verifies: gh #224 AC2 - a binary file is reported as differing instead of
// being forced through the text differ.
#[test]
fn diff_reports_binary_files_as_differing() {
    let fs = MemFs::new();
    fs.ws_bytes("img.bin", &[0, 1, 2, 3]);
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    fs.ws_bytes("img.bin", &[0, 9, 2, 3]);
    let out = commands::diff_output(&fs, Some("s1")).unwrap();
    assert!(
        out.contains("Binary files a/img.bin and b/img.bin differ"),
        "{out}"
    );
}

// Verifies: gh #224 AC1 - the snapshot store lives in the extension's private
// scope and never writes inside the workspace's `.git`: every private path is
// under `revert/`, and the `.git` tree the walk ignores is byte-identical.
#[test]
fn a_shadow_snapshot_never_touches_the_users_git_index_or_refs() {
    let fs = MemFs::new();
    fs.ws(".git/index", "INDEX-BYTES");
    fs.ws(".git/HEAD", "ref: refs/heads/main\n");
    fs.ws("a.txt", "one\n");
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    fs.ws("a.txt", "changed\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    let _ = commands::diff_output(&fs, Some("s1")).unwrap();
    let mut dialogs = ScriptDialogs {
        select_choice: Some(commands::MODE_START.to_string()),
        ..Default::default()
    };
    let _ = commands::run_command(&fs, &mut dialogs, Some("s1"), "").unwrap();

    assert_eq!(fs.ws_text(".git/index").as_deref(), Some("INDEX-BYTES"));
    assert_eq!(
        fs.ws_text(".git/HEAD").as_deref(),
        Some("ref: refs/heads/main\n")
    );
    let private = fs.private_files();
    assert!(!private.is_empty(), "the store lives in private");
    assert!(
        private
            .iter()
            .all(|path| path.starts_with("revert/v1/sessions/")),
        "every store file is under the extension's own subtree: {private:?}"
    );
}

// Verifies: gh #224 AC3 - reverting the latest turn restores changed files to
// their pre-turn bytes, removes files the turn added, and leaves unrelated
// user edits outside the turn's changed set untouched.
#[test]
fn revert_restores_modified_files_to_their_pre_turn_state_and_removes_added_ones() {
    let fs = MemFs::new();
    fs.ws("a.txt", "before\n");
    fs.ws("unrelated.txt", "keep user\n");
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    fs.ws("a.txt", "after\n");
    fs.ws("added.txt", "new file\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    // A user edit to an untouched file after the turn.
    fs.ws("unrelated.txt", "user edited it\n");

    let out = commands::revert_latest(&fs, Some("s1")).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("before\n"));
    assert!(!fs.ws_exists("added.txt"), "the added file was removed");
    assert_eq!(
        fs.ws_text("unrelated.txt").as_deref(),
        Some("user edited it\n"),
        "an unrelated edit is untouched"
    );
    assert!(
        out.contains("2 file(s)") && out.contains("1 restored") && out.contains("1 removed"),
        "{out}"
    );
}

// Verifies: gh #224 - a turn whose physical tree did not change records no
// checkpoint, so a later "revert latest" has nothing to revert.
#[test]
fn a_turn_that_changed_nothing_records_no_checkpoint() {
    let fs = MemFs::new();
    fs.ws("a.txt", "same\n");
    let outcome = turn(&fs, |_| {});
    assert_eq!(outcome, store::PostTurn::Unchanged);
    assert!(
        store::latest_checkpoint(&fs, Some("s1")).unwrap().is_none(),
        "no checkpoint recorded"
    );
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(error.contains("no recorded turn checkpoint"), "{error}");
}

// Verifies: gh #224 - a file over the per-file cap is omitted from snapshots
// and `/diff` says so honestly instead of pretending the tree is unchanged.
#[test]
fn a_file_over_the_per_file_cap_is_omitted_and_reported_honestly() {
    let fs = MemFs::new();
    fs.ws("small.txt", "ok\n");
    fs.ws_bytes("big.bin", &vec![b'x'; (store::MAX_FILE_BYTES as usize) + 1]);
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    fs.ws("small.txt", "changed\n");
    let out = commands::diff_output(&fs, Some("s1")).unwrap();
    assert!(out.contains("big.bin was not snapshotted"), "{out}");
    assert!(
        out.contains("1048577 bytes exceeds the 1048576 byte"),
        "{out}"
    );
}

// Verifies: gh #224 - the modal offers the three documented choices and the
// specific-files arm asks one multi-select questionnaire over the changed files
// and announces the outcome.
#[test]
fn the_revert_modal_offers_latest_turn_since_start_and_specific_files() {
    let fs = MemFs::new();
    fs.ws("a.txt", "one\n");
    fs.ws("b.txt", "two\n");
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    fs.ws("a.txt", "changed\n");
    fs.ws("b.txt", "also changed\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();

    // The three choices are offered, in order.
    let mut dialogs = ScriptDialogs::default();
    let out = commands::run_command(&fs, &mut dialogs, Some("s1"), "").unwrap();
    assert_eq!(dialogs.select_calls, 1);
    assert_eq!(
        dialogs.select_options,
        vec![
            commands::MODE_LATEST.to_string(),
            commands::MODE_START.to_string(),
            commands::MODE_FILES.to_string()
        ]
    );
    assert_eq!(out, "revert cancelled; nothing changed");

    // Selecting one file restores only that file.
    let mut dialogs = ScriptDialogs {
        select_choice: Some(commands::MODE_FILES.to_string()),
        answers: Some(vec![Answer {
            header: "files".to_string(),
            picks: vec![Pick {
                text: "a.txt".to_string(),
                custom: false,
            }],
        }]),
        ..Default::default()
    };
    let out = commands::run_command(&fs, &mut dialogs, Some("s1"), "").unwrap();
    assert_eq!(dialogs.questions.len(), 1);
    assert_eq!(dialogs.questions[0].options, vec!["a.txt", "b.txt"]);
    assert!(dialogs.questions[0].multiple);
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("one\n"));
    assert_eq!(
        fs.ws_text("b.txt").as_deref(),
        Some("also changed\n"),
        "the unselected file is untouched"
    );
    assert!(
        out.contains("reverted 1 file(s)") && out.contains("a.txt"),
        "{out}"
    );
}

// Verifies: gh #224 AC3 - the "since session start" arm restores everything
// since the baseline, including files added earlier in the session.
#[test]
fn revert_since_start_restores_every_change_since_the_baseline() {
    let fs = MemFs::new();
    fs.ws("a.txt", "one\n");
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    fs.ws("a.txt", "two\n");
    fs.ws("added.txt", "new\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    fs.ws("a.txt", "three\n");
    fs.remove_ws("added.txt");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();

    let mut dialogs = ScriptDialogs {
        select_choice: Some(commands::MODE_START.to_string()),
        ..Default::default()
    };
    let out = commands::run_command(&fs, &mut dialogs, Some("s1"), "").unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("one\n"));
    assert!(!fs.ws_exists("added.txt"));
    assert!(out.contains("the session start"), "{out}");
}

// Verifies: gh #224 AC5 - a workspace-escaping path is refused before any
// write, including a tampered manifest inside the store aimed at `.git/index`
// or outside the workspace.
#[test]
fn a_workspace_escaping_path_is_refused() {
    for bad in [
        "../escape.txt",
        "/etc/passwd",
        "C:/Windows/win.ini",
        "dir/../../escape.txt",
        ".git/index",
        "sub\\path.txt",
        "a//b.txt",
        "./a.txt",
    ] {
        assert!(
            store::validate_rel_path(bad).is_err(),
            "`{bad}` must be refused"
        );
    }
    for good in ["a.txt", "dir/file.txt", "targeted/x.rs"] {
        assert!(store::validate_rel_path(good).is_ok(), "`{good}` is legal");
    }

    // A tampered snapshot manifest with an escaping path is refused when it is
    // used to plan a restore (and nothing on the workspace is written).
    let fs = MemFs::new();
    fs.ws("a.txt", "one\n");
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    let bad_manifest = store::Manifest {
        version: 1,
        entries: vec![store::Entry {
            path: "../escape.txt".to_string(),
            hash: store::sha256_hex(b"evil"),
            size: 4,
        }],
        omitted: Vec::new(),
    };
    let paths = vec!["../escape.txt".to_string()];
    let error = store::plan_restore(&fs, Some("s1"), &bad_manifest, &paths).unwrap_err();
    assert!(error.contains("leaves the workspace"), "{error}");
    assert!(!fs.private_files().iter().any(|p| p.contains("escape")));
}

// Verifies: gh #224 - retention keeps only the last MAX_CHECKPOINTS and
// garbage-collects unreferenced snapshots and blobs.
#[test]
fn retention_keeps_the_last_checkpoints_and_prunes_the_rest() {
    let fs = MemFs::new();
    fs.ws("a.txt", "v0\n");
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    let turns = store::MAX_CHECKPOINTS + 3;
    for step in 1..=turns {
        fs.ws("a.txt", &format!("v{step}\n"));
        fs.ws(&format!("f{step}.txt"), "new\n");
        store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
        let _ = fs;
        store::take_pre_turn(&fs, Some("s1")).unwrap();
    }
    let checkpoints: Vec<String> = fs
        .private_files()
        .into_iter()
        .filter(|path| path.contains("/ckpt/"))
        .collect();
    assert_eq!(checkpoints.len(), store::MAX_CHECKPOINTS, "{checkpoints:?}");
    let snaps: Vec<String> = fs
        .private_files()
        .into_iter()
        .filter(|path| path.contains("/snap/"))
        .collect();
    assert!(
        snaps.len() <= store::MAX_CHECKPOINTS * 2 + 2,
        "old snapshots were pruned: {snaps:?}"
    );
    let retention_files: Vec<String> = fs
        .private_files()
        .into_iter()
        .filter(|path| path.ends_with("/retention.json"))
        .collect();
    assert_eq!(retention_files.len(), 1, "{retention_files:?}");
    let retention_bytes = fs.read("private", &retention_files[0]).unwrap().unwrap();
    assert!(
        retention_bytes.len() < 64,
        "retention metadata is one fixed-size scalar: {} bytes",
        retention_bytes.len()
    );
    let retention = store::retention(&fs, Some("s1")).unwrap();
    assert_eq!(retention.pruned_count, 3);
}

// Verifies: gh #224 - text edge cases: unterminated final lines keep their
// marker and a trailing-newline-only change is still a change.
#[test]
fn unified_diff_handles_unterminated_lines_and_headers() {
    let diff = diff::unified_file("f.txt", "a\nb", "a\nB", true, true).unwrap();
    assert_eq!(
        diff,
        "--- a/f.txt\n+++ b/f.txt\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+B\n\\ No newline at end of file\n"
    );
    let added = diff::unified_file("new.txt", "", "x\n", false, true).unwrap();
    assert_eq!(added, "--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+x\n");
    let newline_only = diff::unified_file("f.txt", "a\n", "a", true, true).unwrap();
    assert_eq!(
        newline_only,
        "--- a/f.txt\n+++ b/f.txt\n@@ -1 +1 @@\n-a\n+a\n\\ No newline at end of file\n"
    );
    assert!(diff::unified_file("f.txt", "same\n", "same\n", true, true).is_none());
}

// Verifies: gh #224 - multiple hunks in one file get separate `@@` headers
// with three lines of context and a gap larger than six lines splits them.
#[test]
fn unified_diff_splits_distant_changes_into_separate_hunks() {
    let old: String = (1..=20).map(|n| format!("line {n}\n")).collect();
    let mut new_lines: Vec<String> = (1..=20).map(|n| format!("line {n}\n")).collect();
    new_lines[1] = "changed 2\n".to_string();
    new_lines[17] = "changed 18\n".to_string();
    let new: String = new_lines.concat();
    let diff = diff::unified_file("m.txt", &old, &new, true, true).unwrap();
    assert_eq!(
        diff.matches("@@ ").count(),
        2,
        "distant changes split into two hunks:\n{diff}"
    );
    assert!(diff.contains("@@ -1,5 +1,5 @@"), "{diff}");
    assert!(diff.contains("@@ -15,6 +15,6 @@"), "{diff}");
}

// Verifies: gh #224 - arguments dispatch explicitly for the CLI verb and
// unknown arguments are refused with the usage.
#[test]
fn explicit_arguments_select_the_mode_without_a_dialog() {
    let fs = MemFs::new();
    fs.ws("a.txt", "one\n");
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    fs.ws("a.txt", "two\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    let mut dialogs = ScriptDialogs::default();
    let diff = commands::run_command(&fs, &mut dialogs, Some("s1"), "diff").unwrap();
    assert!(diff.contains("-one\n+two\n"), "{diff}");
    let out = commands::run_command(&fs, &mut dialogs, Some("s1"), "latest").unwrap();
    assert!(out.contains("reverted 1 file(s)"), "{out}");
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("one\n"));
    assert_eq!(dialogs.select_calls, 0, "explicit args need no modal");
    let error = commands::run_command(&fs, &mut dialogs, Some("s1"), "bogus").unwrap_err();
    assert!(error.contains("usage:"), "{error}");
}

/// In-memory extension `state` bag for the turn-counter rows.
#[derive(Default)]
struct MemBag {
    values: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl store::StateBag for MemBag {
    fn read_state(&self, key: &str) -> Option<Vec<u8>> {
        self.values
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(key)
            .cloned()
    }

    fn write_state(&self, key: &str, value: &[u8]) -> Result<(), String> {
        self.values
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key.to_string(), value.to_vec());
        Ok(())
    }
}

// Start one turn through the state-bag counter and the explicit-turn pre hook.
fn start_turn(fs: &MemFs, state: &MemBag, session: &str) -> u32 {
    let turn = store::begin_turn(fs, state, Some(session));
    store::take_pre_turn_with_turn(fs, Some(session), turn).unwrap();
    turn
}

// Verifies: gh #394 AC4 - `to-turn K` restores the code state before turn K:
// the turn's pre snapshot when it changed files (modified bytes back, files
// added by the turn removed), the nearest earlier checkpoint's end when turn
// K recorded no checkpoint, or the session-start baseline when nothing earlier
/// exists; a store with no baseline or checkpoint refuses by name.
#[test]
fn revert_to_turn_restores_the_code_state_before_that_turn_and_refuses_by_name_without_a_baseline()
{
    let fs = MemFs::new();
    let state = MemBag::default();
    fs.ws("a.txt", "v0\n");
    fs.ws("keep.txt", "keep\n");

    // Turn 1: baseline v0 -> adds one.txt, changes a to v1.
    assert_eq!(start_turn(&fs, &state, "s1"), 1);
    fs.ws("a.txt", "v1\n");
    fs.ws("one.txt", "added in turn 1\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();

    // Turn 2: pre is v1/one; changes a to v2 and adds two.txt.
    assert_eq!(start_turn(&fs, &state, "s1"), 2);
    fs.ws("a.txt", "v2\n");
    fs.ws("two.txt", "added in turn 2\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();

    // Restore before turn 2: exact pre-turn bytes, turn-2 addition removed,
    // unrelated and turn-1 files untouched.
    let out = commands::revert_to_turn(&fs, Some("s1"), 2).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("v1\n"));
    assert_eq!(fs.ws_text("one.txt").as_deref(), Some("added in turn 1\n"));
    assert!(!fs.ws_exists("two.txt"), "turn 2's addition removed");
    assert_eq!(fs.ws_text("keep.txt").as_deref(), Some("keep\n"));
    assert!(
        out.contains("reverted 2 file(s)") && out.contains("the state before turn 2"),
        "{out}"
    );
    let again = commands::revert_to_turn(&fs, Some("s1"), 2).unwrap();
    assert!(again.contains("nothing to revert to turn 2"), "{again}");

    // Restore before turn 1: the session-start baseline, turn-1 addition gone.
    let out = commands::revert_to_turn(&fs, Some("s1"), 1).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("v0\n"));
    assert!(!fs.ws_exists("one.txt"), "turn 1's addition removed");
    assert!(out.contains("the state before turn 1"), "{out}");

    // A fresh store with no snapshot/baseline refuses by name.
    let empty = MemFs::new();
    let error = commands::revert_to_turn(&empty, Some("missing"), 1).unwrap_err();
    assert!(
        error.contains("no baseline") && error.contains("turn 1"),
        "{error}"
    );
    let error = commands::run_command(
        &empty,
        &mut ScriptDialogs::default(),
        Some("missing"),
        "to-turn 1",
    )
    .unwrap_err();
    assert!(error.contains("no baseline"), "{error}");
}

// Verifies: gh #394 AC4 - checkpoints record the turn number from the state
// bag (gaps for turns that changed nothing), a turn with no checkpoint falls
// back to the nearest earlier checkpoint's end or the session-start baseline,
// and a pre-existing checkpoint JSON without `turn` still reads by `seq`.
#[test]
fn checkpoints_record_their_turn_number_and_older_checkpoints_still_read() {
    let fs = MemFs::new();
    let state = MemBag::default();
    fs.ws("a.txt", "v0\n");
    assert_eq!(start_turn(&fs, &state, "s1"), 1);
    fs.ws("a.txt", "v1\n");
    assert!(matches!(
        store::take_post_turn(&fs, Some("s1"), "ok").unwrap(),
        store::PostTurn::Recorded { seq: 1 }
    ));
    let first = store::checkpoints(&fs, Some("s1")).unwrap();
    assert_eq!(first[0].turn, Some(1), "checkpoint records turn 1");
    let raw = fs
        .read("private", "revert/v1/sessions/s1/ckpt/0001.json")
        .unwrap()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(json["turn"], 1, "the on-disk checkpoint names its turn");

    // Turn 2 changes nothing: the counter advances but no checkpoint lands.
    assert_eq!(start_turn(&fs, &state, "s1"), 2);
    assert_eq!(
        store::take_post_turn(&fs, Some("s1"), "ok").unwrap(),
        store::PostTurn::Unchanged
    );
    assert_eq!(store::checkpoints(&fs, Some("s1")).unwrap().len(), 1);

    // Turn 3 changes a: its checkpoint records turn 3, not seq 2.
    assert_eq!(start_turn(&fs, &state, "s1"), 3);
    fs.ws("a.txt", "v2\n");
    assert!(matches!(
        store::take_post_turn(&fs, Some("s1"), "ok").unwrap(),
        store::PostTurn::Recorded { seq: 2 }
    ));
    let both = store::checkpoints(&fs, Some("s1")).unwrap();
    assert_eq!(both[1].seq, 2);
    assert_eq!(both[1].turn, Some(3), "the second checkpoint names turn 3");

    // to-turn 3 (turn 3 changed): its own pre snapshot is v1.
    let out = commands::revert_to_turn(&fs, Some("s1"), 3).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("v1\n"), "{out}");
    // Restore work before testing the no-checkpoint fallback below.

    // Rewind state by leaving v1 and executing another changed turn 4.
    assert_eq!(start_turn(&fs, &state, "s1"), 4);
    fs.ws("a.txt", "v3\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();

    // Turn 2 recorded no checkpoint (changed nothing): nearest earlier
    // checkpoint is turn 1, whose end is v1 - the state before turn 2.
    let out = commands::revert_to_turn(&fs, Some("s1"), 2).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("v1\n"), "{out}");

    // Pre-existing store: a checkpoint JSON written before the `turn` field
    // existed is read at its seq order, and a fresh state counter continues
    // after it instead of restarting.
    let old = MemFs::new();
    let old_state = MemBag::default();
    old.ws("a.txt", "old0\n");
    store::take_pre_turn(&old, Some("s1")).unwrap();
    old.ws("a.txt", "old1\n");
    store::take_post_turn(&old, Some("s1"), "ok").unwrap();
    let old_path = "revert/v1/sessions/s1/ckpt/0001.json";
    let bytes = old.read("private", old_path).unwrap().unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value.as_object_mut().unwrap().remove("turn");
    old.write("private", old_path, &serde_json::to_vec(&value).unwrap())
        .unwrap();
    let read = store::checkpoints(&old, Some("s1")).unwrap();
    assert_eq!(read[0].turn, None, "the old checkpoint has no turn field");
    assert_eq!(read[0].turn_number(), 1, "seq is the old ordering");
    let out = commands::revert_to_turn(&old, Some("s1"), 1).unwrap();
    assert_eq!(old.ws_text("a.txt").as_deref(), Some("old0\n"), "{out}");
    assert_eq!(
        store::begin_turn(&old, &old_state, Some("s1")),
        2,
        "a fresh state counter seeds from the old checkpoint's seq"
    );
}

/// Scripted active-branch resolver for the gh #667/#676 rows.
struct TestTurns {
    turns: Vec<store::TurnIdentity>,
    aliases: BTreeMap<String, usize>,
}

impl TestTurns {
    fn new(entries: &[(&str, u32)]) -> Self {
        TestTurns {
            turns: entries
                .iter()
                .map(|(id, number)| store::TurnIdentity {
                    number: *number,
                    record_id: (*id).to_string(),
                })
                .collect(),
            aliases: BTreeMap::new(),
        }
    }

    fn alias(mut self, record_id: &str, turn_record_id: &str) -> Self {
        if let Some(index) = self
            .turns
            .iter()
            .position(|identity| identity.record_id == turn_record_id)
        {
            self.aliases.insert(record_id.to_string(), index);
        }
        self
    }
}

impl store::TurnLookup for TestTurns {
    fn available(&self) -> bool {
        true
    }

    fn current(&self) -> Option<store::TurnIdentity> {
        self.turns.last().cloned()
    }

    fn at(&self, number: u32) -> Option<store::TurnIdentity> {
        self.turns
            .iter()
            .find(|identity| identity.number == number)
            .cloned()
    }

    fn of_record(&self, record_id: &str) -> Option<store::TurnIdentity> {
        if let Some(index) = self.aliases.get(record_id) {
            return self.turns.get(*index).cloned();
        }
        self.turns
            .iter()
            .find(|identity| identity.record_id == record_id)
            .cloned()
    }
}

/// Start one named turn through the record-id pre-turn marker.
fn start_named_turn(fs: &MemFs, session: &str, record_id: &str, number: u32) {
    store::take_pre_turn_for_turn(fs, Some(session), number, Some(record_id)).unwrap();
}

// Verifies: gh #667 - after branching at turn 2 and continuing as 3', restoring
// turn 3' uses 3''s own pre-state (not the abandoned turn 3's pre-state or its
// old turn 2 end), the notice names the branch-local turn, and an abandoned
// record id is refused by name on the active branch.
#[test]
fn a_branch_local_turn_restore_uses_that_branchs_pre_state_not_an_abandoned_checkpoint() {
    let fs = MemFs::new();
    fs.ws("a.txt", "v0\n");
    fs.ws("keep.txt", "keep\n");
    start_named_turn(&fs, "s1", "r1", 1);
    fs.ws("a.txt", "v1\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    start_named_turn(&fs, "s1", "r2", 2);
    fs.ws("a.txt", "v2\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    start_named_turn(&fs, "s1", "r3", 3);
    fs.ws("a.txt", "v3\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();

    // Branch back at turn 2 keeping the files (workspace stays at v3), then
    // continue with turn 3' (branch-local number 3, new record id r3b).
    let turns = TestTurns::new(&[("r1", 1), ("r2", 2), ("r3b", 3)]).alias("assistant-3b", "r3b");
    start_named_turn(&fs, "s1", "r3b", 3);
    fs.ws("a.txt", "v3b\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    let checkpoint = store::checkpoints(&fs, Some("s1"))
        .unwrap()
        .into_iter()
        .find(|checkpoint| checkpoint.seq == 4)
        .expect("turn 3' checkpoint");
    assert_eq!(checkpoint.turn_record_id.as_deref(), Some("r3b"));
    assert_eq!(checkpoint.turn, Some(3), "branch-local turn number");

    let out = commands::revert_to_turn_with(&fs, Some("s1"), 3, &turns).unwrap();
    assert_eq!(
        fs.ws_text("a.txt").as_deref(),
        Some("v3\n"),
        "3' pre-state is v3, not abandoned turn 3's pre v2"
    );
    assert_eq!(fs.ws_text("keep.txt").as_deref(), Some("keep\n"));
    assert!(
        out.contains("the state before turn 3") && out.contains("reverted 1 file(s)"),
        "the notice names branch-local turn 3: {out}"
    );

    // The selected row can be a non-user row: its record id resolves to the
    // containing user turn on the active branch.
    fs.ws("a.txt", "v3b\n");
    let out = commands::revert_to_record_with(&fs, Some("s1"), "assistant-3b", &turns).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("v3\n"), "{out}");
    assert!(out.contains("the state before turn 3"), "{out}");

    // An abandoned branch's record id is not on the active branch and is
    // refused without touching the workspace.
    fs.ws("a.txt", "current\n");
    let error = commands::revert_to_record_with(&fs, Some("s1"), "r3", &turns).unwrap_err();
    assert!(
        error.contains("active branch") && error.contains("r3"),
        "abandoned record is refused by name: {error}"
    );
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("current\n"));

    // A missing turn number refuses by name with the number the user asked
    // for, never a panic or a stock "no baseline".
    let error = commands::revert_to_turn_with(&fs, Some("s1"), 99, &turns).unwrap_err();
    assert!(
        error.contains("turn 99") && error.contains("active branch"),
        "{error}"
    );
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("current\n"));
}

// Verifies: gh #667 - switching A -> B -> A restores each turn's own pre-state,
// and continuing on A (branch-local turn 4) does not perturb B's turn 3.
#[test]
fn a_branch_switch_round_trip_restores_each_turns_own_pre_state() {
    let fs = MemFs::new();
    fs.ws("a.txt", "v0\n");
    for (id, number, value) in [("r1", 1, "v1\n"), ("r2", 2, "v2\n"), ("r3", 3, "v3\n")] {
        start_named_turn(&fs, "s1", id, number);
        fs.ws("a.txt", value);
        store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    }
    // Branch A -> B at turn 2 (keep files v3), then B's turn 3' changes a.
    let turns_b = TestTurns::new(&[("r1", 1), ("r2", 2), ("r3b", 3)]);
    start_named_turn(&fs, "s1", "r3b", 3);
    fs.ws("a.txt", "v3b\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    // Branch B -> A at turn 3 (keep files v3b), then continue A's turn 4.
    let turns_a = TestTurns::new(&[("r1", 1), ("r2", 2), ("r3", 3), ("r4", 4)]);
    start_named_turn(&fs, "s1", "r4", 4);
    fs.ws("a.txt", "v4\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();

    // Restore A's turn 3 -> v2, B's turn 3' -> v3, A's turn 4 -> v3b.
    let out = commands::revert_to_turn_with(&fs, Some("s1"), 3, &turns_a).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("v2\n"), "{out}");
    let out = commands::revert_to_turn_with(&fs, Some("s1"), 3, &turns_b).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("v3\n"), "{out}");
    let out = commands::revert_to_turn_with(&fs, Some("s1"), 4, &turns_a).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("v3b\n"), "{out}");
}

// Verifies: gh #676 - with >8 file-changing turns, turn 1 still restores the
// session-start baseline while an evicted later turn refuses by name naming
// retention (the last 8 turns) and leaves the workspace byte-identical.
#[test]
fn an_evicted_checkpoint_restore_refuses_by_name_naming_retention_and_leaves_the_workspace_untouched()
 {
    let fs = MemFs::new();
    fs.ws("a.txt", "v0\n");
    let total = store::MAX_CHECKPOINTS + 3;
    let mut entries: Vec<(String, u32)> = Vec::new();
    for step in 1..=total {
        let record_id = format!("r{step}");
        entries.push((record_id.clone(), step as u32));
        start_named_turn(&fs, "s1", &record_id, step as u32);
        fs.ws("a.txt", &format!("v{step}\n"));
        store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    }
    let turns_pairs: Vec<(&str, u32)> = entries
        .iter()
        .map(|(id, number)| (id.as_str(), *number))
        .collect();
    let turns = TestTurns::new(&turns_pairs);
    assert_eq!(store::retention(&fs, Some("s1")).unwrap().pruned_count, 3);

    // Turn 1 is still the session-start baseline even after its checkpoint was
    // evicted.
    let out = commands::revert_to_turn_with(&fs, Some("s1"), 1, &turns).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("v0\n"), "{out}");
    assert!(out.contains("the state before turn 1"), "{out}");

    // An evicted later turn refuses by name and leaves bytes untouched.
    fs.ws("a.txt", "keep-me\n");
    let before = fs.ws_text("a.txt");
    for target in [2u32, 3] {
        let error = commands::revert_to_turn_with(&fs, Some("s1"), target, &turns).unwrap_err();
        assert!(
            error.contains(&format!("turn {target}"))
                && error.contains("no longer retained")
                && error.contains("keeps the last 8 turns"),
            "retention refusal names the turn and limit: {error}"
        );
        assert_eq!(fs.ws_text("a.txt"), before, "workspace unchanged");
        assert!(
            !error.contains("the state before"),
            "no success copy: {error}"
        );
    }
    let error = commands::run_command_with_turns(
        &fs,
        &mut ScriptDialogs::default(),
        Some("s1"),
        "to-turn 2",
        &turns,
    )
    .unwrap_err();
    assert!(
        error.contains("turn 2") && error.contains("keeps the last 8 turns"),
        "{error}"
    );
    assert_eq!(fs.ws_text("a.txt"), before);
}

// Verifies: gh #676 - a no-change turn after the oldest retained checkpoint
// uses the nearest earlier retained checkpoint's end.
#[test]
fn a_no_change_turn_after_the_oldest_retained_checkpoint_still_uses_the_nearest_earlier_end() {
    let fs = MemFs::new();
    fs.ws("a.txt", "v0\n");
    for step in 1..=9u32 {
        let record_id = format!("r{step}");
        start_named_turn(&fs, "s1", &record_id, step);
        fs.ws("a.txt", &format!("v{step}\n"));
        store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    }
    assert_eq!(store::retention(&fs, Some("s1")).unwrap().pruned_count, 1);
    // Turn 10 changes nothing: no checkpoint is recorded.
    start_named_turn(&fs, "s1", "r10", 10);
    assert_eq!(
        store::take_post_turn(&fs, Some("s1"), "ok").unwrap(),
        store::PostTurn::Unchanged
    );
    // A later user edit is not part of turn 10's pre-state; restoring before
    // turn 10 must land on turn 9's end (v9), not v0 or the dirty edit.
    fs.ws("a.txt", "dirty later edit\n");
    let turns = TestTurns::new(&[
        ("r1", 1),
        ("r2", 2),
        ("r3", 3),
        ("r4", 4),
        ("r5", 5),
        ("r6", 6),
        ("r7", 7),
        ("r8", 8),
        ("r9", 9),
        ("r10", 10),
    ]);
    let out = commands::revert_to_turn_with(&fs, Some("s1"), 10, &turns).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("v9\n"), "{out}");
    assert!(out.contains("the state before turn 10"), "{out}");
}

// Verifies: gh #676 - restoring turn 1 always uses the session-start baseline,
// including after retention has evicted its checkpoint.
#[test]
fn a_first_turn_restore_still_uses_the_session_start_baseline() {
    let fs = MemFs::new();
    fs.ws("a.txt", "start\n");
    let total = store::MAX_CHECKPOINTS + 2;
    let mut entries: Vec<(String, u32)> = Vec::new();
    for step in 1..=total {
        let record_id = format!("r{step}");
        entries.push((record_id.clone(), step as u32));
        start_named_turn(&fs, "s1", &record_id, step as u32);
        fs.ws("a.txt", &format!("step-{step}\n"));
        store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    }
    let pairs: Vec<(&str, u32)> = entries
        .iter()
        .map(|(id, number)| (id.as_str(), *number))
        .collect();
    let turns = TestTurns::new(&pairs);
    let out = commands::revert_to_turn_with(&fs, Some("s1"), 1, &turns).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("start\n"), "{out}");
    assert!(out.contains("the state before turn 1"), "{out}");
}

// Verifies: gh #667/#676 - legacy checkpoints without a turn record id still
// read and restore by seq/turn, old checkpoint files remain valid, and reading
// or restoring leaves no orphaned checkpoint files behind.
#[test]
fn legacy_checkpoints_without_a_turn_record_id_restore_by_seq_and_turn() {
    let fs = MemFs::new();
    fs.ws("a.txt", "old0\n");
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    fs.ws("a.txt", "old1\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();
    store::take_pre_turn(&fs, Some("s1")).unwrap();
    fs.ws("a.txt", "old2\n");
    store::take_post_turn(&fs, Some("s1"), "ok").unwrap();

    let before: Vec<String> = fs
        .private_files()
        .into_iter()
        .filter(|path| path.contains("/ckpt/"))
        .collect();
    assert_eq!(before.len(), 2);
    let first_path = before
        .iter()
        .find(|path| path.ends_with("0001.json"))
        .expect("first checkpoint file");
    let raw = fs.read("private", first_path).unwrap().unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    value.as_object_mut().unwrap().remove("turn_record_id");
    value.as_object_mut().unwrap().remove("turn");
    let stripped = serde_json::to_vec(&value).unwrap();
    fs.write("private", first_path, &stripped).unwrap();
    let parsed = store::checkpoints(&fs, Some("s1")).unwrap();
    assert_eq!(parsed[0].turn_record_id, None);
    assert_eq!(parsed[0].turn, None);
    assert_eq!(parsed[0].turn_number(), 1, "legacy seq fallback");

    let out =
        commands::run_command(&fs, &mut ScriptDialogs::default(), Some("s1"), "to-turn 1").unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("old0\n"), "{out}");
    assert!(out.contains("the state before turn 1"), "{out}");

    let out =
        commands::run_command(&fs, &mut ScriptDialogs::default(), Some("s1"), "to-turn 2").unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("old1\n"), "{out}");
    assert!(out.contains("the state before turn 2"), "{out}");

    let after: Vec<String> = fs
        .private_files()
        .into_iter()
        .filter(|path| path.contains("/ckpt/"))
        .collect();
    assert_eq!(
        before, after,
        "legacy checkpoint files remain, none orphaned"
    );
}
