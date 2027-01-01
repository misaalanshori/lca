//! Gh #416's structural guard, part one: **the pull-request gate's verdicts,
//! its diff scope, and the harness the rest of the rows drive it with.**
//!
//! `scripts/mutants.sh gate` is the pull request's mutation check: it mutates
//! only the lines a diff touched, and its verdicts are deliberately not
//! `check`'s - a survivor fails the job while a timeout is only reported. This
//! file pins that; `416-mutation-sweep.rs` pins the scheduled sweep, the tier
//! inventory and the workflow that wires both. The stub harness below is shared
//! between them (`pub(crate)`), because the classification is the one thing in
//! this machinery that can be wrong toward a gate that never fires.
//!
//! Verifies: docs/testing-plan.md section 13, gh #416.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
#[cfg(unix)]
use std::process::Command;

pub(crate) fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub(crate) fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

/// Tier 2 and Tier 3 exactly as `../mutation-testing/lca-mutation.testing.md`
/// names them (section "Tiered crate prioritization"): Tier 2 is the session
/// DAG, the wire accumulators and the turn orchestration; Tier 3 is the tool
/// algorithms and extensions, then the TUI parser/state modules and the UI
/// state reducers.
#[cfg(unix)]
/// A scratch directory that goes away with the row.
pub(crate) struct Scratch(PathBuf);

#[cfg(unix)]
impl Scratch {
    pub(crate) fn new(label: &str) -> Self {
        let base =
            std::env::temp_dir().join(format!("lca-test-416-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create scratch");
        Self(base)
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub(crate) fn write(&self, name: &str, body: &str) -> PathBuf {
        let path = self.path(name);
        std::fs::write(&path, body).expect("write scratch file");
        path
    }
}

#[cfg(unix)]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
/// A `cargo-mutants` that writes the four list files the script classifies,
/// with counts from the environment, and records its argv in `$STUB_LOG`.
///
/// Its report format mirrors the real tool's: `missed.txt` holds
/// `path:line:col: description` with no package name (the script adds it).
#[cfg(unix)]
pub(crate) const STUB: &str = r#"#!/usr/bin/env bash
set -euo pipefail
output=""
prev=""
for arg in "$@"; do
    case "$prev" in
        --output) output="$arg" ;;
    esac
    prev="$arg"
done
if [ -n "${STUB_LOG:-}" ]; then
    echo "$*" >>"$STUB_LOG"
fi
# `while`, not `for i in $(seq 1 N)`: BSD `seq` (macOS) prints `1` and `0` for
# `seq 1 0` where GNU prints nothing, so a "zero survivors" stub wrote two lines
# on macOS and every count in the report was wrong by two. Measured on the macOS
# CI leg, which is what a stub has to be boring enough to survive.
case "$*" in
    *--list*)
        i=0
        while [ "$i" -lt "${STUB_LIST:-0}" ]; do
            i=$((i + 1))
            echo "crates/x/src/lib.rs:$i: replace + with -"
        done
        exit 0
        ;;
esac
out="$output/mutants.out"
mkdir -p "$out/diff" "$out/log"
for list in caught missed timeout unviable; do : >"$out/$list.txt"; done
i=0
while [ "$i" -lt "${STUB_MISSED:-0}" ]; do
    i=$((i + 1))
    echo "crates/lca-config/src/keys.rs:1:$i: replace body with ()" >>"$out/missed.txt"
done
i=0
while [ "$i" -lt "${STUB_TIMEOUT:-0}" ]; do
    i=$((i + 1))
    echo "crates/lca-config/src/keys.rs:2:$i: replace + with -" >>"$out/timeout.txt"
done
i=0
while [ "$i" -lt "${STUB_UNVIABLE:-0}" ]; do
    i=$((i + 1))
    echo "crates/lca-config/src/keys.rs:3:$i: replace with ()" >>"$out/unviable.txt"
done
echo '[{"scenario":"Baseline"}]' >"$out/outcomes.json"
total=$(( ${STUB_MISSED:-0} + ${STUB_TIMEOUT:-0} + ${STUB_UNVIABLE:-0} ))
{
    printf '['
    first=1
    i=0
    while [ "$i" -lt "$total" ]; do
        i=$((i + 1))
        if [ "$first" -eq 0 ]; then printf ','; fi
        printf '{"name":"m%s"}' "$i"
        first=0
    done
    printf ']'
} >"$out/mutants.json"
echo "stub: wrote $out"
"#;

#[cfg(unix)]
/// The argv the stub saw, one invocation per line.
#[derive(Debug, Default)]
struct GateRun {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    calls: Vec<String>,
}

#[cfg(unix)]
impl GateRun {
    fn verdict(&self) -> String {
        self.stdout
            .lines()
            .find(|l| l.starts_with("MUTATION-GATE:"))
            .unwrap_or_else(|| panic!("no verdict line in:\n{}\n{}", self.stdout, self.stderr))
            .to_string()
    }
}

#[cfg(unix)]
/// Run `scripts/mutants.sh` with the stub as `cargo-mutants`.
fn gate(scratch: &Scratch, diff: &str, env: &[(&str, &str)]) -> GateRun {
    let stub = scratch.write("stub.sh", STUB);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&stub).expect("stat stub").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).expect("chmod stub");
    }
    let log = scratch.path("stub.log");
    let mut cmd = Command::new("bash");
    cmd.arg(root().join("scripts/mutants.sh"))
        .arg("gate")
        .arg("--diff")
        .arg(diff)
        .env("MUTANTS_BIN", &stub)
        .env("MUTANTS_OUT", scratch.path("out"))
        .env("STUB_LOG", &log)
        // The stub is instant; a budget is still set so the row cannot inherit
        // a hostile environment's value.
        .env("MUTANTS_BUDGET", "600");
    for (key, value) in env {
        cmd.env(key, value);
    }
    let output = cmd.output().expect("run scripts/mutants.sh");
    let calls = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    GateRun {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        calls,
    }
}

#[cfg(unix)]
/// A diff that touches one crate's and one extension's `src/`, plus a test file
/// that must not name a package.
#[cfg(unix)]
const DIFF_WITH_SOURCES: &str = "\
diff --git a/crates/lca-permissions/src/shell/tokens.rs b/crates/lca-permissions/src/shell/tokens.rs
--- a/crates/lca-permissions/src/shell/tokens.rs
+++ b/crates/lca-permissions/src/shell/tokens.rs
@@ -1 +1 @@
-x
+y
diff --git a/extensions/hash-edit/src/lib.rs b/extensions/hash-edit/src/lib.rs
--- a/extensions/hash-edit/src/lib.rs
+++ b/extensions/hash-edit/src/lib.rs
@@ -1 +1 @@
-x
+y
diff --git a/crates/lca-permissions/tests/net.rs b/crates/lca-permissions/tests/net.rs
--- a/crates/lca-permissions/tests/net.rs
+++ b/crates/lca-permissions/tests/net.rs
@@ -1 +1 @@
-x
+y
";

#[cfg(unix)]
/// A diff that changes only tests and docs: a PR that cannot break a product
/// branch, so the gate has nothing to mutate.
#[cfg(unix)]
const DIFF_WITHOUT_SOURCES: &str = "\
diff --git a/crates/lca-permissions/tests/net.rs b/crates/lca-permissions/tests/net.rs
--- a/crates/lca-permissions/tests/net.rs
+++ b/crates/lca-permissions/tests/net.rs
@@ -1 +1 @@
-x
+y
diff --git a/docs/testing-plan.md b/docs/testing-plan.md
--- a/docs/testing-plan.md
+++ b/docs/testing-plan.md
@@ -1 +1 @@
-x
+y
";

// Verifies: gh #416 - **a survivor fails the gate, and a timeout does not.**
// This is the one classification that can be wrong in the direction of a gate
// that quietly never fires, and it is the opposite of `check`'s (which fails on
// a timeout too, because a deliberate sweep has no excuse for a hang).
#[test]
#[cfg(unix)]
fn a_survivor_fails_the_gate_and_a_timeout_is_only_reported() {
    let scratch = Scratch::new("verdict");
    let diff = scratch.write("pr.diff", DIFF_WITH_SOURCES);

    let clean = gate(&scratch, diff.to_str().expect("utf-8"), &[]);
    assert_eq!(
        clean.code,
        Some(0),
        "an empty report passes:\n{}\n{}",
        clean.stdout,
        clean.stderr
    );
    assert!(
        clean
            .verdict()
            .starts_with("MUTATION-GATE: PASS survivors=0 "),
        "{}",
        clean.verdict()
    );

    let timeouts = gate(
        &scratch,
        diff.to_str().expect("utf-8"),
        &[("STUB_TIMEOUT", "2"), ("STUB_UNVIABLE", "1")],
    );
    assert_eq!(
        timeouts.code,
        Some(0),
        "a timeout is a harness fact, not a suite gap - two of them and an \
         unviable mutant must still pass:\n{}\n{}",
        timeouts.stdout,
        timeouts.stderr
    );
    let verdict = timeouts.verdict();
    assert!(
        verdict.starts_with("MUTATION-GATE: PASS survivors=0 timeouts=4 unviable=2 "),
        "the verdict counts what it saw: {verdict}"
    );

    let survivors = gate(
        &scratch,
        diff.to_str().expect("utf-8"),
        &[("STUB_MISSED", "2")],
    );
    assert_eq!(
        survivors.code,
        Some(1),
        "two survivors must fail the gate:\n{}\n{}",
        survivors.stdout,
        survivors.stderr
    );
    assert!(
        survivors
            .verdict()
            .starts_with("MUTATION-GATE: FAIL survivors=4 "),
        "{}",
        survivors.verdict()
    );
    // The failing output names the mutants, which is what a reviewer reads.
    assert!(
        survivors.stdout.contains("replace body with ()"),
        "the survivor list is in the failing output:\n{}",
        survivors.stdout
    );
}

// Verifies: gh #416 - **the diff decides what is mutated**, down to the tool
// invocation: `--in-diff <the diff>` and `-p <the crate whose src/ it touched>`.
// A PR that pays for the whole workspace would be the 84-minute sweep again.
#[test]
#[cfg(unix)]
fn the_gate_mutates_only_the_packages_the_diff_touches() {
    let scratch = Scratch::new("packages");
    let diff = scratch.write("pr.diff", DIFF_WITH_SOURCES);
    let run = gate(&scratch, diff.to_str().expect("utf-8"), &[]);
    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);

    let mut packages: Vec<&str> = run
        .calls
        .iter()
        .filter_map(|call| {
            let words: Vec<&str> = call.split_whitespace().collect();
            words
                .windows(2)
                .find(|pair| pair[0] == "-p")
                .map(|pair| pair[1])
        })
        .collect();
    packages.sort_unstable();
    assert_eq!(
        packages,
        vec!["hash-edit", "lca-permissions"],
        "the diff's src/ files name the packages; its test file names none: {:?}",
        run.calls
    );
    for call in &run.calls {
        assert!(
            call.contains("--in-diff"),
            "the gate's invocation restricts mutants to the diff, got {call}"
        );
        assert!(
            call.contains(diff.to_str().expect("utf-8")),
            "the gate passes the diff file it was given, got {call}"
        );
        // A gate must not skip the baseline: the measured test timeout is what
        // separates a hang from a survivor, and 14 documented mutants hang.
        assert!(
            !call.contains("--baseline=skip"),
            "the gate keeps the measured baseline timeout, got {call}"
        );
    }
}

// Verifies: gh #416 - **a diff with nothing to mutate passes, and does not even
// invoke the tool.** A docs-only or test-only PR is the common case; a gate that
// errored on it, or that swept a package anyway, would be either a false red or
// a wasted minute.
#[test]
#[cfg(unix)]
fn a_diff_that_touches_no_crate_source_passes_without_invoking_the_tool() {
    let scratch = Scratch::new("nosource");
    let diff = scratch.write("pr.diff", DIFF_WITHOUT_SOURCES);
    let run = gate(
        &scratch,
        diff.to_str().expect("utf-8"),
        &[("STUB_MISSED", "3")],
    );
    assert_eq!(
        run.code,
        Some(0),
        "a diff that touches no crate's src/ has nothing to say:\n{}\n{}",
        run.stdout,
        run.stderr
    );
    assert!(
        run.verdict()
            .starts_with("MUTATION-GATE: PASS survivors=0 timeouts=0 "),
        "{}",
        run.verdict()
    );
    assert!(
        run.calls.is_empty(),
        "the tool was invoked for a diff with no sources: {:?}",
        run.calls
    );
}

// Verifies: gh #416 - **a gate that could not run says so.** An absent or empty
// diff, and a sweep that broke halfway, must read as ERROR rather than as PASS:
// an unreliable gate that reports green is worse than no gate.
#[test]
#[cfg(unix)]
fn a_gate_that_cannot_run_reports_error_or_refuses_the_arguments() {
    let scratch = Scratch::new("error");
    let diff = scratch.write("pr.diff", DIFF_WITH_SOURCES);

    // No `--diff` at all: a usage error, not a silent whole-workspace sweep.
    let no_diff = Command::new("bash")
        .arg(root().join("scripts/mutants.sh"))
        .arg("gate")
        .env("MUTANTS_BIN", scratch.write("stub.sh", STUB))
        .output()
        .expect("run scripts/mutants.sh");
    assert_eq!(
        no_diff.status.code(),
        Some(2),
        "gate mode without a diff is a usage error: {}",
        String::from_utf8_lossy(&no_diff.stderr)
    );

    // A stub that writes a *clean-looking* report and exits 4 (baseline
    // failed): this is the shape CI produced on the first run of the gate - no
    // `nextest`, so the unmutated suite failed, `missed.txt` was empty, and the
    // gate read that as a pass. An empty report is only trustworthy when the
    // run that wrote it says nothing failed.
    let baseline_failed = scratch.write(
        "baseline-failed.sh",
        &STUB.replace(
            "echo \"stub: wrote $out\"",
            "echo 'FAILED Unmutated baseline'; exit 4",
        ),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&baseline_failed)
            .expect("stat")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&baseline_failed, perms).expect("chmod");
    }
    // Pre-flight: the stub has to be an executable the platform will run,
    // or the gate's "no report" message would blame the sweep for the harness.
    let preflight = Command::new(&baseline_failed).arg("--list").output();
    if let Ok(preflight) = &preflight {
        assert!(
            preflight.status.success(),
            "the stub did not execute: {:?}\n{}",
            preflight.status.code(),
            String::from_utf8_lossy(&preflight.stderr)
        );
    }
    let output = Command::new("bash")
        .arg(root().join("scripts/mutants.sh"))
        .arg("gate")
        .arg("--diff")
        .arg(&diff)
        .env("MUTANTS_BIN", &baseline_failed)
        .env("MUTANTS_OUT", scratch.path("out-baseline"))
        .env("MUTANTS_BUDGET", "600")
        .output()
        .expect("run scripts/mutants.sh");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    // The stub is a file this row just wrote and chmod'd: if the platform
    // refuses to execute it, the run says `exit 127` and the failure should
    // name *that*, not the assertion two layers up.
    let mut logs = String::new();
    if let Ok(report_roots) = std::fs::read_dir(scratch.path("out-baseline")) {
        for package in report_roots.flatten() {
            if let Ok(files) = std::fs::read_dir(package.path()) {
                for file in files.flatten() {
                    if file.file_name() == "run.log" {
                        logs.push_str(&format!(
                            "--- {}\n{}\n",
                            file.path().display(),
                            std::fs::read_to_string(file.path()).unwrap_or_default()
                        ));
                    }
                }
            }
        }
    }
    let about = format!(
        "stub={} exists={} mode={:o}\nstdout:\n{stdout}\nstderr:\n{stderr}\nrun.log:\n{logs}",
        baseline_failed.display(),
        baseline_failed.exists(),
        std::fs::metadata(&baseline_failed)
            .map(|m| {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    m.permissions().mode()
                }
                #[cfg(not(unix))]
                {
                    0
                }
            })
            .unwrap_or(0),
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "an unmutated suite that failed proves nothing about the mutants:\n{about}"
    );
    assert!(
        stderr.contains("the unmutated suite failed (exit 4)"),
        "and the user reads why:\n{about}"
    );
    assert!(
        stdout.contains("MUTATION-GATE: ERROR"),
        "a baseline failure reads ERROR, never PASS:\n{stdout}"
    );

    // A stub that fails outright: the reports are absent, and the verdict must
    // not be PASS.
    let broken = scratch.write(
        "broken.sh",
        "#!/usr/bin/env bash\necho 'cc: error: something broke' >&2\nexit 1\n",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&broken).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&broken, perms).expect("chmod");
    }
    let output = Command::new("bash")
        .arg(root().join("scripts/mutants.sh"))
        .arg("gate")
        .arg("--diff")
        .arg(&diff)
        .env("MUTANTS_BIN", &broken)
        .env("MUTANTS_OUT", scratch.path("out"))
        .env("MUTANTS_BUDGET", "600")
        .output()
        .expect("run scripts/mutants.sh");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(1),
        "a sweep that produced no report fails:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("MUTATION-GATE: ERROR"),
        "an incomplete sweep reads ERROR, never PASS:\n{stdout}"
    );
}

// Verifies: gh #416 - **`check` still fails on a timeout, and the gate still
// does not.** The two semantics are code paths, and the timeout half of each
// cannot be exercised cheaply (a real hang costs its whole budget), so this row
// reads the conditions in the script - named as a structural claim rather than
// a behavioural one, and beside the behavioural rows above that cover the
// survivor half of both.
#[test]
fn check_fails_on_a_timeout_and_the_gate_does_not() {
    let script = read("scripts/mutants.sh");
    let check = script
        .find("if [ \"$mode\" = \"check\" ]; then")
        .expect("`check`'s verdict block exists");
    let check_block = &script[check..];
    let check_block = &check_block[..check_block.find("\n        exit 1").expect("closes")];
    assert!(
        check_block.contains("total_timeout"),
        "`check` fails on a timeout: {check_block}"
    );

    let gate = script
        .find("if [ \"$mode\" = \"gate\" ]; then\n    # The machine-readable verdict")
        .expect("the gate's verdict block exists");
    let gate_block = &script[gate..];
    let gate_block = &gate_block[..gate_block.find("\nfi\n").expect("closes")];
    // The verdict assignment is the failure condition; the printf below it
    // *reports* the timeout count, which is the distinction this row is about.
    let verdict_at = gate_block
        .find("verdict=PASS")
        .expect("the verdict starts here");
    let verdict = &gate_block[verdict_at..];
    let verdict = &verdict[..verdict.find("\n    fi\n").expect("closes")];
    assert!(
        verdict.contains("total_missed"),
        "the gate fails on a survivor: {verdict}"
    );
    assert!(
        !verdict.contains("total_timeout"),
        "the gate must not fail on a timeout (it reports the count): {verdict}"
    );
    assert!(
        gate_block.contains("timeouts=%d"),
        "and the verdict line still reports the timeouts: {gate_block}"
    );
}

/// The value of a `readonly TIER<n>="..."` constant.
#[test]
#[cfg(unix)]
fn the_shard_flag_reaches_the_tool_and_a_malformed_one_is_refused() {
    let scratch = Scratch::new("shard");
    let stub = scratch.write("stub.sh", STUB);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&stub).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).expect("chmod");
    }
    let log = scratch.path("stub.log");
    let output = Command::new("bash")
        .arg(root().join("scripts/mutants.sh"))
        .arg("baseline")
        .arg("lca-config")
        .arg("--shard")
        .arg("2/7")
        .env("MUTANTS_BIN", &stub)
        .env("MUTANTS_OUT", scratch.path("out"))
        .env("STUB_LOG", &log)
        .env("MUTANTS_BUDGET", "600")
        .output()
        .expect("run scripts/mutants.sh");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        calls.contains("--shard 2/7"),
        "the tool gets the shard, got:\n{calls}"
    );

    // `0/1` is the whole crate, and cargo-mutants accepts it.
    let whole = scratch.path("whole.log");
    let output = Command::new("bash")
        .arg(root().join("scripts/mutants.sh"))
        .arg("baseline")
        .arg("lca-config")
        .arg("--shard")
        .arg("0/1")
        .env("MUTANTS_BIN", &stub)
        .env("MUTANTS_OUT", scratch.path("out-whole"))
        .env("STUB_LOG", &whole)
        .env("MUTANTS_BUDGET", "600")
        .output()
        .expect("run scripts/mutants.sh");
    assert_eq!(
        output.status.code(),
        Some(0),
        "one shard is the whole crate"
    );
    let calls = std::fs::read_to_string(&whole).unwrap_or_default();
    assert!(
        calls.contains("--shard 0/1"),
        "`0/1` reaches the tool, got:\n{calls}"
    );

    for bad_shard in ["2", "2/2", "3/2", "2/x", "-1/2"] {
        let bad = Command::new("bash")
            .arg(root().join("scripts/mutants.sh"))
            .arg("baseline")
            .arg("lca-config")
            .arg(format!("--shard={bad_shard}"))
            .env("MUTANTS_BIN", &stub)
            .output()
            .expect("run scripts/mutants.sh");
        assert_eq!(
            bad.status.code(),
            Some(2),
            "`{bad_shard}` is not a shard of N: {}",
            String::from_utf8_lossy(&bad.stderr)
        );
    }
}

/// A `PATH` containing the tools a POSIX shell script needs, and **not**
/// `timeout`/`gtimeout`: `timeout(1)` is GNU coreutils, which a stock macOS does
/// not have (the macOS CI leg printed `timeout: command not found` and every
/// package reported no run at all). Returns the directory, or `None` when a
/// tool could not be found to link.
#[cfg(unix)]
fn path_without_timeout(scratch: &Scratch) -> Option<PathBuf> {
    let dir = scratch.path("bin");
    std::fs::create_dir_all(&dir).ok()?;
    let tools = [
        "bash", "cat", "cut", "date", "dirname", "env", "find", "grep", "head", "ln", "ls",
        "mkdir", "mktemp", "mv", "printf", "rm", "sed", "seq", "sleep", "sort", "tail", "tee",
        "tr", "wc", "xargs",
    ];
    for tool in tools {
        let found = Command::new("sh")
            .arg("-c")
            .arg(format!("command -v {tool}"))
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&found.stdout).trim().to_string();
        if text.is_empty() {
            continue;
        }
        let _ = std::os::unix::fs::symlink(&text, dir.join(tool));
    }
    Some(dir)
}

// Verifies: gh #416 - **the budget is a ceiling, not a GNU dependency.** The
// script's whole promise is that a sweep cannot outlive its budget, and
// `timeout` is not on a stock macOS - one of this project's own platforms, and
// the one whose CI leg found this. With `timeout` and `gtimeout` absent the
// script must still run, and its watchdog must still be a ceiling.
#[test]
#[cfg(unix)]
fn the_budget_is_a_ceiling_without_gnu_timeout() {
    let scratch = Scratch::new("notimeout");
    let path = path_without_timeout(&scratch).expect("a PATH can be assembled");
    let diff = scratch.write("pr.diff", DIFF_WITH_SOURCES);
    let stub = scratch.write("stub.sh", STUB);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&stub).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).expect("chmod");
    }
    let log = scratch.path("stub.log");
    // Absolute, resolved before the PATH shrinks: with `PATH` set to the shim,
    // the OS would search the shim for `sh` and `bash` themselves.
    let absolute = |name: &str| -> String {
        String::from_utf8_lossy(
            &Command::new("sh")
                .arg("-c")
                .arg(format!("command -v {name}"))
                .output()
                .expect("resolve")
                .stdout,
        )
        .trim()
        .to_string()
    };
    let sh = absolute("sh");
    let bash = absolute("bash");
    assert!(sh.starts_with('/') && bash.starts_with('/'), "{sh} {bash}");
    let output = Command::new(&sh)
        .arg("-c")
        .arg("command -v timeout || echo 'no timeout(1) on this PATH'")
        .env("PATH", &path)
        .output()
        .expect("probe the shim PATH");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("no timeout(1)"),
        "the shim PATH must not carry timeout: {}",
        String::from_utf8_lossy(&output.stdout)
    );

    let run = Command::new(&bash)
        .arg(root().join("scripts/mutants.sh"))
        .arg("gate")
        .arg("--diff")
        .arg(&diff)
        .env("PATH", &path)
        .env("MUTANTS_BIN", &stub)
        .env("MUTANTS_OUT", scratch.path("out"))
        .env("STUB_LOG", &log)
        .env("STUB_MISSED", "1")
        .env("MUTANTS_BUDGET", "120")
        .env("MUTANTS_JOBS", "1")
        .output()
        .expect("run scripts/mutants.sh without timeout(1)");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.code().is_some(),
        "the script ran to completion: {stdout}\n{stderr}"
    );
    // The verdict is the one the report says, not an ERROR from a missing tool.
    assert!(
        stdout.contains("MUTATION-GATE: FAIL survivors="),
        "the gate reached its verdict without timeout(1):\n{stdout}\n{stderr}"
    );
    assert!(
        !stderr.contains("timeout: command not found"),
        "and nothing in it needs timeout(1):\n{stderr}"
    );
}

// Verifies: gh #416 - **the fallback watchdog is a ceiling, not decoration.**
// With no `timeout(1)` on the PATH, a run that never returns has to be ended by
// the script's own budget - that is the whole promise of `MUTANTS_BUDGET`, and
// the path a stock macOS takes. A 300 s stub under a 3 s budget must be over in
// seconds, with the run reported as incomplete rather than as a pass.
#[test]
#[cfg(unix)]
fn the_watchdog_ends_a_hung_run_without_gnu_timeout() {
    let scratch = Scratch::new("watchdog");
    let path = path_without_timeout(&scratch).expect("a PATH can be assembled");
    let absolute = |name: &str| -> String {
        String::from_utf8_lossy(
            &Command::new("sh")
                .arg("-c")
                .arg(format!("command -v {name}"))
                .output()
                .expect("resolve")
                .stdout,
        )
        .trim()
        .to_string()
    };
    let bash = absolute("bash");
    let sleep = absolute("sleep");
    // The absolute `sleep`: the shim PATH is not guaranteed to carry one, and a
    // stub that dies instantly would make this row pass for the wrong reason.
    let hang = scratch.write("hang.sh", &format!("#!/bin/sh\n{sleep} 300\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&hang).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&hang, perms).expect("chmod");
    }
    let started = std::time::Instant::now();
    let run = Command::new(&bash)
        .arg(root().join("scripts/mutants.sh"))
        .arg("baseline")
        .arg("lca-config")
        .env("PATH", &path)
        .env("MUTANTS_BIN", &hang)
        .env("MUTANTS_OUT", scratch.path("out"))
        .env("MUTANTS_BUDGET", "3")
        .env("MUTANTS_JOBS", "1")
        .output()
        .expect("run scripts/mutants.sh");
    let elapsed = started.elapsed();
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        elapsed < std::time::Duration::from_secs(90),
        "a 3 s budget ended a 300 s run in {elapsed:?}:\n{stdout}\n{stderr}"
    );
    assert!(
        elapsed >= std::time::Duration::from_secs(2),
        "the row must actually wait out the budget, not watch the stub die: {elapsed:?}"
    );
    assert_ne!(
        run.status.code(),
        Some(0),
        "a run that had to be ended is not a pass:\n{stdout}\n{stderr}"
    );
    // The specific message, not just "something went wrong": a run the budget
    // ended is a timeout, and the script has one line for exactly that. (A stub
    // that failed to start would also read "did not complete", which is the
    // reason this assertion names the budget.)
    assert!(
        stderr.contains("hit the remaining budget") || stdout.contains("hit the remaining budget"),
        "the script names the budget as the reason:\n{stdout}\n{stderr}"
    );
}


// Verifies: gh #754 - a failing unmutated baseline fails the scheduled sweep
// too, not only the pull-request gate.
#[test]
#[cfg(unix)]
fn a_baseline_failure_fails_the_scheduled_sweep() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("baseline-sweep");
    let stub = scratch.write(
        "baseline-failed.sh",
        &STUB.replace(
            "echo \"stub: wrote $out\"",
            "echo 'FAILED Unmutated baseline'; exit 4",
        ),
    );
    let mut perms = std::fs::metadata(&stub).expect("stat stub").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&stub, perms).expect("chmod stub");
    let output = Command::new("bash")
        .arg(root().join("scripts/mutants.sh"))
        .arg("baseline")
        .arg("lca-config")
        .env("MUTANTS_BIN", &stub)
        .env("MUTANTS_OUT", scratch.path("out"))
        .env("MUTANTS_BUDGET", "600")
        .output()
        .expect("run scripts/mutants.sh");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "the scheduled sweep fails on a baseline failure: {stderr}"
    );
    assert!(
        stderr.contains("the unmutated suite failed (exit 4)"),
        "the sweep says why: {stderr}"
    );
}

// Verifies: gh #754 - ci-coverage.sh prints the crate names even when its
// Python helper exits 1.
#[test]
#[cfg(unix)]
fn ci_coverage_prints_the_missing_crate_when_python_fails() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("ci-coverage");
    let bin = scratch.path("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    let python = bin.join("python3");
    std::fs::write(
        &python,
        "#!/bin/sh\necho 'ci-coverage: these workspace members run in no test-split group:'\necho '  - ghost-crate'\nexit 1\n",
    )
    .expect("python3 stub");
    let mut perms = std::fs::metadata(&python).expect("stat").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&python, perms).expect("chmod");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new("bash")
        .arg(root().join("scripts/ci-coverage.sh"))
        .env("PATH", path)
        .output()
        .expect("run ci-coverage.sh");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "the script still fails");
    assert!(
        stdout.contains("ghost-crate"),
        "the missing crate is printed: stdout={stdout} stderr={stderr}"
    );
}
