//! Regression guards for gh #728: `/revert latest` undoes exactly one turn, or
//! refuses and says why, and every restore can be undone once.
//!
//! The shipped defects: a refused or skipped pre-turn snapshot left an older
//! `pre` marker that the next end-of-turn paired with (so one `/revert latest`
//! undid several turns), and the restore compared snapshots rather than the
//! files as they were now (so a hand edit after the turn was silently
//! discarded, and a file the turn created that the user then filled in was
//! deleted).
//!
//! Verifies: gh #728.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

#[path = "../../extensions/revert/tests/common/mod.rs"]
mod common;

use common::{MemFs, ScriptDialogs};
use revert::commands::{self, Answer, Pick};
use revert::store::{self, RevertFs, Stat};

fn take_pre(fs: &dyn RevertFs, turn: u32, record_id: &str) {
    store::take_pre_turn_for_turn(fs, Some("s1"), turn, Some(record_id)).unwrap();
}

fn take_post(fs: &dyn RevertFs) -> store::PostTurn {
    store::take_post_turn(fs, Some("s1"), "ok").unwrap()
}

/// A wrapper over `MemFs` whose workspace paths resolve without regard to
/// case, keeping the stored spelling of an existing path.
struct CaseInsensitiveFs {
    inner: MemFs,
}

impl CaseInsensitiveFs {
    fn new() -> Self {
        Self {
            inner: MemFs::new(),
        }
    }

    fn resolved(&self, path: &str) -> Result<Option<String>, String> {
        let path = path.trim_start_matches("./");
        if path.is_empty() || path == "." {
            return Ok(Some(String::new()));
        }
        let mut current = String::new();
        for segment in path.split('/') {
            if segment.is_empty() {
                continue;
            }
            let dir = if current.is_empty() {
                "."
            } else {
                current.as_str()
            };
            let listed = self.inner.list("workspace", dir)?;
            let Some(found) = listed
                .iter()
                .find(|name| name.eq_ignore_ascii_case(segment))
            else {
                return Ok(None);
            };
            if !current.is_empty() {
                current.push('/');
            }
            current.push_str(found);
        }
        Ok(Some(current))
    }

    fn write_path(&self, path: &str) -> Result<String, String> {
        let path = path.trim_start_matches("./");
        if let Some(found) = self.resolved(path)? {
            return Ok(found);
        }
        match path.rsplit_once('/') {
            Some((dir, base)) => {
                let parent = self.resolved(dir)?.unwrap_or_else(|| dir.to_string());
                Ok(if parent.is_empty() {
                    base.to_string()
                } else {
                    format!("{parent}/{base}")
                })
            }
            None => Ok(path.to_string()),
        }
    }
}

impl RevertFs for CaseInsensitiveFs {
    fn read(&self, scope: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
        if scope != "workspace" {
            return self.inner.read(scope, path);
        }
        match self.resolved(path)? {
            Some(found) => self.inner.read(scope, &found),
            None => Ok(None),
        }
    }

    fn write(&self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), String> {
        if scope != "workspace" {
            return self.inner.write(scope, path, bytes);
        }
        let found = self.write_path(path)?;
        self.inner.write(scope, &found, bytes)
    }

    fn delete(&self, scope: &str, path: &str) -> Result<(), String> {
        if scope != "workspace" {
            return self.inner.delete(scope, path);
        }
        match self.resolved(path)? {
            Some(found) => self.inner.delete(scope, &found),
            None => Ok(()),
        }
    }

    fn list(&self, scope: &str, path: &str) -> Result<Vec<String>, String> {
        if scope != "workspace" {
            return self.inner.list(scope, path);
        }
        let found = self.resolved(path)?.unwrap_or_else(|| path.to_string());
        let target = if found.is_empty() {
            "."
        } else {
            found.as_str()
        };
        self.inner.list(scope, target)
    }

    fn stat(&self, scope: &str, path: &str) -> Result<Option<Stat>, String> {
        if scope != "workspace" {
            return self.inner.stat(scope, path);
        }
        match self.resolved(path)? {
            Some(found) => self.inner.stat(scope, &found),
            None => Ok(None),
        }
    }
}

// Verifies: gh #728 (case 1) - a pre-turn snapshot refused because the
// workspace crossed the file cap is recorded as refused, so the next
// `/revert latest` says there is no checkpoint and changes nothing instead of
// reusing an earlier turn's baseline.
#[test]
fn a_refused_snapshot_never_reuses_an_earlier_baseline() {
    let fs = MemFs::new();
    fs.ws("a.txt", "one\n");
    take_pre(&fs, 1, "r1");
    fs.ws("a.txt", "two\n");
    assert!(matches!(
        take_post(&fs),
        store::PostTurn::Recorded { seq: 1 }
    ));

    for index in 0..2001 {
        fs.ws(&format!("pad/f{index:04}.txt"), "x");
    }
    let error = store::take_pre_turn_for_turn(&fs, Some("s1"), 2, Some("r2")).unwrap_err();
    assert!(
        error.contains("more than 2000 files"),
        "the snapshot was refused for the cap: {error}"
    );
    fs.ws("b.txt", "b\n");
    for index in 0..2001 {
        fs.remove_ws(&format!("pad/f{index:04}.txt"));
    }
    assert!(
        matches!(take_post(&fs), store::PostTurn::Refused { .. }),
        "the turn without a snapshot is recorded as refused"
    );

    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(
        error.contains("has no checkpoint") && error.contains("more than 2000 files"),
        "latest refuses and names the cause: {error}"
    );
    assert_eq!(
        fs.ws_text("a.txt").as_deref(),
        Some("two\n"),
        "turn 1's file is not rolled back"
    );
    assert_eq!(
        fs.ws_text("b.txt").as_deref(),
        Some("b\n"),
        "turn 2's file is not rolled back"
    );
    let out = commands::revert_to_turn(&fs, Some("s1"), 1).unwrap();
    assert_eq!(
        fs.ws_text("a.txt").as_deref(),
        Some("one\n"),
        "to-turn 1 still works: {out}"
    );
}

// Verifies: gh #728 (brief's named row) - after a refused snapshot,
// `/revert latest` undoes nothing at all (never several turns).
#[test]
fn revert_latest_never_undoes_more_than_one_turn_when_a_snapshot_was_skipped() {
    let fs = MemFs::new();
    fs.ws("a.txt", "one\n");
    take_pre(&fs, 1, "r1");
    fs.ws("a.txt", "two\n");
    take_post(&fs);
    for index in 0..2001 {
        fs.ws(&format!("pad/f{index:04}.txt"), "x");
    }
    let _ = store::take_pre_turn_for_turn(&fs, Some("s1"), 2, Some("r2"));
    fs.ws("b.txt", "b\n");
    for index in 0..2001 {
        fs.remove_ws(&format!("pad/f{index:04}.txt"));
    }
    take_post(&fs);
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(error.contains("has no checkpoint"), "{error}");
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("two\n"));
    assert_eq!(fs.ws_text("b.txt").as_deref(), Some("b\n"));
}

// Verifies: gh #728 (case 1) - a turn whose pre-turn hook never ran is not
// paired with the previous turn's pre marker; it records a refused checkpoint.
#[test]
fn a_turn_without_a_start_hook_is_not_paired_with_an_older_one() {
    let fs = MemFs::new();
    fs.ws("a.txt", "one\n");
    take_pre(&fs, 1, "r1");
    fs.ws("a.txt", "two\n");
    take_post(&fs);

    // Only the end-of-turn hook runs for turn 2.
    fs.ws("a.txt", "three\n");
    let outcome = take_post(&fs);
    assert!(
        matches!(outcome, store::PostTurn::Refused { .. }),
        "no pre snapshot: the turn records a refusal: {outcome:?}"
    );
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(error.contains("has no checkpoint"), "{error}");
    assert_eq!(
        fs.ws_text("a.txt").as_deref(),
        Some("three\n"),
        "nothing was reverted"
    );
}

// Verifies: gh #728 (case 1) - an interrupted turn (pre hook ran, no
// end-of-turn hook) is not skipped over by `/revert latest`.
#[test]
fn an_interrupted_turn_is_not_skipped_over() {
    let fs = MemFs::new();
    fs.ws("a.txt", "one\n");
    take_pre(&fs, 1, "r1");
    fs.ws("a.txt", "two\n");
    take_post(&fs);
    take_pre(&fs, 2, "r2");
    fs.ws("a.txt", "three\n");
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(error.contains("has no checkpoint"), "{error}");
    assert!(
        error.contains("still running, or it was interrupted"),
        "the refusal names the interrupted state: {error}"
    );
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("three\n"));
}

/// One turn changes `a.txt`, `other.txt` and `a.bin`; then the user makes the
/// given change to `a.txt` (or `a.bin`). Returns the workspace at that point.
fn conflicting_turn(mutate: impl FnOnce(&MemFs)) -> MemFs {
    let fs = MemFs::new();
    fs.ws("a.txt", "old\n");
    fs.ws("other.txt", "other-old\n");
    fs.ws_bytes("a.bin", &[0, 1, 2]);
    take_pre(&fs, 1, "r1");
    fs.ws("a.txt", "turn\n");
    fs.ws("other.txt", "other-turn\n");
    fs.ws_bytes("a.bin", &[0, 9, 2]);
    take_post(&fs);
    mutate(&fs);
    fs
}

// Verifies: gh #728 (case 2) - `/revert latest` stops and lists every conflict
// row (edited text/binary, deleted, created again, user-filled created file,
// too large, folder) and changes no byte, including a second file the turn
// changed but the user did not touch.
#[test]
fn reverting_refuses_to_drop_later_edits_to_the_same_file() {
    // Edited text file.
    let fs = conflicting_turn(|fs| fs.ws("a.txt", "user\n"));
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(
        error.contains("a.txt") && error.contains("(edited)"),
        "edited text: {error}"
    );
    assert!(error.contains("after the latest turn"), "{error}");
    assert!(
        error.contains("/revert latest --force replaces them"),
        "{error}"
    );
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("user\n"));
    assert_eq!(
        fs.ws_text("other.txt").as_deref(),
        Some("other-turn\n"),
        "all-or-nothing: the untouched turn file keeps its turn state"
    );

    // Edited binary file.
    let fs = conflicting_turn(|fs| fs.ws_bytes("a.bin", &[9, 9, 9]));
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(
        error.contains("a.bin") && error.contains("(edited)"),
        "edited binary: {error}"
    );
    assert!(
        fs.read("workspace", "a.bin").unwrap().as_deref() == Some(&[9, 9, 9][..]),
        "the binary edit is preserved"
    );
    assert_eq!(fs.ws_text("other.txt").as_deref(), Some("other-turn\n"));

    // Deleted or moved by the user.
    let fs = conflicting_turn(|fs| fs.remove_ws("a.txt"));
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(
        error.contains("a.txt") && error.contains("(deleted or moved)"),
        "deleted: {error}"
    );
    assert!(!fs.ws_exists("a.txt"));
    assert_eq!(fs.ws_text("other.txt").as_deref(), Some("other-turn\n"));

    // A file the turn created and the user then filled in.
    let fs = MemFs::new();
    fs.ws("other.txt", "other-old\n");
    take_pre(&fs, 1, "r1");
    fs.ws("created.txt", "turn\n");
    fs.ws("other.txt", "other-turn\n");
    take_post(&fs);
    fs.ws("created.txt", "user filled\n");
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(
        error.contains("created.txt") && error.contains("(edited)"),
        "user-filled created file: {error}"
    );
    assert_eq!(fs.ws_text("created.txt").as_deref(), Some("user filled\n"));
    assert_eq!(fs.ws_text("other.txt").as_deref(), Some("other-turn\n"));

    // A file the turn deleted that the user created again.
    let fs = MemFs::new();
    fs.ws("gone.txt", "gone\n");
    fs.ws("other.txt", "other-old\n");
    take_pre(&fs, 1, "r1");
    fs.remove_ws("gone.txt");
    fs.ws("other.txt", "other-turn\n");
    take_post(&fs);
    fs.ws("gone.txt", "created again\n");
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(
        error.contains("gone.txt") && error.contains("(created again)"),
        "created again: {error}"
    );
    assert_eq!(fs.ws_text("gone.txt").as_deref(), Some("created again\n"));

    // Too large to compare.
    let fs = conflicting_turn(|fs| {
        fs.ws_bytes("a.txt", &vec![b'x'; (store::MAX_FILE_BYTES as usize) + 1]);
    });
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(
        error.contains("a.txt") && error.contains("(too large to compare)"),
        "too large: {error}"
    );
    assert_eq!(fs.ws_text("other.txt").as_deref(), Some("other-turn\n"));

    // A folder where the file was.
    let fs = conflicting_turn(|fs| {
        fs.remove_ws("a.txt");
        fs.dir_ws("a.txt");
    });
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(
        error.contains("a.txt") && error.contains("(is a folder now)"),
        "folder: {error}"
    );
    assert_eq!(fs.ws_text("other.txt").as_deref(), Some("other-turn\n"));
}

// Verifies: gh #728 (brief's named row) - `/revert latest` refuses to discard
// a hand edit after the turn, including a file the turn created that the user
// then filled in, and changes nothing.
#[test]
fn revert_latest_refuses_to_discard_hand_edits_after_the_turn() {
    let fs = MemFs::new();
    fs.ws("a.txt", "old\n");
    take_pre(&fs, 1, "r1");
    fs.ws("a.txt", "turn\n");
    fs.ws("created.txt", "turn-created\n");
    take_post(&fs);
    fs.ws("a.txt", "hand edit\n");
    fs.ws("created.txt", "hand filled\n");
    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(
        error.contains("a.txt") && error.contains("created.txt") && error.contains("(edited)"),
        "both hand-edited files are listed: {error}"
    );
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("hand edit\n"));
    assert_eq!(fs.ws_text("created.txt").as_deref(), Some("hand filled\n"));
}

// Verifies: gh #728 - a later hand edit to a file the turn did not touch is
// left alone without asking, while the turn's own files are restored.
#[test]
fn a_later_edit_to_another_file_is_left_alone() {
    let fs = MemFs::new();
    fs.ws("a.txt", "old\n");
    fs.ws("notes.md", "notes\n");
    take_pre(&fs, 1, "r1");
    fs.ws("a.txt", "turn\n");
    take_post(&fs);
    fs.ws("notes.md", "user notes\n");
    let out = commands::revert_latest(&fs, Some("s1")).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("old\n"), "{out}");
    assert_eq!(
        fs.ws_text("notes.md").as_deref(),
        Some("user notes\n"),
        "the untouched file's edit stays"
    );
}

// Verifies: gh #728 - `--force` restores over hand edits (text and binary),
// `undo` brings the edits back, and a second `undo` redoes the revert.
#[test]
fn a_forced_revert_can_be_undone_and_redone() {
    let fs = MemFs::new();
    fs.ws("a.txt", "old\n");
    fs.ws_bytes("bin.dat", &[0, 1, 2]);
    take_pre(&fs, 1, "r1");
    fs.ws("a.txt", "turn\n");
    fs.ws_bytes("bin.dat", &[0, 9, 2]);
    take_post(&fs);
    fs.ws("a.txt", "user\n");
    fs.ws_bytes("bin.dat", &[7, 7, 7]);

    let error = commands::revert_latest(&fs, Some("s1")).unwrap_err();
    assert!(error.contains("--force"), "{error}");
    let out = commands::run_command_with_turns(
        &fs,
        &mut ScriptDialogs::default(),
        Some("s1"),
        "latest --force",
        &store::LegacyTurns,
    )
    .unwrap();
    assert!(
        out.contains("reverted 2 file(s)") && out.contains("/revert undo"),
        "{out}"
    );
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("old\n"));
    assert_eq!(
        fs.read("workspace", "bin.dat").unwrap().as_deref(),
        Some(&[0, 1, 2][..])
    );

    let out = commands::run_command_with_turns(
        &fs,
        &mut ScriptDialogs::default(),
        Some("s1"),
        "undo",
        &store::LegacyTurns,
    )
    .unwrap();
    assert!(
        out.contains("brought back 2 file(s) from before the last revert"),
        "{out}"
    );
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("user\n"));
    assert_eq!(
        fs.read("workspace", "bin.dat").unwrap().as_deref(),
        Some(&[7, 7, 7][..]),
        "the binary hand edit came back"
    );

    let out = commands::run_command_with_turns(
        &fs,
        &mut ScriptDialogs::default(),
        Some("s1"),
        "undo",
        &store::LegacyTurns,
    )
    .unwrap();
    assert!(
        out.contains("brought back 2 file(s) from before the last revert"),
        "{out}"
    );
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("old\n"));
    assert_eq!(
        fs.read("workspace", "bin.dat").unwrap().as_deref(),
        Some(&[0, 1, 2][..]),
        "the second undo redoes the revert"
    );
}

// Verifies: gh #728 - each of the five restore kinds (latest, start, to-turn,
// to-turn-record, the file picker) writes an undo record, and `/revert undo`
// brings the workspace back to before that restore.
#[test]
fn every_kind_of_restore_can_be_undone() {
    type Run = Box<dyn Fn(&MemFs) -> String>;
    let cases: Vec<(&str, Run)> = vec![
        (
            "latest",
            Box::new(|fs: &MemFs| {
                commands::run_command_with_turns(
                    fs,
                    &mut ScriptDialogs::default(),
                    Some("s1"),
                    "latest",
                    &store::LegacyTurns,
                )
                .unwrap()
            }),
        ),
        (
            "start",
            Box::new(|fs: &MemFs| {
                commands::run_command_with_turns(
                    fs,
                    &mut ScriptDialogs::default(),
                    Some("s1"),
                    "start",
                    &store::LegacyTurns,
                )
                .unwrap()
            }),
        ),
        (
            "to-turn 1",
            Box::new(|fs: &MemFs| {
                commands::run_command_with_turns(
                    fs,
                    &mut ScriptDialogs::default(),
                    Some("s1"),
                    "to-turn 1",
                    &store::LegacyTurns,
                )
                .unwrap()
            }),
        ),
        (
            "to-turn-record r1",
            Box::new(|fs: &MemFs| {
                commands::run_command_with_turns(
                    fs,
                    &mut ScriptDialogs::default(),
                    Some("s1"),
                    "to-turn-record r1",
                    &store::LegacyTurns,
                )
                .unwrap()
            }),
        ),
        (
            "picker",
            Box::new(|fs: &MemFs| {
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
                commands::run_command_with_turns(
                    fs,
                    &mut dialogs,
                    Some("s1"),
                    "",
                    &store::LegacyTurns,
                )
                .unwrap()
            }),
        ),
    ];
    for (name, restore) in cases {
        let fs = MemFs::new();
        fs.ws("a.txt", "old\n");
        take_pre(&fs, 1, "r1");
        fs.ws("a.txt", "turn\n");
        take_post(&fs);
        let out = restore(&fs);
        assert!(out.contains("reverted 1 file(s)"), "{name} restored: {out}");
        assert_eq!(fs.ws_text("a.txt").as_deref(), Some("old\n"), "{name}");
        let undo = commands::run_command_with_turns(
            &fs,
            &mut ScriptDialogs::default(),
            Some("s1"),
            "undo",
            &store::LegacyTurns,
        )
        .unwrap_or_else(|err| panic!("{name}: undo failed: {err}"));
        assert!(
            undo.contains("brought back 1 file(s) from before the last revert"),
            "{name}: {undo}"
        );
        assert_eq!(
            fs.ws_text("a.txt").as_deref(),
            Some("turn\n"),
            "{name}: undo returns the workspace to before the restore"
        );
    }
}

// Verifies: gh #728 - `/revert undo` refuses to drop edits made after the
// revert, naming the "since the last revert" check and the --force flag.
#[test]
fn undo_refuses_to_drop_edits_made_since_the_revert() {
    let fs = MemFs::new();
    fs.ws("a.txt", "old\n");
    take_pre(&fs, 1, "r1");
    fs.ws("a.txt", "turn\n");
    take_post(&fs);
    commands::revert_latest(&fs, Some("s1")).unwrap();
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("old\n"));
    fs.ws("a.txt", "after the revert\n");
    let error = commands::revert_undo(&fs, Some("s1"), false).unwrap_err();
    assert!(
        error.contains("since the last revert") && error.contains("/revert undo --force"),
        "{error}"
    );
    assert_eq!(fs.ws_text("a.txt").as_deref(), Some("after the revert\n"));
}

// Verifies: gh #728 - a case-only rename on a case-insensitive file system is
// reverted by restoring the old spelling and its bytes.
#[test]
fn a_case_only_rename_is_reverted_on_a_case_insensitive_file_system() {
    let fs = CaseInsensitiveFs::new();
    fs.inner.ws("readme.md", "old\n");
    take_pre(&fs, 1, "r1");
    fs.inner.remove_ws("readme.md");
    fs.inner.ws("README.md", "old\n");
    take_post(&fs);

    commands::revert_latest(&fs, Some("s1")).expect("the case-only rename is reverted");
    assert_eq!(
        fs.inner.list("workspace", ".").expect("list"),
        vec!["readme.md".to_string()],
        "the old spelling is back and no second file remains"
    );
    assert_eq!(fs.inner.ws_text("readme.md").as_deref(), Some("old\n"));
}

// Verifies: gh #728 - a case-only rename with changed content on a
// case-insensitive file system is reverted without a false conflict.
#[test]
fn a_case_only_rename_with_changed_content_is_reverted_on_a_case_insensitive_file_system() {
    let fs = CaseInsensitiveFs::new();
    fs.inner.ws("readme.md", "old\n");
    take_pre(&fs, 1, "r1");
    fs.inner.remove_ws("readme.md");
    fs.inner.ws("README.md", "new\n");
    take_post(&fs);

    commands::revert_latest(&fs, Some("s1")).expect("the rename with new content is reverted");
    assert_eq!(
        fs.inner.list("workspace", ".").expect("list"),
        vec!["readme.md".to_string()]
    );
    assert_eq!(fs.inner.ws_text("readme.md").as_deref(), Some("old\n"));
}

// Verifies: gh #728 - on a case-respecting file system both names can exist
// and the pair is not treated as one file.
#[test]
fn both_case_names_on_a_case_respecting_file_system_are_kept_apart() {
    let fs = MemFs::new();
    fs.ws("readme.md", "old\n");
    take_pre(&fs, 1, "r1");
    fs.ws("readme.md", "new\n");
    fs.ws("README.md", "other\n");
    take_post(&fs);
    let mut before = fs.list("workspace", ".").expect("list");
    before.sort();
    assert_eq!(
        before,
        vec!["README.md".to_string(), "readme.md".to_string()],
        "both names exist before the revert"
    );

    commands::revert_latest(&fs, Some("s1")).expect("the turn is reverted");
    assert_eq!(
        fs.list("workspace", ".").expect("list"),
        vec!["readme.md".to_string()],
        "the file the turn created is removed"
    );
    assert_eq!(fs.ws_text("readme.md").as_deref(), Some("old\n"));
}
