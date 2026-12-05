//! The live receipt for gh #357: the extension's own walk, over the real
//! `lca_tools::Capabilities` capability engine and a real scratch filesystem,
//! with a real process capability.
//!
//! The unit rows drive a fabricated tree, which is right for pinning the rule.
//! This one drives the engine a shipped binary uses, so it also covers the
//! path the fix has to survive: `fs_list`/`fs_stat` through the capability
//! boundary, and `process_spawn` for the formatter that does run.
//!
//! Verifies: gh #357 acceptance 1 — a bare `run` over a workspace containing
//! `.git/`, `target/`, and `src/` reformats `src/main.rs` while every file
//! under the skip roots stays byte-identical.
//!
//! `rustfmt` is a real dependency here; the row skips (rather than fails) when
//! it is absent, which is the same degradation the extension itself has.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use formatter::{FormatterState, HookOutcome};
use lca_permissions::{FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots};
use lca_tools::{Capabilities, CapabilityGrants};

/// Approve everything: this test is about the walk, not the prompt.
struct Allow;

impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        true
    }
}

/// A scratch workspace laid out exactly as the issue describes.
struct Workspace {
    root: std::path::PathBuf,
}

impl Workspace {
    fn new(name: &str) -> Workspace {
        // A unique scratch root without pulling `lca-testkit` into this
        // crate's dev-dependencies: pid + name is enough to keep parallel
        // test binaries apart.
        let root =
            std::env::temp_dir().join(format!("lca-formatter-live-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["src", "target/gen", ".git/objects/ab", "node_modules/p"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        // Deliberately misformatted, so "reformatted" is observable.
        std::fs::write(root.join("src/main.rs"), "fn main(){let  x=1;}\n").expect("write");
        std::fs::write(
            root.join("target/gen/out.rs"),
            "fn generated(){let  y=2;}\n",
        )
        .expect("write");
        std::fs::write(root.join("node_modules/p/index.js"), "var  z=3\n").expect("write");
        std::fs::write(root.join(".git/objects/ab/cdef"), "binary-ish\n").expect("write");
        std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").expect("write");
        Workspace { root }
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.root.join(rel)).expect("read")
    }

    fn capabilities(&self) -> Arc<Capabilities> {
        let grants = CapabilityGrants {
            fs: vec![ScopeGrant::parse("workspace", FsMode::ReadWrite).expect("scope")],
            fs_declared: true,
            process: true,
            ..Default::default()
        };
        Arc::new(Capabilities::new(
            "formatter",
            grants,
            ScopeRoots {
                workspace: self.root.clone(),
                private: self.root.join(".lca-private"),
                home_config: self.root.join(".lca-config"),
                temp: self.root.join(".lca-tmp"),
                state_dir: self.root.join(".lca-state"),
            },
            Arc::new(Mutex::new(Allow)),
            Arc::new(Mutex::new(
                GrantStore::open(&self.root.join(".lca-grants.json")).expect("grants"),
            )),
            self.root.clone(),
            None,
        ))
    }
}

fn rustfmt_present() -> bool {
    std::process::Command::new("rustfmt")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

// Verifies: gh #357 acceptance 1 — the real engine, the real filesystem.
#[test]
fn a_bare_run_over_the_real_engine_touches_only_source() {
    if !rustfmt_present() {
        eprintln!("skipping: rustfmt is not installed (the extension degrades the same way)");
        return;
    }
    let workspace = Workspace::new("bare-run");
    let cap = workspace.capabilities();

    let before_target = workspace.read("target/gen/out.rs");
    let before_node = workspace.read("node_modules/p/index.js");
    let before_git = workspace.read(".git/objects/ab/cdef");
    let before_src = workspace.read("src/main.rs");

    let state = FormatterState::new();
    let report = state.handle_command(cap.as_ref(), cap.as_ref(), "run");
    eprintln!("formatter run report: {report}");

    // The source file was reformatted.
    let after_src = workspace.read("src/main.rs");
    assert_ne!(
        after_src, before_src,
        "src/main.rs was reformatted (report: {report})"
    );
    assert!(report.contains("src/main.rs: rustfmt"), "{report}");

    // Every generated / VCS file is byte-identical.
    assert_eq!(
        workspace.read("target/gen/out.rs"),
        before_target,
        "target/gen/out.rs must be untouched"
    );
    assert_eq!(
        workspace.read("node_modules/p/index.js"),
        before_node,
        "node_modules content must be untouched"
    );
    assert_eq!(
        workspace.read(".git/objects/ab/cdef"),
        before_git,
        ".git content must be untouched"
    );

    // And the report never names a skip-root path as formatted.
    for line in report.lines() {
        for root in lca_tools::SKIP_DIRS {
            assert!(
                !(line.starts_with(root) || line.contains(&format!(" {root}/"))),
                "the report names a skip-root path `{line}`"
            );
        }
    }
}

// Verifies: gh #357 acceptance 2 — an explicit generated path is refused by
// the real engine, and the file is left alone.
#[test]
fn an_explicit_generated_path_is_refused_by_the_real_engine() {
    let workspace = Workspace::new("explicit-refusal");
    let cap = workspace.capabilities();
    let before = workspace.read("target/gen/out.rs");

    let state = FormatterState::new();
    let report = state.handle_command(cap.as_ref(), cap.as_ref(), "run target/gen/out.rs");
    assert!(report.contains("refused"), "{report}");
    assert!(report.contains("target"), "names the root: {report}");
    assert_eq!(
        workspace.read("target/gen/out.rs"),
        before,
        "the refused file is untouched"
    );

    // The same refusal through `format_file`, which is the hook's path.
    let outcome = state.format_file(cap.as_ref(), cap.as_ref(), "target/gen/out.rs");
    assert!(matches!(outcome, HookOutcome::Refused(_)), "{outcome:?}");
}

// Verifies: gh #284 - **the real engine's stderr reaches the warning.**
//
// The unit row pins the shape against a fake; this one pins that the *engine* answers
// it, because the fix's ordering constraint is the engine's: `process_wait` removes the
// handle from its table (`take_process`), so the tail must be read first or there is
// nothing left to read. A fake can be written to pass in either order; the real engine
// cannot.
//
// The defect was a hardcoded `String::new()`, so the failing formatter's own words never
// appeared: the report read `rustfmt exited 1 for src/main.rs: ` and nothing more. Here
// the input is deliberately unparseable, so rustfmt really fails and really explains
// itself - a warning without that text is the defect, and one with it is the fix.
//
// `rustfmt` is a real dependency here; the row skips (rather than fails) when it is
// absent, the same degradation the extension itself has.
#[test]
fn a_real_failing_formatter_reports_its_own_stderr() {
    if !rustfmt_present() {
        eprintln!("skipping: rustfmt is not installed (the extension degrades the same way)");
        return;
    }
    let workspace = Workspace::new("stderr-tail");
    // Invalid Rust: rustfmt exits nonzero and says why on stderr.
    std::fs::write(workspace.root.join("src/broken.rs"), "fn main( { }\n").expect("write");
    let cap = workspace.capabilities();

    let state = FormatterState::new();
    let outcome = state.format_file(cap.as_ref(), cap.as_ref(), "src/broken.rs");
    match &outcome {
        HookOutcome::Warning(note) => {
            eprintln!("warning: {note}");
            assert!(
                note.starts_with("rustfmt exited"),
                "the failure is reported as a failure: {note}"
            );
            // The whole point: the tail is not empty. A specific line is not worth
            // pinning (rustfmt's wording is its own), but *some* diagnostics text is.
            let tail = note.rsplit(": ").next().unwrap_or("").trim();
            assert!(
                tail.chars().count() > 10,
                "the failing formatter's own words are in the warning, not an empty \
                 tail (gh #284: the tail used to be a hardcoded empty String): {note:?}"
            );
        }
        other => panic!("a failing formatter warns, got {other:?}"),
    }
}

// Verifies: gh #284 - **a hash_edit result formats through the real engine.**
//
// The unit row proves the hook spawns for a hash_edit call; this one proves the same
// call reaches the shipped capability engine and really rewrites the file, which is
// the end-to-end claim the issue makes ("a session where the model uses hash_edit never
// auto-formats"). The path comes from the tool's declared argument shape, not from a
// special case in the test.
#[test]
fn a_hash_edit_result_is_formatted_by_the_real_engine() {
    if !rustfmt_present() {
        eprintln!("skipping: rustfmt is not installed (the extension degrades the same way)");
        return;
    }
    let workspace = Workspace::new("hash-edit-format");
    let before = workspace.read("src/main.rs");
    let cap = workspace.capabilities();

    let state = FormatterState::new();
    // The exact shape `extensions/hash-edit` declares: `{path, edits}`.
    let outcome = state.handle_result(
        cap.as_ref(),
        cap.as_ref(),
        "hash_edit",
        r#"{"path": "src/main.rs", "edits": [{"start_hash": "ab", "end_hash": "", "new_text": ""}]}"#,
        true,
    );
    assert!(
        matches!(outcome, HookOutcome::Formatted { .. }),
        "a hash_edit result formats: {outcome:?}"
    );
    assert_ne!(
        workspace.read("src/main.rs"),
        before,
        "and the file on disk really was reformatted (report: {outcome:?})"
    );
}

// Verifies: gh #284 - **the stderr read is bounded under a live child.**
//
// The brief's constraint, and the one the fix could most easily break in the
// other direction: waiting for a failing formatter's words must not itself hang
// when the child never exits. `read_stderr` peeks `process_has_exited` (bounded by
// `SETTLE`) and then takes only what is buffered, so a live child costs a bounded
// delay and a warning - never a wedged turn.
//
// Driven through the real capability engine and a real child (`sleep`), because
// the bound lives in the engine-facing implementation rather than in a fake.
#[test]
#[cfg(unix)]
fn the_stderr_read_returns_while_the_child_is_still_alive() {
    use formatter::ProcessView as _;

    let workspace = Workspace::new("live-child-stderr");
    let cap = workspace.capabilities();
    // A child that outlives the probe. `sleep` writes nothing, so the answer must
    // be "nothing buffered" - and promptly, which is the property.
    let handle = cap
        .process_spawn("sleep", &["5".to_string()], "workspace")
        .expect("spawn sleep");
    let started = std::time::Instant::now();
    let tail = cap.read_stderr(handle, formatter::FORMAT_BUDGET);
    let elapsed = started.elapsed();
    // Two seconds is the implementation's own bound; allow the read plus scheduling.
    assert!(
        elapsed < std::time::Duration::from_secs(4),
        "the read is bounded under a live child, took {elapsed:?}"
    );
    assert!(
        tail.trim().is_empty(),
        "a child that wrote nothing answers an empty tail, not an error: {tail:?}"
    );
    // Clean up the child so no `sleep` outlives this test binary.
    let _ = cap.process_kill(handle);
}

// Verifies: gh #634 slice 2 - **a formatter that never exits costs the budget,
// not the turn**, and its child is killed *and reaped*.
//
// The defect: the stderr read was bounded (2 s) and the `process.wait` that
// followed it was not, so a formatter that stopped reading its stdin - or simply
// never exited - hung the turn forever. Driven through the real engine and a real
// child, because the fix is in the engine-facing implementation: a fake would
// prove the constant, not the behaviour.
#[test]
#[cfg(unix)]
fn a_formatter_that_never_exits_is_killed_and_reaped() {
    let workspace = Workspace::new("hung-formatter");
    let original = workspace.read("src/main.rs");

    // A `rustfmt` on PATH that records its pid and then never exits.
    let bin = workspace.root.join("fakebin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    let script = bin.join("rustfmt");
    std::fs::write(
        &script,
        "#!/bin/sh\necho $$ > \"$(dirname \"$0\")/pid\"\nsleep 60\n",
    )
    .expect("write the fake formatter");
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    // `process_spawn` resolves the program on the child's PATH (the engine's
    // `which`), so the fake has to be the first `rustfmt` there. Restored on drop
    // even if an assertion fires.
    struct PathGuard(Option<std::ffi::OsString>);
    impl Drop for PathGuard {
        fn drop(&mut self) {
            // SAFETY: nextest runs each test in its own process, and this is the
            // only environment mutation in it.
            unsafe {
                match self.0.take() {
                    Some(restored) => std::env::set_var("PATH", restored),
                    None => std::env::remove_var("PATH"),
                }
            }
        }
    }
    let previous_path = std::env::var_os("PATH");
    let mut path = std::ffi::OsString::from(bin.as_os_str());
    if let Some(previous) = &previous_path {
        path.push(":");
        path.push(previous);
    }
    // SAFETY: as above - one test per process, one mutation.
    unsafe { std::env::set_var("PATH", &path) };
    let _guard = PathGuard(previous_path);

    let cap = workspace.capabilities();
    let state = FormatterState::new();
    let started = std::time::Instant::now();
    let outcome = state.handle_result(
        cap.as_ref(),
        cap.as_ref(),
        "write",
        r#"{"path": "src/main.rs"}"#,
        true,
    );
    let elapsed = started.elapsed();

    // The hook gave up **inside its budget**, said so, and left the file alone.
    assert!(
        matches!(outcome, HookOutcome::Warning(_)),
        "a formatter that never finishes warns, it does not fail the turn: {outcome:?}"
    );
    if let HookOutcome::Warning(note) = &outcome {
        assert!(
            note.contains("did not finish"),
            "the warning names what happened: {note}"
        );
        assert!(
            note.contains("src/main.rs"),
            "and which file paid for it: {note}"
        );
    }
    assert!(
        elapsed >= formatter::FORMAT_BUDGET,
        "the budget was actually spent, not skipped: {elapsed:?}"
    );
    assert!(
        elapsed < formatter::FORMAT_BUDGET + std::time::Duration::from_secs(10),
        "and it is one budget plus scheduling, not a hang: {elapsed:?}"
    );
    assert_eq!(
        workspace.read("src/main.rs"),
        original,
        "the file is exactly what the tool wrote: the formatter never ran"
    );

    // **The reaped half.** A timeout-only fix kills the child and leaves a
    // zombie; a killed-and-reaped one leaves nothing in the process table.
    // `/proc/<pid>` is the honest witness on Linux (a zombie still has an
    // entry), and the row runs there only.
    #[cfg(target_os = "linux")]
    {
        let pid =
            std::fs::read_to_string(bin.join("pid")).expect("the fake formatter recorded its pid");
        let pid = pid.trim().to_string();
        let proc_entry = std::path::Path::new("/proc").join(&pid);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while proc_entry.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            !proc_entry.exists(),
            "the formatter child was killed **and reaped** - a killed-but-unwaited \
             child still has /proc/{pid} (a zombie), so its presence is the leak"
        );
    }
}
