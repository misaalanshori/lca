//! Gh #631: a failed git fetch leaves no half-cloned directory behind.
//!
//! The scratch checkout is the partial state a stalled or failing clone
//! produces; it is owned by a `Drop` guard so every path out removes it, and one
//! row per file keeps the `lca-git-<pid>-*` scan below unambiguous.
//!
//! Two failures, because they lose the directory in different places: a clone
//! that succeeds and a checkout that does not (git wrote the whole checkout),
//! and a clone stopped at the ceiling (git was still writing it).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::time::Duration;

/// Every scratch directory this process made for a git fetch, sorted.
fn scratch_dirs() -> Vec<String> {
    let prefix = format!("lca-git-{}-", std::process::id());
    let mut names: Vec<String> = std::fs::read_dir(std::env::temp_dir())
        .expect("read the temp directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(&prefix))
        .collect();
    names.sort();
    names
}

/// A local repo with one commit, so a checkout can be asked for a rev that does
/// not exist (the fail-fast shape).
fn fixture_repo() -> std::path::PathBuf {
    let root = lca_testkit::scratch_path("lca-git-clone-failure");
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("repo");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?}: {:?}", out.stderr);
    };
    git(&["init", "-q"]);
    std::fs::write(
        dir.join("extension.toml"),
        "name = \"word-count\"\nversion = \"1.0.0\"\nabi = \"0.6\"\nworlds = [\"tool\"]\n",
    )
    .expect("manifest");
    std::fs::write(dir.join("word-count.wasm"), b"v1-bytes").expect("component");
    git(&["add", "."]);
    git(&["commit", "-qm", "v1"]);
    dir
}

// Verifies: gh #631 - a failing fetch leaves no directory, in the two shapes the
// scratch checkout can be lost in: a clone that succeeded and a checkout that
// did not (its whole tree is on disk), and a clone stopped at the ceiling (git
// was still writing it). The guard, not the caller, is what removes it.
#[test]
fn a_failed_clone_leaves_no_directory() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skip: git is not installed");
        return;
    }
    let repo = fixture_repo();
    let before = scratch_dirs();

    // (a) Clone fine, checkout refuses: every byte git wrote must go.
    let source = format!("git+{}#no-such-rev", repo.display());
    let err = lca_registry::resolve_git(&source).expect_err("the checkout cannot succeed");
    assert!(
        matches!(err, lca_registry::Error::Fetch(_)),
        "a fetch error, not a validation one: {err}"
    );
    assert_eq!(
        scratch_dirs(),
        before,
        "the failed checkout left a partial clone behind"
    );

    // (b) The ceiling stops a clone mid-write: nothing half-written survives.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
    let address = listener.local_addr().expect("the bound address");
    // Long enough for git to start and connect on every platform (see
    // `git_helper_timeout.rs`: 400 ms was shorter than a cold Windows start).
    let err = lca_registry::resolve_git_within(
        &format!("git+http://{address}/pack.git"),
        Duration::from_secs(5),
    )
    .expect_err("a server that never answers cannot produce a package");
    assert!(err.to_string().contains("timed out"), "{err}");
    assert_eq!(
        scratch_dirs(),
        before,
        "the timed-out clone left a partial checkout behind"
    );
}
