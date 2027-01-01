//! Gh #416's structural guard, part two: **the scheduled sweep, the tier
//! inventory, and the workflow that wires the gate and the sweep.**
//!
//! Tier 2 and Tier 3 are whole-crate sweeps, so they run weekly and their job
//! list is derived - from the inventory's one home (`scripts/mutants.sh`) and
//! each crate's measured mutant count (`scripts/mutation-matrix.sh`) - rather
//! than copied into YAML. A gateway that named a package or a shard count in
//! the workflow would drift from the thing it describes.
//!
//! Verifies: docs/testing-plan.md section 13, gh #416.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

#[cfg(unix)]
use std::process::Command;

#[cfg(unix)]
use crate::mutation_gate::{STUB, Scratch};
use crate::mutation_gate::{read, root};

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

// Verifies: gh #754 - **a runaway-memory mutant stops one test, not the
// shard.** The sweep's memory-capped scope must keep running after the kernel
// kills the test; the default stop policy sent SIGTERM to cargo-mutants and
// every worker, so the shard exited 143 with no report.
#[test]
fn the_sweep_scope_keeps_running_after_an_oom_kill() {
    let workflow = read(".github/workflows/mutation.yml");
    let sweep = job(&workflow, "sweep");
    assert!(
        sweep.contains("MemoryMax=12G"),
        "the sweep scope caps memory so one mutant cannot kill the runner: {sweep}"
    );
    assert!(
        sweep.contains("-p OOMPolicy=continue"),
        "an OOM kill in the scope must not stop cargo-mutants or the shard: {sweep}"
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
    for package in TIER2 {
        let mut shards: Vec<u64> = entries
            .iter()
            .filter(|entry| entry["package"] == *package)
            .map(|entry| entry["shard"].as_u64().expect("shard is a number"))
            .collect();
        shards.sort_unstable();
        assert_eq!(
            shards,
            vec![0, 1, 2],
            "shards are numbered 0..n-1 for {package}"
        );
    }
    for entry in &entries {
        assert_eq!(entry["shards"], 3, "2500 mutants over 1000 is three shards");
        assert_eq!(entry["tier"], 2, "the tier travels with the entry");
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
        assert_eq!(entry["shard"], 0, "a whole crate is shard 0 of 1: {entry}");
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

// Verifies: gh #754 - **the default shard target fits the 180-minute job
// ceiling.** The ~800-mutant shards took up to 163 minutes on the 2-job runner;
// a 601-mutant list must therefore split into two rather than one job.
#[test]
#[cfg(unix)]
fn the_default_shard_target_keeps_a_shard_at_most_600_mutants() {
    let scratch = Scratch::new("default-target");
    let (code, stdout, stderr) = matrix(&scratch, &[("STUB_LIST", "601"), ("MUTATION_TIERS", "3")]);
    assert_eq!(code, Some(0), "{stdout}\n{stderr}");
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(stdout.trim()).unwrap_or_else(|err| panic!("{err}: {stdout}"));
    for entry in &entries {
        assert_eq!(
            entry["shards"], 2,
            "601 mutants split over the default target: {entry}"
        );
    }
}

// Verifies: gh #416 - **a shard travels to the tool, and a malformed one is
// refused.** `--shard 2/7` is what the scheduled job passes; a bare `2` would be
// a shard of one, i.e. a silent whole-crate sweep in a job sized for a slice.
