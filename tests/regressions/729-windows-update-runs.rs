//! Gh #729: `lca update` runs the installer it staged, on every platform.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

#[cfg(not(windows))]
fn quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

#[cfg(windows)]
fn quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

/// A script that writes its own path to `marker`, then optionally sleeps/waits
/// and exits with `code`.
fn marker_script(marker: &Path, code: i32, hold_ms: Option<u64>) -> String {
    let marker = quote(marker);
    #[cfg(windows)]
    {
        let hold = hold_ms
            .map(|ms| format!("Start-Sleep -Milliseconds {ms}; "))
            .unwrap_or_default();
        format!(
            "param([string]$InstallDir, [switch]$NoPath, [switch]$Unstable)\nSet-Content -LiteralPath {marker} -Value $PSCommandPath -Encoding Ascii; {hold}exit {code}"
        )
    }
    #[cfg(not(windows))]
    {
        let hold = hold_ms.map(|_| "sleep 1; ".to_string()).unwrap_or_default();
        format!("printf '%s' \"$0\" > {marker}; {hold}exit {code}")
    }
}

fn target(root: &Path) -> lca_cli::update::InstallTarget {
    lca_cli::update::InstallTarget {
        folder: root.to_path_buf(),
        unstable: false,
    }
}

/// Read the staged path the marker script wrote (PowerShell's Set-Content
/// ends the file with CRLF, which is not part of the path).
fn read_marker(path: &Path) -> PathBuf {
    PathBuf::from(
        std::fs::read_to_string(path)
            .expect("marker written")
            .trim()
            .to_string(),
    )
}

// Verifies: gh #729 - the staged installer keeps its `.ps1`/`.sh` extension,
// runs, and its temporary folder is removed afterwards.
#[test]
fn the_staged_installer_runs() {
    let root = lca_testkit::scratch_path("gh729-runs");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let marker = root.join("marker");
    let script = marker_script(&marker, 0, None);
    lca_cli::update::run_installer(script.as_bytes(), &target(&root))
        .expect("the staged script runs");
    let staged = read_marker(&marker);
    let name = staged
        .file_name()
        .and_then(|name| name.to_str())
        .expect("staged file name");
    let expected = if cfg!(windows) {
        "install.ps1"
    } else {
        "install.sh"
    };
    assert_eq!(
        name, expected,
        "the staged script has its platform extension"
    );
    assert!(!staged.exists(), "the staged script was removed");
    assert!(
        !staged.parent().expect("parent").exists(),
        "the staging folder was removed"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #729 - a failing installer reports the exit code and the
// one-liner, and leaves no staging folder behind.
#[test]
fn a_failing_installer_reports_its_code_and_leaves_nothing_behind() {
    let root = lca_testkit::scratch_path("gh729-fails");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let marker = root.join("marker");
    let script = marker_script(&marker, 3, None);
    let err = lca_cli::update::run_installer(script.as_bytes(), &target(&root))
        .expect_err("a non-zero exit is an error");
    assert!(
        err.contains("exited with code 3"),
        "the code is named: {err}"
    );
    let folder = root.display().to_string();
    if cfg!(windows) {
        assert!(
            err.contains(&format!("-InstallDir '{folder}'")) && err.contains("install.ps1"),
            "the fallback one-liner names the folder and installer: {err}"
        );
    } else {
        assert!(
            err.contains(&format!("--install-dir '{folder}'")) && err.contains("install.sh"),
            "the fallback one-liner names the folder and installer: {err}"
        );
    }
    let staged = read_marker(&marker);
    assert!(
        !staged.parent().expect("parent").exists(),
        "the staging folder is removed on failure"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #729 - two updates running at the same time stage in two
// different folders and remove both afterwards.
#[test]
fn two_updates_do_not_share_a_file() {
    let root = lca_testkit::scratch_path("gh729-concurrent");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let first = root.join("first");
    let second = root.join("second");
    let s1 = marker_script(&first, 0, Some(500));
    let s2 = marker_script(&second, 0, Some(500));
    let t1_target = target(&root);
    let t2_target = target(&root);
    let t1 = std::thread::spawn(move || lca_cli::update::run_installer(s1.as_bytes(), &t1_target));
    let t2 = std::thread::spawn(move || lca_cli::update::run_installer(s2.as_bytes(), &t2_target));
    t1.join().expect("thread one").expect("first update");
    t2.join().expect("thread two").expect("second update");
    let p1 = read_marker(&first);
    let p2 = read_marker(&second);
    assert_ne!(
        p1.parent().expect("first folder"),
        p2.parent().expect("second folder"),
        "two updates did not share a staging folder"
    );
    assert!(!p1.parent().expect("first folder").exists());
    assert!(!p2.parent().expect("second folder").exists());
    let _ = std::fs::remove_dir_all(&root);
}
