//! Gh #660's guard: **the sweep never mutates the tree it was run from.**
//!
//! The incident: a hand-run `cargo mutants --in-place` on 2026-12-12 left
//! `crates/lca-protocol/src/plan.rs`'s `marker_at` replaced by `Some((0, 0))`
//! underneath the tool's own marker comment, and pinned every core of this
//! shared 8 GB box until the terminal driving it died. The rules that came out
//! of it live in `docs/testing-plan.md` section 13; this file keeps rule 1 (the
//! flag is never used outside a disposable CI container) and the document from
//! drifting apart.
//!
//! It deliberately does **not** run a sweep to prove a sweep is unsafe - a row
//! that did would be the incident again. The script half is a refusal (cheap,
//! and it must happen before the mutator is spawned), and the document half is
//! a presence check in the style of the gh #340/#635 drift rows.
//!
//! Verifies: gh #660.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use crate::mutation_gate::read;

#[cfg(unix)]
use crate::mutation_gate::{STUB, Scratch, root};
#[cfg(unix)]
use std::process::Command;

/// Run `scripts/mutants.sh` with `flag` and a stub mutator, and report what the
/// script said.
#[cfg(unix)]
fn run(scratch: &Scratch, flag: &str) -> (Option<i32>, String, String) {
    let stub = scratch.write("stub.sh", STUB);
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&stub).expect("stat stub").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).expect("chmod stub");
    }
    let output = Command::new("bash")
        .arg(root().join("scripts/mutants.sh"))
        .arg("baseline")
        .arg("lca-permissions")
        .arg(flag)
        .env("MUTANTS_BIN", &stub)
        .env("MUTANTS_OUT", scratch.path("out"))
        .env("STUB_LOG", scratch.path("stub.log"))
        .env("MUTANTS_BUDGET", "600")
        .output()
        .expect("run scripts/mutants.sh");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

// Verifies: gh #660 - the script refuses the flag up front, in both spellings,
// and never forwards it to the mutator.
#[test]
#[cfg(unix)]
fn the_script_refuses_in_place_before_it_can_touch_the_tree() {
    let scratch = Scratch::new("in-place");
    for flag in ["--in-place", "--in-place=true"] {
        let (code, stdout, stderr) = run(&scratch, flag);
        assert_eq!(
            code,
            Some(2),
            "`{flag}` must be a usage error, not a sweep:\n{stdout}\n{stderr}"
        );
        for claim in ["--in-place", "#660", "copy mode"] {
            assert!(
                stderr.contains(claim),
                "`{flag}`'s refusal names `{claim}` so the next operator knows why:\n{stderr}"
            );
        }
        // The refusal happens in the argument loop, before the report root is
        // created and before the mutator is spawned: a safety check that has
        // already started the thing it forbids is not a safety check.
        assert!(
            !scratch.path("stub.log").exists(),
            "`{flag}` reached cargo-mutants:\n{stderr}"
        );
        assert!(
            !scratch.path("out").exists(),
            "`{flag}` created a report root, so it was not refused up front"
        );
    }

    // The structural half: whatever spelling the refusal grows, the invocation
    // this script builds carries no `in-place` argument.
    let script = read("scripts/mutants.sh");
    let at = script
        .find("\"$mutants_bin\" mutants")
        .expect("the mutator invocation exists");
    let invocation = &script[at..];
    let invocation = &invocation[..invocation
        .find("2>&1 | tee")
        .expect("the invocation pipes its log")];
    assert!(
        !invocation.contains("in-place"),
        "the sweep must not pass --in-place to the mutator: {invocation}"
    );
}

// Verifies: gh #660 - the four hand-run rules live in the contract document and
// not only in a commit message: the flag, the scoping, the resource bound, and
// the recovery check.
#[test]
fn the_practice_doc_keeps_the_four_hand_run_rules() {
    let plan = read("docs/testing-plan.md");
    let at = plan
        .find("## 13. CI execution strategy")
        .expect("section 13 exists");
    let section = &plan[at..];
    let section = &section[..section.find("## 14.").expect("section 14 follows 13")];
    for claim in [
        "### Running a sweep by hand on a shared box (gh #660)",
        "Never `--in-place` outside CI",
        "MUTANTS_JOBS",
        "--in-diff",
        "git status",
        "changed by cargo-mutants",
    ] {
        assert!(
            section.contains(claim),
            "section 13's hand-run subsection must name `{claim}`"
        );
    }
}
