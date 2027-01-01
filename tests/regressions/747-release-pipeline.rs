//! Gh #747: a release is public only when it is complete, and its binaries
//! are the checked ones.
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

// Verifies: gh #747 - the release is created by the workflow only after every
// file exists, is signed, and the tag is still the built commit.
#[test]
fn the_release_is_created_only_after_every_file_exists() {
    let yaml = read(".github/workflows/publish.yml");
    let on = yaml.find("\non:\n").expect("on block") + "\non:\n".len();
    let end = yaml.find("\nenv:\n").expect("env block");
    assert!(
        !yaml[on..end].contains("\n  release:\n"),
        "publish.yml has no release trigger"
    );
    assert_eq!(
        yaml.matches("gh release create").count(),
        1,
        "the workflow creates the release itself, once"
    );
    let set_complete = yaml.find("The set is complete").expect("set check");
    let sign = yaml.find("Sign the artifacts").expect("attestation step");
    let tag_check = yaml
        .find("bash scripts/release-check.sh tag")
        .expect("tag check step");
    let create = yaml.find("gh release create").expect("release create");
    assert!(
        set_complete < create && sign < create && tag_check < create,
        "the release is created after the complete set, the signature and the tag check"
    );
    let release = job(&yaml, "release");
    for needed in ["check", "artifacts", "publish"] {
        assert!(
            release.contains(needed),
            "the release job waits for {needed}: {release}"
        );
    }
    assert!(release.contains("needs:"), "the release job has needs");
}

// Verifies: gh #747 - a dry run skips every step that publishes.
#[test]
fn a_dry_run_skips_every_step_that_publishes() {
    let yaml = read(".github/workflows/publish.yml");
    let release = job(&yaml, "release");
    assert!(
        release.contains("if: ${{ inputs.dry-run != true }}"),
        "the release job is skipped in a dry run"
    );
    let publish = job(&yaml, "publish");
    let condition = "if: ${{ inputs.replace != true && inputs.dry-run != true }}";
    assert_eq!(
        publish.matches(condition).count(),
        2,
        "both registry steps are skipped in a dry run"
    );
}

// Verifies: gh #747 - every published binary comes from the one build script,
// and publish.yml checks every target by rebuilding it elsewhere.
#[test]
fn every_published_binary_comes_from_the_shared_script() {
    let publish = read(".github/workflows/publish.yml");
    let unstable = read(".github/workflows/unstable.yml");
    assert!(
        publish.contains("scripts/release-build.sh"),
        "publish.yml builds through the shared script"
    );
    assert!(
        publish.contains("scripts/release-rebuild.sh"),
        "publish.yml rebuilds every target elsewhere"
    );
    assert!(
        unstable.contains("scripts/release-build.sh"),
        "unstable.yml builds through the shared script"
    );
    for (name, yaml) in [("publish.yml", &publish), ("unstable.yml", &unstable)] {
        for forbidden in [
            "cargo zigbuild",
            "cargo xwin build",
            "cargo build --release --target \"$target\"",
        ] {
            assert!(
                !yaml.contains(forbidden),
                "{name} must not contain `{forbidden}`"
            );
        }
    }
}

// Verifies: gh #747 - every action from outside GitHub is pinned to a commit.
#[test]
fn every_workflow_pins_outside_actions_to_a_commit() {
    let dir = root().join(".github/workflows");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("workflows directory")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("yml"))
        .collect();
    files.sort();
    let mut checked = 0;
    for file in files {
        let text = std::fs::read_to_string(&file).expect("read workflow");
        for (number, line) in text.lines().enumerate() {
            let line = line.trim_start();
            let rest = line
                .strip_prefix("- uses:")
                .or_else(|| line.strip_prefix("uses:"));
            let Some(rest) = rest else { continue };
            let value = rest.trim();
            if value.starts_with("actions/") || value.starts_with("./") {
                continue;
            }
            checked += 1;
            let fail =
                |why: &str| -> ! { panic!("{}:{}: {why}: {line}", file.display(), number + 1) };
            let Some((_, after_at)) = value.rsplit_once('@') else {
                fail("outside action without @");
            };
            if after_at.len() < 41 {
                fail("commit id is too short");
            }
            let sha = &after_at[..40];
            if !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                fail("commit id is not 40 hex digits");
            }
            let tail = &after_at[40..];
            let Some(version) = tail.strip_prefix(" # v") else {
                fail("missing ` # v<version>` comment");
            };
            if !version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                fail("version comment does not start with a digit");
            }
        }
    }
    assert!(checked > 0, "the workflows use outside actions");
}

#[cfg(unix)]
fn copy_scripts(root: &Path, names: &[&str]) {
    let scripts = root.join("scripts");
    std::fs::create_dir_all(&scripts).expect("scripts dir");
    for name in names {
        std::fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("scripts")
                .join(name),
            scripts.join(name),
        )
        .unwrap_or_else(|err| panic!("copy {name}: {err}"));
    }
}

#[cfg(unix)]
fn git(root: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-c")
        .arg("user.name=test")
        .arg("-c")
        .arg("user.email=test@example.invalid")
        .args(args)
        .current_dir(root)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[cfg(unix)]
fn init_repo(root: &Path) {
    git(root, &["init", "-q"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "initial"]);
}

#[cfg(unix)]
fn chmod_exec(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mut perms = std::fs::metadata(path).expect("stat").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("chmod");
}

#[cfg(unix)]
fn with_stub_path(bin: &Path) -> String {
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

// Verifies: gh #747 - the flags remap the checkout, cargo home and target
// folder in that order, and add /Brepro only for the Windows MSVC targets.
#[test]
#[cfg(unix)]
fn the_release_flags_hide_checkout_cargo_home_and_target_folder() {
    let scratch = lca_testkit::ScratchDir::new("gh747-flags");
    let root = scratch.path();
    copy_scripts(root, &["release-flags.sh"]);
    init_repo(root);
    let canonical = std::fs::canonicalize(root).expect("canonical root");
    let cargo_home = canonical.join("cargo-home");
    let target_dir = canonical.join("the-target");
    let run = |args: &[&str]| {
        let output = std::process::Command::new("bash")
            .arg(root.join("scripts/release-flags.sh"))
            .args(args)
            .current_dir(root)
            .env("CARGO_HOME", &cargo_home)
            .env("CARGO_TARGET_DIR", &target_dir)
            .output()
            .expect("run release-flags");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    let flags = run(&[]);
    // The checkout remap is the script's own `$PWD`, which keeps the logical
    // path (on macOS /var/... is not rewritten to /private/var/...).
    let expected = format!(
        "--remap-path-prefix={}=/src --remap-path-prefix={}=/cargo --remap-path-prefix={}=/out",
        root.display(),
        cargo_home.display(),
        target_dir.display()
    );
    assert_eq!(flags, expected);
    let windows = run(&["x86_64-pc-windows-msvc"]);
    assert_eq!(windows, format!("{expected} -Clink-arg=/Brepro"));
    let linux = run(&["x86_64-unknown-linux-musl"]);
    assert_eq!(linux, expected);
    let darwin = run(&["aarch64-apple-darwin"]);
    assert!(!darwin.contains("/Brepro"));
}

#[cfg(unix)]
fn write_cargo_stub(bin: &Path, body: &str) {
    std::fs::create_dir_all(bin).expect("bin dir");
    let path = bin.join("cargo");
    std::fs::write(&path, body).expect("write stub cargo");
    chmod_exec(&path);
}

#[cfg(unix)]
fn run_script(
    script: &Path,
    args: &[&str],
    cwd: &Path,
    bin: &Path,
    env: &[(&str, &str)],
) -> std::process::Output {
    let mut command = std::process::Command::new("bash");
    command
        .arg(script)
        .args(args)
        .current_dir(cwd)
        .env("PATH", with_stub_path(bin));
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().expect("run script")
}

#[cfg(unix)]
const WRITE_PWD_CARGO: &str = r#"#!/bin/sh
target=""
while [ $# -gt 0 ]; do
  if [ "$1" = "--target" ]; then shift; target="$1"; fi
  shift
done
tdir="${CARGO_TARGET_DIR:-target}"
mkdir -p "$tdir/$target/release"
if [ -n "${STUB_CONSTANT:-}" ]; then
  printf '%s\n' "$STUB_CONSTANT" > "$tdir/$target/release/lca"
else
  printf '%s\n' "$(pwd)" > "$tdir/$target/release/lca"
fi
"#;

// Verifies: gh #747 - a binary containing the builder's home folder is refused
// and the path is printed.
#[test]
#[cfg(unix)]
fn a_binary_that_contains_the_home_folder_is_refused() {
    let scratch = lca_testkit::ScratchDir::new("gh747-home");
    let root = scratch.path();
    copy_scripts(root, &["release-flags.sh", "release-build.sh"]);
    init_repo(root);
    let bin = root.join("bin");
    let stub = r#"#!/bin/sh
target=""
while [ $# -gt 0 ]; do
  if [ "$1" = "--target" ]; then shift; target="$1"; fi
  shift
done
tdir="${CARGO_TARGET_DIR:-target}"
mkdir -p "$tdir/$target/release"
printf '%s\n' "$HOME/x" > "$tdir/$target/release/lca"
"#;
    write_cargo_stub(&bin, stub);
    let out = run_script(
        &root.join("scripts/release-build.sh"),
        &["x86_64-apple-darwin", "out"],
        root,
        &bin,
        &[],
    );
    assert_eq!(out.status.code(), Some(1), "the build is refused");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let home = std::env::var("HOME").expect("HOME");
    assert!(
        stderr.contains(&format!("{home}/x")),
        "the path is printed: {stderr}"
    );
}

// Verifies: gh #747 - a rebuild that differs is refused and both files are kept;
// constant content passes.
#[test]
#[cfg(unix)]
fn a_rebuild_that_differs_is_refused_and_both_files_are_kept() {
    let scratch = lca_testkit::ScratchDir::new("gh747-rebuild");
    let root = scratch.path();
    copy_scripts(
        root,
        &["release-flags.sh", "release-build.sh", "release-rebuild.sh"],
    );
    init_repo(root);
    let bin = root.join("bin");
    write_cargo_stub(&bin, WRITE_PWD_CARGO);
    let target = "x86_64-apple-darwin";
    let first = root.join("first");
    // Keep the rebuild worktree out of the runner's HOME: a path under HOME
    // would trip release-build's own build-machine-path refusal first.
    let runner_temp = root.join("runner-temp");
    std::fs::create_dir_all(&runner_temp).expect("runner temp");
    let runner_temp = runner_temp.display().to_string();
    let build = run_script(
        &root.join("scripts/release-build.sh"),
        &[target, first.to_str().expect("utf8")],
        root,
        &bin,
        &[],
    );
    assert!(
        build.status.success(),
        "first build: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let rebuild = run_script(
        &root.join("scripts/release-rebuild.sh"),
        &[target, first.to_str().expect("utf8")],
        root,
        &bin,
        &[("RUNNER_TEMP", &runner_temp)],
    );
    assert_eq!(
        rebuild.status.code(),
        Some(1),
        "a differing rebuild is refused: {}",
        String::from_utf8_lossy(&rebuild.stderr)
    );
    let stderr = String::from_utf8_lossy(&rebuild.stderr);
    assert!(
        stderr.contains("differs when it is built in another folder"),
        "the refusal names the reason: {stderr}"
    );
    let differs = root.join("differs");
    let kept = std::fs::read_dir(&differs).expect("differs folder").count();
    assert_eq!(kept, 2, "both builds are kept in differs/");

    let second = root.join("same");
    std::fs::remove_file(root.join("differs/first-lca-x86_64-apple-darwin")).ok();
    let build = run_script(
        &root.join("scripts/release-build.sh"),
        &[target, second.to_str().expect("utf8")],
        root,
        &bin,
        &[("STUB_CONSTANT", "constant")],
    );
    assert!(build.status.success());
    let rebuild = run_script(
        &root.join("scripts/release-rebuild.sh"),
        &[target, second.to_str().expect("utf8")],
        root,
        &bin,
        &[("STUB_CONSTANT", "constant"), ("RUNNER_TEMP", &runner_temp)],
    );
    assert!(
        rebuild.status.success(),
        "constant content passes: {}",
        String::from_utf8_lossy(&rebuild.stderr)
    );
    let stdout = String::from_utf8_lossy(&rebuild.stdout);
    assert!(
        stdout.contains("is identical when it is built elsewhere"),
        "{stdout}"
    );
}

// Verifies: gh #747 - plan mode names the missing release-notes file before a
// tag is created.
#[test]
#[cfg(unix)]
fn the_plan_mode_names_what_is_missing_before_a_tag() {
    let scratch = lca_testkit::ScratchDir::new("gh747-plan");
    let root = scratch.path();
    copy_scripts(root, &["release-check.sh"]);
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace.package]\nversion = \"0.8.0\"\nedition = \"2024\"\n",
    )
    .expect("Cargo.toml");
    init_repo(root);
    let out = std::process::Command::new("bash")
        .arg(root.join("scripts/release-check.sh"))
        .args(["plan", "v0.8.0"])
        .current_dir(root)
        .env_remove("GITHUB_ACTIONS")
        .output()
        .expect("run release-check plan");
    assert_eq!(out.status.code(), Some(1), "plan refuses without notes");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("docs/releases/v0.8.0.md"),
        "the message names the file: {stderr}"
    );
}

#[cfg(unix)]
const GH_LATEST_STUB: &str = r#"#!/bin/sh
case "$*" in
  *"/releases/tags/"*) exit 1 ;;
  *"/releases/latest"*) echo v0.7.0; exit 0 ;;
  *) exit 1 ;;
esac
"#;

// Verifies: gh #747 - only the newest stable version becomes `latest`.
#[test]
#[cfg(unix)]
fn only_the_newest_stable_version_becomes_the_latest() {
    let scratch = lca_testkit::ScratchDir::new("gh747-newest");
    let root = scratch.path();
    copy_scripts(root, &["release-check.sh"]);
    std::fs::write(root.join("base"), "one\n").expect("base file");
    init_repo(root);
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    let gh = bin.join("gh");
    std::fs::write(&gh, GH_LATEST_STUB).expect("gh stub");
    chmod_exec(&gh);
    let cases = [
        ("v0.8.0", "0.8.0", "true"),
        ("v0.8.0-rc.1", "0.8.0-rc.1", "false"),
        ("v0.6.1", "0.6.1", "false"),
    ];
    for (tag, version, expected) in cases {
        std::fs::write(
            root.join("Cargo.toml"),
            format!("[workspace.package]\nversion = \"{version}\"\nedition = \"2024\"\n"),
        )
        .expect("Cargo.toml");
        let notes = root.join(format!("docs/releases/{tag}.md"));
        std::fs::create_dir_all(notes.parent().expect("parent")).expect("notes dir");
        std::fs::write(&notes, "notes\n").expect("notes file");
        let output = root.join(format!("output-{tag}"));
        let _ = std::fs::remove_file(&output);
        let result = std::process::Command::new("bash")
            .arg(root.join("scripts/release-check.sh"))
            .arg("ci")
            .current_dir(root)
            .env("PATH", with_stub_path(&bin))
            .env("GITHUB_REPOSITORY", "test/repo")
            .env("GITHUB_REF_TYPE", "tag")
            .env("GITHUB_REF_NAME", tag)
            .env("GITHUB_OUTPUT", &output)
            .env_remove("GITHUB_ACTIONS")
            .env_remove("DRY_RUN")
            .env_remove("REPLACE")
            .output()
            .expect("run release-check ci");
        assert!(
            result.status.success(),
            "{tag}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let written = std::fs::read_to_string(&output).expect("output written");
        assert_eq!(
            written.trim(),
            format!("newest={expected}"),
            "{tag} newest decision"
        );
    }
}

// Verifies: gh #747 - the NFR-24 backfill check still finds `### Fixed` in a
// changelog whose diff is much larger than a pipe buffer.
#[test]
#[cfg(unix)]
fn a_long_changelog_diff_still_finds_the_fixed_section() {
    let scratch = lca_testkit::ScratchDir::new("gh747-backfill");
    let root = scratch.path();
    copy_scripts(root, &["release-check.sh"]);
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace.package]\nversion = \"0.0.1\"\nedition = \"2024\"\n",
    )
    .expect("Cargo.toml");
    std::fs::create_dir_all(root.join("docs/releases")).expect("notes dir");
    std::fs::write(root.join("docs/releases/v0.0.1.md"), "notes\n").expect("notes");
    std::fs::write(root.join("CHANGELOG.md"), "# Changelog\n").expect("changelog");
    std::fs::create_dir_all(root.join("tests/regressions")).expect("regressions dir");
    init_repo(root);
    git(root, &["tag", "v0.0.1"]);
    let mut changelog = String::from("# Changelog\n\n## [0.0.2]\n\n### Fixed\n");
    for i in 0..6000 {
        changelog.push_str(&format!("- line {i:05} of the long fixed section\n"));
    }
    std::fs::write(root.join("CHANGELOG.md"), changelog).expect("changelog");
    git(root, &["add", "CHANGELOG.md"]);
    git(root, &["commit", "-q", "-m", "fixed section"]);
    let out = std::process::Command::new("bash")
        .arg(root.join("scripts/release-check.sh"))
        .args(["plan", "v0.0.1"])
        .current_dir(root)
        .env_remove("GITHUB_ACTIONS")
        .output()
        .expect("run release-check plan");
    assert_eq!(
        out.status.code(),
        Some(1),
        "plan refuses without a regression"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("tests/regressions/ gained no file"),
        "the message names the missing regression file: {stderr}"
    );
}

// Verifies: gh #747 - publish-extensions rehearses without publishing and
// does not move `latest` for a pre-release or an older patch.
#[test]
fn publish_extensions_has_a_dry_run_and_passes_newest() {
    let yaml = read(".github/workflows/publish-extensions.yml");
    assert!(
        yaml.contains("dry-run:"),
        "the workflow has the dry-run input"
    );
    assert!(yaml.contains("default: false"), "dry-run defaults to false");
    assert!(
        yaml.contains("NEWEST: ${{ steps.newest.outputs.newest }}"),
        "the push step receives NEWEST"
    );
    assert!(
        yaml.contains("bash scripts/release-check.sh newest"),
        "newest is computed by release-check.sh"
    );
    let push = yaml
        .find("bash scripts/publish-extensions.sh push")
        .expect("push step");
    let before = &yaml[..push];
    assert!(
        before.contains("if: ${{ inputs.dry-run != true }}"),
        "the push step is skipped in a dry run"
    );
}
