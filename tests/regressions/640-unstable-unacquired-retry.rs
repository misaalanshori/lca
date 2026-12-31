//! Gh #640: an unstable leg that never got a runner is retried, an older
//! release refuses to upload, and extension images wait for all binaries.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let at = text.find(start).expect("start marker") + start.len();
    let stop = text[at..].find(end).expect("end marker") + at;
    &text[at..stop]
}

// Verifies: gh #640 - the rerun workflow only retries a finished unstable run
// whose non-successful jobs never got a runner, and stops at three re-runs.
#[test]
fn an_unacquired_unstable_leg_is_retried_but_a_real_failure_is_not() {
    let yaml = read(".github/workflows/rerun-unacquired.yml");
    assert!(yaml.contains("workflows: [unstable]"), "watches unstable");
    assert!(
        yaml.contains("types: [completed]"),
        "fires when unstable finishes"
    );
    assert!(yaml.contains("actions: write"), "may rerun jobs");
    assert!(yaml.contains("contents: read"), "reads only contents");
    assert!(
        yaml.contains("/actions/runs/$ID/attempts/$ATTEMPT/jobs"),
        "lists the finished attempt's jobs"
    );
    assert!(yaml.contains("runner_name"), "checks runner_name");
    assert!(yaml.contains("steps"), "checks zero steps");
    assert!(
        yaml.contains("conclusion != \"success\""),
        "ignores success"
    );
    assert!(
        yaml.contains("conclusion != \"skipped\""),
        "ignores skipped"
    );
    assert!(
        yaml.contains("ATTEMPT") && yaml.contains("-ge 4"),
        "caps attempts at three reruns"
    );
    assert!(
        yaml.contains("gh run rerun \"$ID\" --failed"),
        "reruns failed legs"
    );
    assert!(
        yaml.find("-ge 4").unwrap() < yaml.find("gh run rerun").unwrap(),
        "the cap is checked before rerunning"
    );
}

// Verifies: gh #640 - the release job repeats the older-than-released check
// as its first step and gates the upload on it; extensions waits for both
// ready and all six artifacts.
#[test]
fn unstable_release_is_safe_to_rerun_and_extensions_wait_for_artifacts() {
    let yaml = read(".github/workflows/unstable.yml");
    let extensions = between(&yaml, "\n  extensions:\n", "\n  artifacts:\n");
    assert!(
        extensions.contains("needs: [ready, artifacts]"),
        "extension images wait for all binaries: {extensions}"
    );
    let release = &yaml[yaml.find("\n  release:\n").expect("release job")..];
    let first_step = release
        .find("id: newer")
        .expect("release has the older check");
    let upload = release.find("gh release upload").expect("release uploads");
    assert!(
        first_step < release.find("download-artifact").expect("download step"),
        "the older check is the release job's first step"
    );
    assert!(
        first_step < upload,
        "the older check runs before the upload"
    );
    let upload_step = &release[release
        .find("- name: Replace the rolling release's assets")
        .expect("the upload step exists")..];
    let upload_condition = upload_step
        .find("if: ${{ steps.newer.outputs.build == 'true' }}")
        .expect("the upload step is gated by the older check");
    let upload_run = upload_step
        .find("run: |")
        .expect("the upload step has a run script");
    assert!(
        upload_condition < upload_run,
        "the upload's if: waits for the older check"
    );
    assert!(
        release.contains("git merge-base --is-ancestor"),
        "the check repeats the ready job's ancestry test"
    );
}
