//! Gh #746: a publish run is on its release tag, and finished files stay.
//!
//! `scripts/release-check.sh` refuses a run on a branch, a tag whose name is not
//! the crate version, a finished release without `replace=true`, and a tag that
//! moved during the build. The workflow that calls it must take the tag from
//! the run itself (so the attestation proves the tag's commit), wait for the
//! check before building, skip registry writes when replacing, and ask the
//! script right before uploading.
//!
//! Verifies: docs/release-policy.md, gh #746.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

#[cfg(unix)]
fn crate_version() -> String {
    let text = read("Cargo.toml");
    let parsed: toml::Value = toml::from_str(&text).expect("Cargo.toml parses");
    parsed["workspace"]["package"]["version"]
        .as_str()
        .expect("workspace version")
        .to_string()
}

fn job(workflow: &str, name: &str) -> String {
    let jobs = workflow
        .find("\njobs:\n")
        .expect("the workflow has a jobs block");
    let jobs = &workflow[jobs..];
    let header = format!("\n  {name}:\n");
    let start = jobs
        .find(&header)
        .unwrap_or_else(|| panic!("the workflow defines the `{name}` job"))
        + 1;
    let mut out = Vec::new();
    for line in jobs[start..].lines() {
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

// Verifies: gh #746 - the two workflow facts whose loss reintroduces the bug:
// a manual run on a branch would attest the branch, and a finished release
// would be silently overwritten.
#[test]
fn publish_takes_the_tag_from_the_run_and_not_from_an_input() {
    let workflow = read(".github/workflows/publish.yml");
    assert!(
        !workflow.contains("release-tag"),
        "publish.yml must not accept a tag input; the run itself is on the tag"
    );
    for line in workflow.lines() {
        assert!(
            !line.trim_start().starts_with("ref:"),
            "no checkout may override the ref: the attestation records the run's commit: {line}"
        );
    }
    let tag_lines: Vec<&str> = workflow
        .lines()
        .filter(|line| line.trim_start().starts_with("RELEASE_TAG:"))
        .collect();
    assert!(!tag_lines.is_empty(), "the release job names the tag");
    for line in tag_lines {
        assert!(
            line.ends_with("${{ github.ref_name }}"),
            "RELEASE_TAG comes from the run's ref: {line}"
        );
    }
}

// Verifies: gh #746 - every publishing job waits for the tag check, the
// registry steps are skipped when replacing, and the upload asks the script
// whether the tag is still here.
#[test]
fn every_publish_job_waits_for_the_tag_check() {
    let workflow = read(".github/workflows/publish.yml");
    for name in ["publish", "artifacts", "release"] {
        let text = job(&workflow, name);
        assert!(
            text.contains("needs:") && text.contains("check"),
            "the `{name}` job must wait for the `check` job"
        );
    }
    let publish = job(&workflow, "publish");
    assert!(
        publish.contains("Publish the OCI artifacts")
            && publish.contains("if: ${{ inputs.replace != true && inputs.dry-run != true }}"),
        "the registry publish step is skipped when replacing files or in a dry run"
    );
    let tag_step = workflow
        .find("bash scripts/release-check.sh tag")
        .expect("the tag-unmoved step exists");
    let upload = workflow
        .find("gh release upload \"$RELEASE_TAG\" dist/*")
        .expect("the upload step exists");
    assert!(
        tag_step < upload,
        "the tag-moved check must run before the release upload"
    );
}

#[cfg(unix)]
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

#[cfg(unix)]
impl Run {
    fn assert_ok(&self, label: &str) {
        assert_eq!(
            self.code,
            Some(0),
            "{label}: stdout:\n{}\nstderr:\n{}",
            self.stdout,
            self.stderr
        );
    }

    fn assert_refused(&self, label: &str, needle: &str) {
        assert_eq!(self.code, Some(1), "{label}: stderr:\n{}", self.stderr);
        assert!(
            self.stderr.contains(needle),
            "{label}: stderr must name {needle:?}:\n{}",
            self.stderr
        );
    }
}

#[cfg(unix)]
fn run(mode: &str, env: &[(&str, &str)], stubs: &[(&str, &str)]) -> Run {
    use std::os::unix::fs::PermissionsExt as _;

    let scratch = lca_testkit::ScratchDir::new(&format!("746-{mode}"));
    let bin = scratch.join("bin");
    std::fs::create_dir_all(&bin).expect("create stub bin");
    for (name, body) in stubs {
        let path = bin.join(name);
        std::fs::write(&path, body).expect("write stub");
        let mut perms = std::fs::metadata(&path).expect("stat stub").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod stub");
    }
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = std::process::Command::new("bash");
    cmd.arg(root().join("scripts/release-check.sh"))
        .arg(mode)
        .env("PATH", path);
    // GitHub's own variables and the replace flag must come only from the test.
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy();
        if key.starts_with("GITHUB_") || key == "REPLACE" {
            cmd.env_remove(key.as_ref());
        }
    }
    cmd.env("GITHUB_REPOSITORY", "test/repo");
    cmd.env("GITHUB_OUTPUT", scratch.join("github-output"));
    for (key, value) in env {
        cmd.env(key, value);
    }
    let output = cmd.output().expect("run scripts/release-check.sh");
    Run {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[cfg(unix)]
const GH_HAS_SHA: &str = "#!/bin/sh\necho artifacts.sha256\n";
#[cfg(unix)]
const GH_ONLY_SKILLS: &str = "#!/bin/sh\necho skills-abi-0.7.zip\n";

// Verifies: gh #746 - the run's ref must be a tag, and the tag must match the
// crate version the binary prints.
#[test]
#[cfg(unix)]
fn a_publish_run_on_a_branch_is_refused() {
    let out = run(
        "ci",
        &[("GITHUB_REF_TYPE", "branch"), ("GITHUB_REF_NAME", "main")],
        &[("gh", GH_HAS_SHA)],
    );
    out.assert_refused("branch run", "--ref vX.Y.Z");
}

// Verifies: gh #746 - a tag that disagrees with Cargo.toml would ship a binary
// printing another version, so the run stops before building.
#[test]
#[cfg(unix)]
fn a_tag_that_is_not_the_crate_version_is_refused() {
    let version = crate_version();
    let out = run(
        "ci",
        &[("GITHUB_REF_TYPE", "tag"), ("GITHUB_REF_NAME", "v0.0.1")],
        &[("gh", GH_ONLY_SKILLS)],
    );
    out.assert_refused("version mismatch", "v0.0.1");
    assert!(
        out.stderr.contains(&version),
        "stderr must name both versions:\n{}",
        out.stderr
    );
}

// Verifies: gh #746 - `artifacts.sha256` is the sign that a release is
// finished; over it needs `replace=true`. A release with only the archive is
// an interrupted run and may repeat without replace.
#[test]
#[cfg(unix)]
fn a_finished_release_is_not_overwritten_without_replace() {
    let tag = format!("v{}", crate_version());
    let env = [
        ("GITHUB_REF_TYPE", "tag"),
        ("GITHUB_REF_NAME", tag.as_str()),
    ];
    run("ci", &env, &[("gh", GH_HAS_SHA)]).assert_refused("finished release", "replace=true");

    let with_replace = [
        ("GITHUB_REF_TYPE", "tag"),
        ("GITHUB_REF_NAME", tag.as_str()),
        ("REPLACE", "true"),
    ];
    run("ci", &with_replace, &[("gh", GH_HAS_SHA)]).assert_ok("replace");

    run("ci", &env, &[("gh", GH_ONLY_SKILLS)]).assert_refused("any public release", "replace=true");
}

#[cfg(unix)]
const GIT_STUB: &str = r#"#!/bin/sh
if [ "$1" = "rev-parse" ]; then
    echo "$STUB_BUILT"
    exit 0
fi
if [ "$1" = "ls-remote" ]; then
    printf '%s\trefs/tags/%s\n' "$STUB_REMOTE" "$GITHUB_REF_NAME"
    printf '%s\trefs/tags/%s^{}\n' "$STUB_REMOTE" "$GITHUB_REF_NAME"
    exit 0
fi
exit 1
"#;

// Verifies: gh #746 - a tag moved while the run was building stops the upload;
// an annotated tag's peeled commit is the one compared.
#[test]
#[cfg(unix)]
fn a_tag_that_moved_during_the_build_stops_the_upload() {
    let tag = format!("v{}", crate_version());
    let built = "1111111111111111111111111111111111111111";
    let moved = "2222222222222222222222222222222222222222";
    let base = [
        ("GITHUB_REF_TYPE", "tag"),
        ("GITHUB_REF_NAME", tag.as_str()),
    ];

    let env = [
        base[0],
        base[1],
        ("STUB_BUILT", built),
        ("STUB_REMOTE", moved),
    ];
    run("tag", &env, &[("git", GIT_STUB)]).assert_refused("moved tag", built);

    let env = [
        base[0],
        base[1],
        ("STUB_BUILT", moved),
        ("STUB_REMOTE", moved),
    ];
    run("tag", &env, &[("git", GIT_STUB)]).assert_ok("tag did not move");
}
