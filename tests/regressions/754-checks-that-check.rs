//! Gh #754: checks fail when the thing they check is broken.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mut perms = std::fs::metadata(path).expect("stat").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("chmod");
}

/// The shell text of the `Run this group's tests (bounded)` step, with the
/// matrix expressions replaced so it can run locally.
#[cfg(target_os = "linux")]
fn bounded_test_step() -> String {
    let yaml = read(".github/workflows/ci.yml");
    let start = yaml
        .find("- name: Run this group's tests (bounded)")
        .expect("the bounded test step exists");
    let rest = &yaml[start..];
    let run = rest.find("run: |").expect("the step has a run block") + "run: |".len();
    let mut lines = Vec::new();
    for line in rest[run..].lines().skip(1) {
        if line.trim().is_empty() {
            lines.push(String::new());
            continue;
        }
        if let Some(stripped) = line.strip_prefix("          ") {
            lines.push(stripped.to_string());
        } else {
            break;
        }
    }
    let script = lines.join("\n");
    script
        .replace("${{ matrix.group }}", "test")
        .replace("${{ matrix.packages }}", "")
        .replace("${{ matrix.args }}", "")
        .replace("${{ matrix.os }}", "ubuntu-latest")
}

#[cfg(target_os = "linux")]
fn run_bounded_step(exit_code: i32) -> std::process::Output {
    let scratch = lca_testkit::ScratchDir::new("754-group");
    let bin = scratch.join("bin");
    std::fs::create_dir_all(&bin).expect("mkdir bin");
    let cargo = bin.join("cargo");
    std::fs::write(&cargo, format!("#!/bin/sh\nexit {exit_code}\n")).expect("write cargo stub");
    make_executable(&cargo);
    let script = scratch.join("step.sh");
    std::fs::write(&script, bounded_test_step()).expect("write step");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    std::process::Command::new("bash")
        .arg("--noprofile")
        .arg("--norc")
        .arg("-e")
        .arg("-o")
        .arg("pipefail")
        .arg(&script)
        .current_dir(scratch.path())
        .env("PATH", path)
        .output()
        .expect("run the bounded step")
}

#[cfg(target_os = "linux")]
#[test]
fn a_failing_test_group_keeps_its_status_and_prints_diagnostics() {
    let output = run_bounded_step(100);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(100),
        "the group keeps its own status; stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("run end (status 100)"),
        "the status line ran: {stdout}"
    );
    assert!(
        stdout.contains("== process tree"),
        "the diagnostics ran: {stdout}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_passing_test_group_ends_with_zero() {
    let output = run_bounded_step(0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "a passing group exits 0; stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("run end (status 0)"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn a_marker_without_a_test_fails_the_traceability_check() {
    let scratch = lca_testkit::ScratchDir::new("754-trace");
    for dir in ["scripts", "docs", "tests/regressions", ".github/workflows"] {
        std::fs::create_dir_all(scratch.join(dir)).expect("mkdir");
    }
    std::fs::copy(
        root().join("scripts/traceability.sh"),
        scratch.join("scripts/traceability.sh"),
    )
    .expect("copy traceability.sh");
    std::fs::write(
        scratch.join("docs/lca-srdd.md"),
        "FR-X-1. The test works.\n",
    )
    .expect("write SRDD");
    std::fs::write(scratch.join("scripts/deferred-requirements.txt"), "").expect("deferral");
    let test_file = scratch.join("tests/regressions/one.rs");
    std::fs::write(
        &test_file,
        "// Verifies: FR-X-1 (the example requirement)\n#[test]\nfn works() {}\n",
    )
    .expect("write test");
    let script = scratch.join("scripts/traceability.sh");
    let good = std::process::Command::new("bash")
        .arg(&script)
        .output()
        .expect("run traceability");
    assert_eq!(
        good.status.code(),
        Some(0),
        "a marker above a test passes: {}",
        String::from_utf8_lossy(&good.stdout)
    );
    std::fs::write(
        &test_file,
        "// Verifies: FR-X-1 (the example requirement)\n",
    )
    .expect("delete test keep marker");
    let bad = std::process::Command::new("bash")
        .arg(&script)
        .output()
        .expect("run traceability");
    let stdout = String::from_utf8_lossy(&bad.stdout);
    assert_eq!(
        bad.status.code(),
        Some(1),
        "a marker without a test fails: {stdout}"
    );
    assert!(stdout.contains("MARKERS WITHOUT A TEST"), "{stdout}");
    assert!(stdout.contains("one.rs"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn a_missing_wasm_tools_fails_in_ci() {
    let scratch = lca_testkit::ScratchDir::new("754-wasm");
    let bin = scratch.join("bin");
    let home = scratch.join("home");
    let cargo_home = scratch.join("cargo-home");
    for dir in [&bin, &home, &cargo_home] {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    let rustup = bin.join("rustup");
    std::fs::write(
        &rustup,
        "#!/bin/sh\nif [ \"$1\" = target ]; then echo wasm32-wasip2; fi\nexit 0\n",
    )
    .expect("write rustup stub");
    make_executable(&rustup);
    let cargo = bin.join("cargo");
    let called = scratch.join("cargo-called");
    std::fs::write(
        &cargo,
        format!("#!/bin/sh\ntouch \"{}\"\nexit 0\n", called.display()),
    )
    .expect("write cargo stub");
    make_executable(&cargo);
    let output = std::process::Command::new("bash")
        .arg(root().join("scripts/wasm-check.sh"))
        .env("CI", "1")
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", &home)
        .env("CARGO_HOME", &cargo_home)
        .output()
        .expect("run wasm-check");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "missing wasm-tools fails in CI; stderr: {stderr}"
    );
    assert!(
        stderr.contains("wasm-tools is missing"),
        "the message names the missing tool: {stderr}"
    );
    assert!(
        !called.exists(),
        "no cargo call happens before the missing-tool check"
    );
}

#[test]
fn the_fuzz_crate_and_the_workspace_lock_one_wasmtime() {
    let workspace: toml::Value =
        toml::from_str(&read("Cargo.lock")).expect("workspace lock parses");
    let fuzz: toml::Value = toml::from_str(&read("fuzz/Cargo.lock")).expect("fuzz lock parses");
    let versions = |lock: &toml::Value| -> Vec<String> {
        lock.get("package")
            .and_then(toml::Value::as_array)
            .expect("a package list")
            .iter()
            .filter(|pkg| pkg.get("name").and_then(toml::Value::as_str) == Some("wasmtime"))
            .map(|pkg| {
                pkg.get("version")
                    .and_then(toml::Value::as_str)
                    .expect("a wasmtime version")
                    .to_string()
            })
            .collect()
    };
    let shipped = versions(&workspace);
    let fuzzed = versions(&fuzz);
    assert_eq!(
        shipped.len(),
        1,
        "one wasmtime in the workspace lock: {shipped:?}"
    );
    assert_eq!(fuzzed.len(), 1, "one wasmtime in the fuzz lock: {fuzzed:?}");
    assert_eq!(fuzzed, shipped, "the fuzz crate uses the shipped wasmtime");
}

#[test]
fn the_fuzz_workflow_runs_every_target_the_crate_has() {
    let manifest: toml::Value = toml::from_str(&read("fuzz/Cargo.toml")).expect("fuzz manifest");
    let mut bins: Vec<String> = manifest
        .get("bin")
        .and_then(toml::Value::as_array)
        .expect("[[bin]] targets")
        .iter()
        .map(|bin| {
            bin.get("name")
                .and_then(toml::Value::as_str)
                .expect("a bin name")
                .to_string()
        })
        .collect();
    bins.sort();
    let workflow = read(".github/workflows/fuzz.yml");
    let step_start = workflow
        .find("- name: Run every fuzz target")
        .expect("the run step exists");
    let step_end = workflow[step_start..]
        .find("- name: Save the corpus")
        .expect("the run step ends before Save the corpus");
    let step = &workflow[step_start..step_start + step_end];
    let loop_line = step
        .lines()
        .rfind(|line| line.trim_start().starts_with("for target in "))
        .expect("the run step loops over targets");
    let names = loop_line
        .trim()
        .strip_prefix("for target in ")
        .and_then(|rest| rest.strip_suffix("; do"))
        .expect("the loop names its targets")
        .split_whitespace()
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(sorted, bins, "the workflow runs every bin target");
    assert!(
        step.contains("set -uo pipefail"),
        "the run step survives one target crashing: {step}"
    );
    assert!(
        !step.lines().any(|line| line.trim() == "set -e"
            || line.trim() == "set -euo pipefail"
            || line.trim().starts_with("set -e ")),
        "the loop is not under set -e: {step}"
    );
}
