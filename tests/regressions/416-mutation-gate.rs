//! Gh #416's structural guard: **the pull-request gate has its own verdict
//! semantics, it mutates only what the diff touched, and the tier inventory is
//! the document's.**
//!
//! Phase 1 built the sweep and phase 2 killed the Tier 1 survivors; this phase
//! makes the technique survive contact with a pull request, where the whole
//! point is that a *survivor* and a *timeout* must not be the same verdict. The
//! rows here pin three things a quiet edit could invert:
//!
//! 1. **A survivor fails the gate; a timeout does not.** `check` fails on
//!    either (it is a deliberate sweep, with no excuse for a hang), and the PR
//!    gate must not: 14 documented mutants are infinite loops, and a gate that
//!    went red on them would be ignored within a week. The rows drive the real
//!    script with a **stub** `cargo-mutants` (`MUTANTS_BIN`) that writes the
//!    report files, so the classification is exercised without a sweep - and
//!    the stub name is the point: nothing but a row sets it.
//! 2. **The diff decides the packages.** A PR pays for the crates whose `src/`
//!    it touches and nothing else; a diff that touches only a test, a doc or
//!    the config has nothing to mutate and must pass, not error.
//! 3. **The tier lists are `../mutation-testing/lca-mutation.testing.md`'s.**
//!    Tier 2 and Tier 3 are what the scheduled sweep audits, so a quiet edit to
//!    one constant would silently change the schedule's coverage.
//!
//! Verifies: docs/testing-plan.md section 13, gh #416.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;
#[cfg(unix)]
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

/// Tier 2 and Tier 3 exactly as `../mutation-testing/lca-mutation.testing.md`
/// names them (section "Tiered crate prioritization"): Tier 2 is the session
/// DAG, the wire accumulators and the turn orchestration; Tier 3 is the tool
/// algorithms and extensions, then the TUI parser/state modules and the UI
/// state reducers.
const TIER2: &[&str] = &[
    "lca-session",
    "lca-wire-anthropic",
    "lca-wire-openai",
    // The inventory spells this `lca-wire-mcp`; gh #418 renamed the crate (and
    // its wire kit) to `lca-mcp`, so the sweep must name the package the
    // workspace has.
    "lca-mcp",
    "lca-provider",
    "lca-protocol",
    "lca-core",
];
const TIER3: &[&str] = &[
    "lca-tools",
    "hash-edit",
    "compaction-default",
    "stream-guard",
    "rules-compat",
    "lca-tui",
    "lca-ui",
];

#[cfg(unix)]
/// A scratch directory that goes away with the row.
struct Scratch(PathBuf);

#[cfg(unix)]
impl Scratch {
    fn new(label: &str) -> Self {
        let base =
            std::env::temp_dir().join(format!("lca-test-416-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create scratch");
        Self(base)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, body: &str) -> PathBuf {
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
const STUB: &str = r#"#!/usr/bin/env bash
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
case "$*" in
    *--list*)
        for i in $(seq 1 "${STUB_LIST:-0}"); do echo "crates/x/src/lib.rs:$i: replace + with -"; done
        exit 0
        ;;
esac
out="$output/mutants.out"
mkdir -p "$out/diff" "$out/log"
for list in caught missed timeout unviable; do : >"$out/$list.txt"; done
for i in $(seq 1 "${STUB_MISSED:-0}"); do
    echo "crates/lca-config/src/keys.rs:1:$i: replace body with ()" >>"$out/missed.txt"
done
for i in $(seq 1 "${STUB_TIMEOUT:-0}"); do
    echo "crates/lca-config/src/keys.rs:2:$i: replace + with -" >>"$out/timeout.txt"
done
for i in $(seq 1 "${STUB_UNVIABLE:-0}"); do
    echo "crates/lca-config/src/keys.rs:3:$i: replace with ()" >>"$out/unviable.txt"
done
echo '[{"scenario":"Baseline"}]' >"$out/outcomes.json"
total=$(( ${STUB_MISSED:-0} + ${STUB_TIMEOUT:-0} + ${STUB_UNVIABLE:-0} ))
{
    printf '['
    first=1
    for i in $(seq 1 "$total"); do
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
fn tier_constant(script: &str, name: &str) -> Vec<String> {
    let start = script
        .find(&format!("readonly {name}="))
        .unwrap_or_else(|| panic!("scripts/mutants.sh defines {name}"));
    let line = script[start..].lines().next().expect("one line");
    let value = line
        .split_once('"')
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(value, _)| value)
        .expect("quoted");
    value.split_whitespace().map(str::to_string).collect()
}

// Verifies: gh #416 - **each tier's list is the inventory's.** Tier 2 and Tier 3
// are what the scheduled sweep audits, so a name dropped from a constant is
// coverage that vanishes without a diff; and every name must be a real workspace
// package, or the sweep's `-p` would reject it (or, worse, match nothing).
#[test]
fn every_tier_list_is_the_inventorys_and_names_a_real_package() {
    let script = read("scripts/mutants.sh");
    for (name, inventory) in [("TIER2", TIER2), ("TIER3", TIER3)] {
        let list = tier_constant(&script, name);
        let mut sorted = list.clone();
        sorted.sort_unstable();
        let mut expected: Vec<String> = inventory.iter().map(|s| s.to_string()).collect();
        expected.sort_unstable();
        assert_eq!(
            sorted, expected,
            "scripts/mutants.sh's {name} must be the inventory's list"
        );
        for package in &list {
            let exists = root()
                .join("crates")
                .join(package)
                .join("Cargo.toml")
                .is_file()
                || root()
                    .join("extensions")
                    .join(package)
                    .join("Cargo.toml")
                    .is_file();
            assert!(
                exists,
                "{package} is a workspace package (knows `-p {package}`)"
            );
        }
    }
    // Tier 1 is asserted against gh #414's issue text by 414-*.rs; here only
    // that it is disjoint from the others, because a package in two tiers is a
    // sweep that pays twice.
    let mut tier1 = tier_constant(&script, "TIER1");
    tier1.sort_unstable();
    for other in [TIER2, TIER3] {
        for package in other {
            assert!(
                !tier1.iter().any(|p| p == package),
                "{package} must live in exactly one tier"
            );
        }
    }
}

// Verifies: gh #416 - **the tier selector reaches the sweep, and an unknown
// tier is refused.** `--tier 2` is what the scheduled job runs; a typo'd tier
// that fell back to Tier 1 would audit the wrong crates and report green.
#[test]
#[cfg(unix)]
fn the_tier_selector_adds_that_tiers_packages_and_refuses_an_unknown_tier() {
    let scratch = Scratch::new("tier");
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
        .arg("--tier")
        .arg("3")
        .env("MUTANTS_BIN", &stub)
        .env("MUTANTS_OUT", scratch.path("out"))
        .env("STUB_LOG", &log)
        .env("MUTANTS_BUDGET", "600")
        .output()
        .expect("run scripts/mutants.sh");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    for package in TIER3 {
        assert!(
            calls.contains(&format!("-p {package}")),
            "--tier 3 must sweep {package}, got:\n{calls}"
        );
    }

    let unknown = Command::new("bash")
        .arg(root().join("scripts/mutants.sh"))
        .arg("baseline")
        .arg("--tier=9")
        .env("MUTANTS_BIN", &stub)
        .output()
        .expect("run scripts/mutants.sh");
    assert_eq!(
        unknown.status.code(),
        Some(2),
        "an unknown tier is a usage error: {}",
        String::from_utf8_lossy(&unknown.stderr)
    );
}

// Verifies: gh #416 - **the testing plan states the gate's three verdicts.**
// The semantics are the contract a contributor reads before wondering why a
// timeout did not red their PR; if the doc and the script drift, the doc is
// wrong about the thing it exists to explain.
#[test]
fn the_testing_plan_states_the_gates_three_verdicts() {
    let plan = read("docs/testing-plan.md");
    let at = plan
        .find("**Mutation gate on pull requests")
        .or_else(|| plan.find("**The pull-request gate"))
        .expect("section 13 has the gate's paragraph");
    // From the gate's heading to the next mutation sub-topic: the paragraph,
    // its verdict table, and the tier/escape-hatch sentences are one material.
    let end = plan
        .find("**Adding an exclusion is a measured act")
        .expect("the next mutation sub-topic follows");
    let paragraph = &plan[at..end];
    for phrase in ["survivor", "timeout", "unviable", "mutation-skip"] {
        assert!(
            paragraph.contains(phrase),
            "the gate's paragraph must name `{phrase}`: {paragraph}"
        );
    }
}

/// One job's text, from its `  <name>:` header to the next line indented by
/// exactly two spaces (the next job, or the end of the `jobs:` block).
fn job(workflow: &str, name: &str) -> String {
    let header = format!("\n  {name}:\n");
    let start = workflow
        .find(&header)
        .unwrap_or_else(|| panic!("the workflow defines the `{name}` job"))
        + 1;
    let mut out = Vec::new();
    for line in workflow[start..].lines() {
        let is_sibling = line.len() > 2
            && line.starts_with("  ")
            && !line[2..].starts_with(' ')
            && line.trim_end().ends_with(':');
        if is_sibling && !out.is_empty() {
            break;
        }
        out.push(line);
    }
    out.join("\n")
}

// Verifies: gh #416 - **the gate is wired to the changed lines and to nothing
// else.** The workflow is allowed to be dumb - it computes the diff, calls the
// script, forwards the status and uploads the report - and that is the point:
// the verdict semantics live in one place. The assertions below are the wiring
// facts that would silently make the gate wrong: a three-dot diff (whose
// post-image is not the tree, so `--in-diff` exits 5), a gate that skipped the
// baseline, a gate that ran on a docs-only PR, and a label that is documented
// but never read.
#[test]
fn the_workflow_wires_the_gate_to_the_diff_and_forwards_the_scripts_verdict() {
    let workflow = read(".github/workflows/mutation.yml");

    // A PR that cannot introduce a mutant does not pay.
    let trigger = &workflow[..workflow.find("\njobs:\n").expect("jobs follow the trigger")];
    assert!(trigger.contains("pull_request:"), "the gate is a PR check");
    assert!(
        trigger.contains("\"crates/**/src/**\"") && trigger.contains("\"extensions/**/src/**\""),
        "the workflow runs only for a change to a crate's source: {trigger}"
    );
    assert!(
        trigger.contains("\".cargo/mutants.toml\"") && trigger.contains("\"scripts/mutants.sh\""),
        "a change to the config or the script itself is mutation-relevant: {trigger}"
    );
    assert!(
        trigger.contains("schedule:") && trigger.contains("cron:"),
        "the tier sweep is scheduled, not gated: {trigger}"
    );

    let gate = job(&workflow, "gate");
    assert!(
        gate.contains("github.event_name == 'pull_request'") || gate.contains("== 'pull_request'"),
        "the gate job does not run on the schedule: {gate}"
    );
    assert!(
        gate.contains("timeout-minutes:"),
        "every job that can run cargo-mutants has its own ceiling: {gate}"
    );
    assert!(
        gate.contains("git diff \"${{ github.event.pull_request.base.sha }}\" HEAD"),
        "the diff is two-dot base..HEAD, so its post-image is the checked-out \
         tree that --in-diff verifies: {gate}"
    );
    assert!(
        !gate.contains("...HEAD"),
        "a three-dot diff's post-image is not the merge tree, and --in-diff \
         refuses it (exit 5): {gate}"
    );
    assert!(
        gate.contains("bash scripts/mutants.sh gate --diff"),
        "the gate is the script's mode, not a second implementation: {gate}"
    );
    assert!(
        !gate.contains("--baseline=skip"),
        "the baseline measures the timeout that separates a hang from a \
         survivor; the gate must not skip it: {gate}"
    );
    // The label is read from the event payload and bound to a step condition.
    assert!(
        gate.contains("mutation-skip"),
        "the escape hatch is wired: {gate}"
    );
    assert!(
        gate.contains("steps.label.outputs.skip == 'true'")
            && gate.contains("steps.label.outputs.skip != 'true'"),
        "the label disables the sweep but not the job (a skipped gate must be \
         visible in the checks list): {gate}"
    );
    assert!(
        gate.contains("SKIPPED-BY-LABEL"),
        "a label-skipped run says so instead of going quiet: {gate}"
    );
    // The script's status is the job's status: a survivor red, a timeout not.
    assert!(
        gate.contains("status=${PIPESTATUS[0]}") && gate.contains("exit \"$status\""),
        "the step forwards the script's own exit status: {gate}"
    );
    for artifact in ["missed.txt", "outcomes.json", "diff/**", "timeout.txt"] {
        assert!(
            gate.contains(artifact),
            "the report artefact carries {artifact}: {gate}"
        );
    }

    // `test_tool = "nextest"`: without the runner the baseline fails, and the
    // first CI run of this job proved the gate misread that as a pass until the
    // script learned exit 4.
    assert!(
        gate.contains("tool: cargo-nextest"),
        "the gate job installs the runner the config names: {gate}"
    );

    let plan = job(&workflow, "plan");
    assert!(
        plan.contains("scripts/mutation-matrix.sh"),
        "the sweep's job list is derived, not copied: {plan}"
    );
    assert!(
        plan.contains("MUTATION_PACKAGES:"),
        "a manual run's scope reaches the planner: {plan}"
    );
    assert!(
        plan.contains("outputs:") && plan.contains("entries:"),
        "the plan job publishes the entry list the sweep consumes: {plan}"
    );

    let sweep = job(&workflow, "sweep");
    assert!(
        sweep.contains("tool: cargo-nextest"),
        "and so does the sweep: {sweep}"
    );
    assert!(
        sweep.contains("timeout-minutes:"),
        "the sweep has its own (larger) ceiling: {sweep}"
    );
    assert!(
        sweep.contains("needs: plan") && sweep.contains("fromJSON(needs.plan.outputs.entries)"),
        "the sweep's matrix is the plan's: {sweep}"
    );
    assert!(
        sweep.contains("--shard ${{ matrix.shard }}/${{ matrix.shards }}"),
        "each job knows which slice it owns: {sweep}"
    );
    assert!(
        sweep.contains("baseline") && !sweep.contains("check ${{ matrix"),
        "a scheduled sweep records survivors instead of gating on them: {sweep}"
    );
    assert!(
        sweep.contains("github.event_name != 'pull_request'"),
        "the sweep does not run on a pull request (it would be the 84-minute \
         job the gate exists to avoid): {sweep}"
    );

    // No package name is copied into the workflow: the inventory has one home,
    // and a copy here would be a list that silently stops matching it.
    for line in workflow.lines() {
        let candidate = line.trim().trim_start_matches("- ");
        let bare = candidate.trim_matches('"');
        if bare.starts_with("lca-") || TIER3.contains(&bare) {
            panic!(
                "the workflow names a package (`{candidate}`); read it from --tier-list instead"
            );
        }
    }

    // And the YAML-parse gate reads this file: a workflow that does not parse
    // is a check that never runs.
    let ci = read(".github/workflows/ci.yml");
    assert!(
        ci.contains(".github/workflows/mutation.yml"),
        "the workflow-syntax gate parses mutation.yml too"
    );
}

#[cfg(unix)]
/// Run `scripts/mutation-matrix.sh` with the stub answering `--list`.
fn matrix(scratch: &Scratch, env: &[(&str, &str)]) -> (Option<i32>, String, String) {
    let stub = scratch.write("stub.sh", STUB);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&stub).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).expect("chmod");
    }
    let mut cmd = Command::new("bash");
    cmd.arg(root().join("scripts/mutation-matrix.sh"))
        .env("MUTANTS_BIN", &stub);
    for (key, value) in env {
        cmd.env(key, value);
    }
    let output = cmd.output().expect("run scripts/mutation-matrix.sh");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

// Verifies: gh #416 - **the scheduled sweep's job list is derived from the
// inventory and the measured mutant counts**, and a crate too big for one job's
// ceiling is sharded rather than truncated. A job killed by its own ceiling
// reports nothing: that is the failure this row exists to prevent, and the two
// cases below are the two ends of it.
#[test]
#[cfg(unix)]
fn the_sweep_matrix_shards_a_big_crate_and_keeps_a_small_one_whole() {
    let scratch = Scratch::new("matrix");

    let (code, stdout, stderr) = matrix(
        &scratch,
        &[
            ("STUB_LIST", "2500"),
            ("MUTATION_SHARD_TARGET", "1000"),
            ("MUTATION_TIERS", "2"),
        ],
    );
    assert_eq!(code, Some(0), "{stdout}\n{stderr}");
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(stdout.trim()).unwrap_or_else(|err| panic!("{err}: {stdout}"));
    // Tier 2's seven crates, three shards each (2500 over a 1000 target).
    assert_eq!(
        entries.len(),
        7 * 3,
        "one entry per (crate, shard): {stdout}"
    );
    let named: Vec<&str> = entries
        .iter()
        .map(|e| e["package"].as_str().expect("package is a string"))
        .collect();
    for package in TIER2 {
        assert!(
            named.contains(package),
            "the inventory's {package} is planned"
        );
    }
    for entry in &entries {
        assert_eq!(entry["shards"], 3, "2500 mutants over 1000 is three shards");
        assert_eq!(entry["tier"], 2, "the tier travels with the entry");
        let shard = entry["shard"].as_u64().expect("shard is a number");
        assert!(
            (1..=3).contains(&shard),
            "shards are numbered 1..=n, got {shard}"
        );
    }

    // One small crate stays one job.
    let (code, stdout, stderr) = matrix(&scratch, &[("STUB_LIST", "5"), ("MUTATION_TIERS", "3")]);
    assert_eq!(code, Some(0), "{stdout}\n{stderr}");
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(stdout.trim()).unwrap_or_else(|err| panic!("{err}: {stdout}"));
    assert_eq!(
        entries.len(),
        TIER3.len(),
        "five mutants is one job per crate: {stdout}"
    );
    for entry in &entries {
        assert_eq!(entry["shards"], 1, "{entry}");
    }

    // A manual run's scope must be a package of the inventory, not a typo that
    // sweeps nothing and reports success.
    let (code, _, stderr) = matrix(&scratch, &[("MUTATION_PACKAGES", "lca-nonsense")]);
    assert_eq!(
        code,
        Some(2),
        "an unknown audit scope is a usage error: {stderr}"
    );

    // And a target of zero is refused rather than divided by.
    let (code, _, stderr) = matrix(&scratch, &[("MUTATION_SHARD_TARGET", "0")]);
    assert_eq!(
        code,
        Some(2),
        "a zero shard target is a usage error: {stderr}"
    );
}

// Verifies: gh #416 - **a shard travels to the tool, and a malformed one is
// refused.** `--shard 2/7` is what the scheduled job passes; a bare `2` would be
// a shard of one, i.e. a silent whole-crate sweep in a job sized for a slice.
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

    // `1/1` is the whole crate, and the tool refuses it ("shard k must be less
    // than n") - measured: the first manual CI run of a single-shard crate died
    // on exactly that, with no report. So it is dropped, not forwarded.
    let whole = scratch.path("whole.log");
    let output = Command::new("bash")
        .arg(root().join("scripts/mutants.sh"))
        .arg("baseline")
        .arg("lca-config")
        .arg("--shard")
        .arg("1/1")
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
        !calls.contains("--shard"),
        "`1/1` must not reach the tool, got:\n{calls}"
    );

    for bad_shard in ["2", "0/2", "3/2", "2/x", "-1/2"] {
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
