//! Gh #788: a cd that passed cannot let later commands escape.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::PathBuf;

#[cfg(unix)]
use lca_permissions::shell::workspace_scoped;
use lca_permissions::shell::{Reading, workspace_scoped_with};

fn ws() -> PathBuf {
    PathBuf::from("/work/proj")
}

// Verifies: gh #788 - a link in a folder reached by cd asks.
#[cfg(unix)]
#[test]
fn a_link_in_a_folder_reached_by_cd_reviews() {
    let root = lca_testkit::scratch_path("lca-shell-cd-link");
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("ws");
    std::fs::create_dir_all(ws.join("sub")).expect("mkdir");
    std::os::unix::fs::symlink(root.join("outside"), ws.join("sub/notes.txt")).expect("symlink");
    for command in [
        "cd sub && echo x | tee notes.txt",
        "cd sub && echo x > notes.txt",
        "chdir; ls Documents",
    ] {
        assert!(!workspace_scoped(command, &ws, &ws), "{command}");
    }
    assert!(workspace_scoped("cd sub && echo x > new.txt", &ws, &ws));
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #788 - a cd glued to the drive root asks.
#[test]
fn a_glued_cd_to_the_drive_root_reviews() {
    for reading in [Reading::Cmd, Reading::PowerShell] {
        assert!(!workspace_scoped_with(
            r"cd\",
            &ws(),
            &ws(),
            Some(reading),
            true
        ));
    }
}
