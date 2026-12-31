//! Gh #748: a run that ships nothing cannot cancel an unstable release.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

fn workflow() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/unstable.yml");
    std::fs::read_to_string(&path).expect("read unstable.yml")
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let at = text.find(start).expect("start marker") + start.len();
    let stop = text[at..].find(end).expect("end marker") + at;
    &text[at..stop]
}

fn no_space(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

// Verifies: gh #748 - only a run that ships enters the concurrency group, no
// run is cancelled, and the group condition and the ready condition are one
// text.
#[test]
fn a_skipped_unstable_run_cannot_cancel_a_build() {
    let yaml = workflow();
    assert!(
        !yaml.contains("cancel-in-progress: true"),
        "no run cancels another"
    );
    assert!(
        yaml.contains("cancel-in-progress: false"),
        "the group waits instead"
    );
    let group = no_space(between(
        &yaml,
        "concurrency:\n  group: >-\n",
        "  cancel-in-progress:",
    ));
    let ready = between(&yaml, "\n  ready:\n", "\n  extensions:\n");
    let ready_if = no_space(between(ready, "if: >-\n", "    runs-on:"));
    let group_inner = group
        .strip_prefix("${{")
        .and_then(|text| text.strip_suffix("}}"))
        .expect("group is an expression");
    let ready_inner = ready_if
        .strip_prefix("${{")
        .and_then(|text| text.strip_suffix("}}"))
        .expect("ready if is an expression");
    let condition = group_inner
        .strip_prefix('(')
        .and_then(|text| text.split_once(")&&'unstable-line'"))
        .map(|(inner, _)| inner)
        .unwrap_or(group_inner);
    assert_eq!(
        condition, ready_inner,
        "the condition inside the group and the one on ready are the same text"
    );
    assert_eq!(
        &group_inner[condition.len() + 2..],
        "&&'unstable-line'||format('unstable-skipped-{0}',github.run_id)",
        "the shipping branch keeps the shared group and skipped runs get their own"
    );
    for piece in [
        "conclusion=='success'",
        "event=='push'",
        "head_repository.full_name==github.repository",
        "github.ref=='refs/heads/main'",
        "format('unstable-skipped-{0}',github.run_id)",
    ] {
        assert!(
            group.contains(piece),
            "the condition names {piece}: {group}"
        );
    }
}

// Verifies: gh #748 - every job that builds or ships waits for the ready check.
#[test]
fn every_unstable_job_waits_for_the_ready_check() {
    let yaml = workflow();
    for (start, end) in [
        ("\n  extensions:\n", "\n  artifacts:\n"),
        ("\n  artifacts:\n", "\n  release:\n"),
    ] {
        let job = between(&yaml, start, end);
        let needs_ready = if start.contains("extensions") {
            job.contains("needs: [ready, artifacts]")
        } else {
            job.contains("needs: ready")
        };
        assert!(needs_ready, "{start} waits for ready");
        assert!(
            job.contains("if: ${{ needs.ready.outputs.build == 'true' }}"),
            "{start} builds only when ready says true"
        );
    }
}

// Verifies: gh #748 - the notes name the built commit only after the uploaded
// files matched that build's digests.
#[test]
fn the_released_commit_is_written_only_after_the_files_were_compared() {
    let yaml = workflow();
    let compared = yaml
        .find("[ \"$have\" = \"$want\" ]")
        .expect("the digest comparison exists");
    let written = compared
        + yaml[compared..]
            .find("Built from commit")
            .expect("the notes name the commit after the comparison");
    assert!(
        compared < written,
        "the commit line comes after the comparison"
    );
}

#[cfg(unix)]
fn run_step(script: &Path, cwd: &Path, bin: &Path, sha: &str, output: &Path) -> String {
    use std::os::unix::fs::PermissionsExt as _;
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let result = std::process::Command::new("bash")
        .arg(script)
        .current_dir(cwd)
        .env("PATH", path)
        .env("BUILD_SHA", sha)
        .env("GITHUB_OUTPUT", output)
        .output()
        .expect("run newer step");
    assert!(
        result.status.success(),
        "step failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mode = std::fs::metadata(output).expect("output written");
    assert!(mode.len() > 0);
    let _ = (mode.permissions().mode(),);
    std::fs::read_to_string(output).expect("read GITHUB_OUTPUT")
}

// Verifies: gh #748 - an older commit skips itself, the released commit and
// notes without a commit line both build.
#[cfg(unix)]
#[test]
fn an_older_commit_does_not_replace_a_newer_release() {
    use std::os::unix::fs::PermissionsExt as _;
    let yaml = workflow();
    let block = between(&yaml, "      - id: newer\n", "\n\n  extensions:\n");
    let start = block.find("        run: |\n").expect("run block") + "        run: |\n".len();
    let mut script_text = String::new();
    for line in block[start..].lines() {
        if let Some(rest) = line.strip_prefix("          ") {
            script_text.push_str(rest);
            script_text.push('\n');
        } else {
            break;
        }
    }
    let root = lca_testkit::ScratchDir::new("gh748-ready");
    let script = root.join("newer.sh");
    std::fs::write(&script, script_text).expect("write step script");

    let git = |args: &[&str]| {
        let result = std::process::Command::new("git")
            .arg("-c")
            .arg("user.name=test")
            .arg("-c")
            .arg("user.email=test@example.invalid")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("run git");
        assert!(result.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&result.stdout).trim().to_string()
    };
    git(&["init", "-q"]);
    std::fs::write(root.join("file"), "one").expect("write");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "one"]);
    let first = git(&["rev-parse", "HEAD"]);
    std::fs::write(root.join("file"), "two").expect("write");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "two"]);
    let second = git(&["rev-parse", "HEAD"]);

    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    let gh = bin.join("gh");
    let notes = |commit: Option<&str>| {
        let mut body = "Rolling pre-release.\n".to_string();
        if let Some(commit) = commit {
            body.push_str(&format!("\nBuilt from commit `{commit}`.\n"));
        }
        let text = format!("#!/bin/sh\ncat <<'EOF'\n{body}EOF\n");
        std::fs::write(&gh, text).expect("write stub gh");
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).expect("chmod gh");
    };
    let output = root.join("output");
    let _ = std::fs::remove_file(&output);

    notes(Some(&second));
    let saw_older = run_step(&script, &root, &bin, &first, &output);
    assert!(
        saw_older.contains("build=false"),
        "an older commit skips itself: {saw_older}"
    );
    let _ = std::fs::remove_file(&output);
    let same = run_step(&script, &root, &bin, &second, &output);
    assert!(
        same.contains("build=true"),
        "the released commit builds: {same}"
    );
    let _ = std::fs::remove_file(&output);
    notes(None);
    let unknown = run_step(&script, &root, &bin, &first, &output);
    assert!(
        unknown.contains("build=true"),
        "notes without a commit line build: {unknown}"
    );
}
