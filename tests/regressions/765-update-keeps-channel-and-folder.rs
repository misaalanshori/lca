//! Gh #765: `lca update` replaces the program that runs, on its own channel.
//!
//! The rows pin the decisions and the installer arguments without a network:
//! `latest_from` reads both feeds, `is_newer` handles a pre-release build, and
//! `install_target` refuses what the installer cannot replace.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lca_cli::update::{Latest, install_target};
use serde_json::json;
use std::path::Path;

fn exe_name() -> &'static str {
    if cfg!(windows) { "lca.exe" } else { "lca" }
}

// Verifies: gh #765 - an unstable build is compared with the unstable release.
#[test]
fn an_unstable_build_is_compared_with_the_unstable_release() {
    let same = "Built from commit `1234567aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa`.\n";
    let other = "Built from commit `89abcdeaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa`.\n";
    let feed = |notes: &str| json!({"body": notes});

    let current = lca_cli::update::latest_from("0.7.0.b1234567", &feed(same)).expect("feed");
    assert_eq!(
        current,
        Latest {
            label: "unstable b1234567".to_string(),
            newer: Some(false),
            notes: "the unstable channel has no release notes; changes: https://github.com/misaalanshori/lca/compare/1234567...1234567".to_string(),
        },
        "the same commit is current"
    );

    let newer = lca_cli::update::latest_from("0.7.0.b1234567", &feed(other)).expect("feed");
    assert_eq!(newer.label, "unstable b89abcde");
    assert_eq!(newer.newer, Some(true));
    assert!(
        newer.notes.contains("compare/1234567...89abcde"),
        "the notes link the changelog range: {}",
        newer.notes
    );

    let unknown =
        lca_cli::update::latest_from("0.7.0.b1234567", &feed("no commit line")).expect("feed");
    assert_eq!(unknown.label, "unstable");
    assert_eq!(unknown.newer, None, "an old release page says nothing");
}

// Verifies: gh #765 - a release build is compared with the newest release,
// including a pre-release build once its release exists.
#[test]
fn a_release_build_is_compared_with_the_newest_release() {
    let feed = |tag: &str| json!({"tag_name": tag, "body": ""});
    let release = lca_cli::update::latest_from("0.7.0", &feed("v0.7.0")).expect("feed");
    assert_eq!(release.label, "v0.7.0");
    assert_eq!(release.newer, Some(false));
    let newer = lca_cli::update::latest_from("0.7.0", &feed("v0.8.0")).expect("feed");
    assert_eq!(newer.newer, Some(true));
    let pre = lca_cli::update::latest_from("0.8.0-rc.1", &feed("v0.8.0")).expect("feed");
    assert_eq!(pre.newer, Some(true), "a release replaces its pre-release");
}

fn quote(path: &Path) -> String {
    let text = path.display().to_string();
    if cfg!(windows) {
        format!("'{}'", text.replace('\'', "''"))
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

// Verifies: gh #765 - the installer gets the running program's folder, never
// edits PATH, and follows the channel; a folder with a space arrives intact.
#[test]
fn the_installer_gets_the_folder_and_the_channel() {
    let root = lca_testkit::ScratchDir::new("gh765-installer-args");
    let folder = root.join("tools dir");
    std::fs::create_dir_all(&folder).expect("folder");
    let receipt = root.join("receipt");
    let script = if cfg!(windows) {
        format!(
            "param([string]$InstallDir, [switch]$NoPath, [switch]$Unstable)\r\nSet-Content -LiteralPath {} -Value @($InstallDir, $NoPath.IsPresent, $Unstable.IsPresent) -Encoding Ascii\r\n",
            quote(&receipt)
        )
    } else {
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\n", quote(&receipt))
    };
    let target = lca_cli::update::InstallTarget {
        folder: folder.clone(),
        unstable: false,
    };
    lca_cli::update::run_installer(script.as_bytes(), &target).expect("installer runs");
    let text = std::fs::read_to_string(&receipt).expect("receipt");
    if cfg!(windows) {
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            vec![
                folder.display().to_string(),
                "True".to_string(),
                "False".to_string()
            ]
        );
    } else {
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            vec![
                "--install-dir",
                folder.to_str().expect("folder is utf-8"),
                "--no-path"
            ]
        );
    }

    let target = lca_cli::update::InstallTarget {
        folder: folder.clone(),
        unstable: true,
    };
    lca_cli::update::run_installer(script.as_bytes(), &target).expect("installer runs");
    let text = std::fs::read_to_string(&receipt).expect("receipt");
    if cfg!(windows) {
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            vec![
                folder.display().to_string(),
                "True".to_string(),
                "True".to_string()
            ]
        );
    } else {
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            vec![
                "--install-dir",
                folder.to_str().expect("folder is utf-8"),
                "--no-path",
                "--unstable"
            ]
        );
    }
}

// Verifies: gh #765 - a cargo build and a program with another name are
// refused with the one-line command that installs lca beside it.
#[test]
fn a_local_build_and_a_renamed_program_are_refused() {
    let root = lca_testkit::ScratchDir::new("gh765-install-target");
    let local = root.join("local");
    std::fs::create_dir_all(&local).expect("folder");
    std::fs::write(local.join(".cargo-lock"), b"").expect("lock");
    let local_exe = local.join(exe_name());
    std::fs::write(&local_exe, b"").expect("exe");
    let err = install_target(&local_exe, "0.7.0").expect_err("local build is refused");
    assert!(err.contains("is a local build"), "{err}");
    assert!(
        err.contains("install.sh") || err.contains("install.ps1"),
        "the refusal names the way out: {err}"
    );

    let normal = root.join("normal");
    std::fs::create_dir_all(&normal).expect("folder");
    let renamed = normal.join(if cfg!(windows) {
        "lca-other.exe"
    } else {
        "lca-other"
    });
    std::fs::write(&renamed, b"").expect("exe");
    let err = install_target(&renamed, "0.7.0").expect_err("renamed program is refused");
    assert!(
        err.contains("the installer writes a file called lca"),
        "{err}"
    );
    assert!(
        err.contains("install.sh") || err.contains("install.ps1"),
        "the refusal names the way out: {err}"
    );

    let good = normal.join(exe_name());
    std::fs::write(&good, b"").expect("exe");
    let target = install_target(&good, "0.7.0").expect("normal install is accepted");
    #[cfg(windows)]
    let expected = normal.clone();
    #[cfg(not(windows))]
    let expected = normal.canonicalize().expect("canonical");
    assert_eq!(target.folder, expected);
    assert!(!target.unstable);
}

#[cfg(unix)]
// Verifies: gh #765 - a link leads to the file it names, so the installer
// replaces the real program and not the link.
#[test]
fn a_link_leads_to_the_file_it_names() {
    let root = lca_testkit::ScratchDir::new("gh765-install-link");
    let real = root.join("real");
    std::fs::create_dir_all(&real).expect("folder");
    let exe = real.join("lca");
    std::fs::write(&exe, b"").expect("exe");
    let links = root.join("links");
    std::fs::create_dir_all(&links).expect("folder");
    let link = links.join("lca");
    std::os::unix::fs::symlink(&exe, &link).expect("symlink");
    let target = install_target(&link, "0.7.0.b1234567").expect("link resolves");
    assert_eq!(target.folder, real.canonicalize().expect("canonical"));
    assert!(target.unstable);
}
