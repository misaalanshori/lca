//! Atomic multi-file `*** Begin Patch` envelopes (gh #223): one tool call
//! adds, updates and deletes files, validates every hunk before touching
//! the disk, and produces the `A`/`M`/`D` summary.
//!
//! Verifies: gh #223 acceptance criteria 1-4 (parse/apply all three
//! operations, all-or-nothing on validation failure, clear summaries,
//! workspace-scoped paths), the envelope grammar's refusals, and the
//! honest mid-commit rollback limit.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::HashMap;
use std::sync::Mutex;

use patch::{
    PatchFs, manifest_grants, parse_envelope, parse_patch_args, patch_tool_spec, run_patch,
};

#[derive(Default)]
struct MemState {
    files: HashMap<String, Vec<u8>>,
    reads: usize,
    writes: usize,
    deletes: usize,
    fail_write: Option<String>,
    fail_delete: Option<String>,
}

/// An in-memory workspace: exact bytes, call counts, and one injected
/// mid-commit failure so the rollback path is observable.
struct MemFs {
    state: Mutex<MemState>,
}

impl MemFs {
    fn new() -> MemFs {
        MemFs {
            state: Mutex::new(MemState::default()),
        }
    }

    fn with(files: &[(&str, &str)]) -> MemFs {
        let fs = MemFs::new();
        {
            let mut state = fs.state.lock().unwrap();
            for (path, body) in files {
                state
                    .files
                    .insert((*path).to_string(), body.as_bytes().to_vec());
            }
        }
        fs
    }

    fn text(&self, path: &str) -> Option<String> {
        let state = self.state.lock().unwrap();
        state
            .files
            .get(path)
            .map(|bytes| String::from_utf8(bytes.clone()).unwrap())
    }

    fn exists(&self, path: &str) -> bool {
        self.state.lock().unwrap().files.contains_key(path)
    }

    fn fail_write(&self, path: &str) {
        self.state.lock().unwrap().fail_write = Some(path.to_string());
    }

    fn fail_delete(&self, path: &str) {
        self.state.lock().unwrap().fail_delete = Some(path.to_string());
    }

    fn counts(&self) -> (usize, usize, usize) {
        let state = self.state.lock().unwrap();
        (state.reads, state.writes, state.deletes)
    }
}

impl PatchFs for MemFs {
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
        let mut state = self.state.lock().unwrap();
        state.reads += 1;
        Ok(state.files.get(path).cloned())
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.writes += 1;
        if state.fail_write.as_deref() == Some(path) {
            return Err("simulated disk full".to_string());
        }
        state.files.insert(path.to_string(), bytes.to_vec());
        Ok(())
    }

    fn delete(&self, path: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.deletes += 1;
        if state.fail_delete.as_deref() == Some(path) {
            return Err("simulated permission refusal".to_string());
        }
        state.files.remove(path);
        Ok(())
    }
}

const ENVELOPE: &str = "*** Begin Patch\n\
*** Add File: crates/lca-core/src/helper.rs\n\
+pub fn helper() {}\n\
\n\
*** Update File: crates/lca-core/src/lib.rs\n\
@@ pub mod turn;\n\
+pub mod helper;\n\
\n\
*** Delete File: crates/lca-core/src/deprecated.rs\n\
*** End Patch";

// Verifies: gh #223 acceptance criteria 1 and 3 - one envelope adds,
// updates, and deletes together; the files hold the exact expected
// contents and the summary names every path with its letter.
#[test]
fn a_patch_envelope_applies_add_update_and_delete_together() {
    let fs = MemFs::with(&[
        (
            "crates/lca-core/src/lib.rs",
            "pub mod turn;\npub mod session;\n",
        ),
        ("crates/lca-core/src/deprecated.rs", "old\n"),
    ]);

    let summary = run_patch(&fs, ENVELOPE).expect("the envelope applies");

    assert_eq!(
        summary,
        "A crates/lca-core/src/helper.rs\n\
         M crates/lca-core/src/lib.rs\n\
         D crates/lca-core/src/deprecated.rs"
    );
    assert_eq!(
        fs.text("crates/lca-core/src/helper.rs").unwrap(),
        "pub fn helper() {}\n"
    );
    assert_eq!(
        fs.text("crates/lca-core/src/lib.rs").unwrap(),
        "pub mod turn;\npub mod helper;\npub mod session;\n"
    );
    assert!(!fs.exists("crates/lca-core/src/deprecated.rs"));
}

// Verifies: gh #223 acceptance criterion 2 - every operation is validated
// before any file is written. A valid Add and Delete beside one bad hunk
// leave every file exactly as it was, and the error names the file and hunk.
#[test]
fn a_failing_hunk_leaves_every_file_untouched() {
    let fs = MemFs::with(&[("keep.txt", "alpha\nbeta\n"), ("old.txt", "delete me\n")]);
    let envelope = concat!(
        "*** Begin Patch\n",
        "*** Add File: new.txt\n",
        "+added\n",
        "*** Update File: keep.txt\n",
        "@@\n",
        " alpha\n",
        "-gamma\n",
        "+delta\n",
        "*** Delete File: old.txt\n",
        "*** End Patch"
    );

    let err = run_patch(&fs, envelope).expect_err("the bad hunk refuses");

    assert!(err.contains("Update File keep.txt"), "{err}");
    assert!(err.contains("hunk 1"), "the error names the hunk: {err}");
    assert_eq!(fs.text("keep.txt").unwrap(), "alpha\nbeta\n");
    assert_eq!(fs.text("old.txt").unwrap(), "delete me\n");
    assert!(!fs.exists("new.txt"), "the valid Add was not written");
    assert_eq!(
        fs.counts(),
        (2, 0, 0),
        "the Add and Update reads happened, and no write or delete"
    );
}

// Verifies: gh #223 acceptance criterion 2 and 4 - absolute paths, parent
// traversal, drive-letter paths and NUL bytes are refused during parsing,
// before any read or write reaches the filesystem.
#[test]
fn a_patch_path_escaping_the_workspace_is_refused_before_any_write() {
    for (bad, needle) in [
        ("/etc/passwd", "absolute"),
        ("C:\\Windows\\system.ini", "absolute"),
        ("../outside.txt", "`..`"),
        ("a/../../b.txt", "`..`"),
        ("bad\0name.txt", "NUL"),
    ] {
        let fs = MemFs::new();
        let envelope = format!("*** Begin Patch\n*** Add File: {bad}\n+x\n*** End Patch");
        let err = run_patch(&fs, &envelope).expect_err("the escaping path refuses");
        assert!(err.contains(needle), "{bad}: {err}");
        assert_eq!(fs.counts(), (0, 0, 0), "{bad}: no filesystem call happened");
    }
}

// Verifies: gh #223 acceptance criterion 2 - the envelope markers,
// unknown directives, unsupported Move to, existing-path Add and
// missing-path Delete each refuse by name rather than being ignored.
#[test]
fn a_patch_envelope_outside_the_markers_is_refused_by_name() {
    let fs = MemFs::with(&[("existing.txt", "here\n")]);

    let missing_begin = "*** Add File: a.txt\n+one\n*** End Patch";
    let err = run_patch(&fs, missing_begin).expect_err("no Begin");
    assert!(err.contains("*** Begin Patch"), "{err}");

    let missing_end = "*** Begin Patch\n*** Add File: a.txt\n+one\n";
    let err = run_patch(&fs, missing_end).expect_err("no End");
    assert!(err.contains("*** End Patch"), "{err}");

    let unknown = "*** Begin Patch\n*** Frobnicate: a.txt\n*** End Patch";
    let err = run_patch(&fs, unknown).expect_err("unknown directive");
    assert!(err.contains("unknown patch directive"), "{err}");
    assert!(err.contains("Frobnicate"), "names what was written: {err}");

    let move_to =
        "*** Begin Patch\n*** Update File: existing.txt\n*** Move to: renamed.txt\n*** End Patch";
    let err = run_patch(&fs, move_to).expect_err("Move to refuses by name");
    assert!(err.contains("*** Move to:"), "{err}");
    assert!(err.contains("not supported"), "{err}");

    let existing_add = "*** Begin Patch\n*** Add File: existing.txt\n+overwrite\n*** End Patch";
    let err = run_patch(&fs, existing_add).expect_err("existing Add refuses");
    assert!(err.contains("Add File existing.txt"), "{err}");
    assert!(err.contains("already exists"), "{err}");

    let missing_delete = "*** Begin Patch\n*** Delete File: missing.txt\n*** End Patch";
    let err = run_patch(&fs, missing_delete).expect_err("missing Delete refuses");
    assert!(err.contains("Delete File missing.txt"), "{err}");
    assert!(err.contains("does not exist"), "{err}");

    assert_eq!(
        fs.text("existing.txt").unwrap(),
        "here\n",
        "every refusal left the seeded file untouched"
    );
    assert_eq!(fs.counts().1, 0, "no refusal wrote anything");
}

// Verifies: an Update of a path that does not exist refuses by name
// instead of creating it from a hunk.
#[test]
fn an_update_on_a_missing_file_refuses_by_name() {
    let fs = MemFs::new();
    let envelope = "*** Begin Patch\n*** Update File: nope.txt\n@@\n-old\n+new\n*** End Patch";
    let err = run_patch(&fs, envelope).expect_err("missing Update refuses");
    assert!(err.contains("Update File nope.txt"), "{err}");
    assert!(err.contains("does not exist"), "{err}");
    assert_eq!(fs.counts(), (1, 0, 0));
}

// Verifies: multiple hunks in one Update apply in order, each exact-match
// hunk finds its context, and a `@@ <line>` anchor inserts after that line
// (the `@@ pub mod turn;` shape from the issue).
#[test]
fn multiple_update_hunks_apply_in_order_with_anchors() {
    let fs = MemFs::with(&[(
        "src/lib.rs",
        "pub mod a;\npub mod b;\nfn one() {}\n// marker\nfn two() {}\n",
    )]);
    let envelope = concat!(
        "*** Begin Patch\n",
        "*** Update File: src/lib.rs\n",
        "@@ pub mod a;\n",
        "+pub mod inserted;\n",
        "@@\n",
        " fn one() {}\n",
        "-// marker\n",
        "+// changed marker\n",
        "@@ fn two() {}\n",
        "+// after two\n",
        "*** End Patch"
    );

    let summary = run_patch(&fs, envelope).expect("both hunks apply");

    assert_eq!(summary, "M src/lib.rs");
    assert_eq!(
        fs.text("src/lib.rs").unwrap(),
        "pub mod a;\npub mod inserted;\npub mod b;\nfn one() {}\n// changed marker\nfn two() {}\n// after two\n"
    );
}

// Verifies: a pure insertion with no `@@` anchor and no context has no
// location, so it refuses by name rather than guessing the top of the file.
#[test]
fn a_pure_insertion_without_an_anchor_is_refused_by_name() {
    let fs = MemFs::with(&[("a.txt", "one\n")]);
    let envelope = "*** Begin Patch\n*** Update File: a.txt\n+two\n*** End Patch";
    let err = run_patch(&fs, envelope).expect_err("no location");
    assert!(err.contains("hunk 1"), "{err}");
    assert!(err.contains("@@ <anchor>"), "{err}");
    assert_eq!(fs.text("a.txt").unwrap(), "one\n");
}

// Verifies: CRLF files keep CRLF for inserted lines, a UTF-8 BOM survives,
// and an unterminated final line stays unterminated while internal lines
// keep their own newlines.
#[test]
fn crlf_bom_and_unterminated_last_line_survive() {
    let fs = MemFs::new();
    {
        let mut state = fs.state.lock().unwrap();
        state
            .files
            .insert("crlf.txt".to_string(), b"\xef\xbb\xbfa\r\nb\r\n".to_vec());
        state
            .files
            .insert("no-newline.txt".to_string(), b"alpha\nbeta".to_vec());
    }
    let envelope = concat!(
        "*** Begin Patch\n",
        "*** Update File: crlf.txt\n",
        "@@\n",
        " a\n",
        "-b\n",
        "+B\n",
        "+c\n",
        "*** Update File: no-newline.txt\n",
        "@@\n",
        " alpha\n",
        "-beta\n",
        "+one\n",
        "+two\n",
        "*** End Patch"
    );

    run_patch(&fs, envelope).expect("edits apply");

    let crlf = fs
        .state
        .lock()
        .unwrap()
        .files
        .get("crlf.txt")
        .cloned()
        .unwrap();
    assert_eq!(crlf, b"\xef\xbb\xbfa\r\nB\r\nc\r\n");
    assert_eq!(
        fs.text("no-newline.txt").unwrap(),
        "alpha\none\ntwo",
        "internal lines stay separate and the file stays unterminated"
    );
}

// Verifies: the manifest declares the tool world and workspace read-write,
// and `manifest_grants` agrees with the shipped manifest.
#[test]
fn manifest_grants_match_the_manifest() {
    let manifest = patch::MANIFEST;
    assert!(
        manifest.contains("worlds = [\"tool\"]"),
        "the tool world: {manifest}"
    );
    let grants = manifest_grants();
    assert_eq!(grants.fs.len(), 1, "workspace read-write only");
    assert!(
        manifest.contains("workspace = \"read-write\""),
        "{manifest}"
    );
}

// Verifies: the tool spec names the single `patch_text` argument and
// describes the envelope grammar the parser accepts.
#[test]
fn the_tool_spec_names_patch_text_and_the_envelope_grammar() {
    let spec = patch_tool_spec();
    assert_eq!(spec.name, "patch");
    let params = spec.parameters.to_string();
    assert!(params.contains("patch_text"), "{params}");
    assert!(
        spec.description.contains("*** Begin Patch"),
        "{}",
        spec.description
    );
    assert!(
        spec.description.contains("*** End Patch"),
        "{}",
        spec.description
    );
}

// Verifies: the argument parser reads `patch_text` (and tolerates the
// issue's `patchText` spelling), and refuses missing/non-JSON input.
#[test]
fn parse_patch_args_reads_patch_text_and_refuses_missing() {
    assert_eq!(
        parse_patch_args(r#"{"patch_text":"*** Begin Patch\n*** End Patch"}"#).unwrap(),
        "*** Begin Patch\n*** End Patch"
    );
    assert_eq!(
        parse_patch_args(r#"{"patchText":"hello"}"#).unwrap(),
        "hello"
    );
    let err = parse_patch_args("{}").expect_err("missing argument");
    assert!(err.contains("patch_text"), "{err}");
    assert!(parse_patch_args("not json").is_err());
}

// Verifies: parse_envelope returns the operations in envelope order and
// keeps hunk lines separate; an empty envelope and one with no operations
// refuse by name.
#[test]
fn envelope_parsing_keeps_order_and_refuses_an_empty_envelope() {
    let ops = parse_envelope(ENVELOPE).unwrap();
    assert_eq!(ops.len(), 3);
    assert_eq!(ops[0].path(), "crates/lca-core/src/helper.rs");
    assert_eq!(ops[1].path(), "crates/lca-core/src/lib.rs");
    assert_eq!(ops[2].path(), "crates/lca-core/src/deprecated.rs");

    let empty = "*** Begin Patch\n*** End Patch";
    let err = run_patch(&MemFs::new(), empty).expect_err("no operations");
    assert!(err.contains("no operations"), "{err}");
}

// Verifies: the honest mid-commit limit. The second write fails after the
// first landed; rollback deletes the newly added first file (best effort)
// and the error names the failed path and says the commit is not atomic.
#[test]
fn a_mid_commit_write_failure_rolls_back_best_effort_and_says_so() {
    let fs = MemFs::new();
    fs.fail_write("b.txt");
    let envelope =
        "*** Begin Patch\n*** Add File: a.txt\n+one\n*** Add File: b.txt\n+two\n*** End Patch";

    let err = run_patch(&fs, envelope).expect_err("the second write fails");

    assert!(err.contains("Failed to write b.txt"), "{err}");
    assert!(err.contains("simulated disk full"), "{err}");
    assert!(err.contains("best-effort"), "{err}");
    assert!(err.contains("not atomic"), "{err}");
    assert!(!fs.exists("a.txt"), "the earlier Add was rolled back");
    assert!(!fs.exists("b.txt"));
}

// Verifies: the delete half of the mid-commit limit. An update lands, then
// a delete fails; rollback restores the updated file's original bytes.
#[test]
fn a_mid_commit_delete_failure_restores_the_earlier_update() {
    let fs = MemFs::with(&[("a.txt", "alpha\n"), ("gone.txt", "bye\n")]);
    fs.fail_delete("gone.txt");
    let envelope = concat!(
        "*** Begin Patch\n",
        "*** Update File: a.txt\n",
        "@@\n",
        "-alpha\n",
        "+ALPHA\n",
        "*** Delete File: gone.txt\n",
        "*** End Patch"
    );

    let err = run_patch(&fs, envelope).expect_err("the delete fails");

    assert!(err.contains("Failed to delete gone.txt"), "{err}");
    assert!(err.contains("best-effort"), "{err}");
    assert_eq!(
        fs.text("a.txt").unwrap(),
        "alpha\n",
        "the update was rolled back"
    );
    assert_eq!(
        fs.text("gone.txt").unwrap(),
        "bye\n",
        "the file survives the failed delete"
    );
}
