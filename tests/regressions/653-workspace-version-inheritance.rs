//! Gh #653: `lca-debug` pinned `version = "0.6.0"` while every other workspace
//! crate inherits the workspace version (`version.workspace = true`, currently
//! 0.7.0). `docs/release-policy.md`'s "Three version numbers" says the others
//! carry the workspace version and move together, so a literal pin is drift that
//! the next release bump would miss.
//!
//! Verifies: gh #653, docs/release-policy.md "Three version numbers".

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

// Verifies: gh #653 - every workspace crate under crates/ and extensions/
// inherits the workspace version, and none pins a literal version.
#[test]
fn every_workspace_crate_inherits_the_workspace_version() {
    let root = root();
    let mut checked = 0usize;
    for group in ["crates", "extensions"] {
        for entry in std::fs::read_dir(root.join(group))
            .expect("workspace member directory")
            .flatten()
        {
            let manifest_path = entry.path().join("Cargo.toml");
            if !manifest_path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let manifest = std::fs::read_to_string(&manifest_path).expect("read manifest");
            assert!(
                manifest
                    .lines()
                    .any(|line| line.trim() == "version.workspace = true"),
                "{group}/{name} must inherit the workspace version"
            );
            assert!(
                !manifest
                    .lines()
                    .any(|line| line.trim_start().starts_with("version =")),
                "{group}/{name} pins a literal version:\n{manifest}"
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 20,
        "the walk saw only {checked} workspace crates"
    );
    let debug =
        std::fs::read_to_string(root.join("crates/lca-debug/Cargo.toml")).expect("debug manifest");
    assert!(
        debug.contains("version.workspace = true"),
        "lca-debug inherits the workspace version"
    );
}
