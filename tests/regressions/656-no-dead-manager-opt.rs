//! Gh #656: `McpCli::manager_opt` was a `pub` "tests' seam" with zero callers in
//! the workspace. The verbs already reach the manager through the private
//! `manager()`; the dead getter only widened the API surface and misled future
//! test authors.
//!
//! Verifies: gh #656.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "target") {
                continue;
            }
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

// Verifies: gh #656 - the dead `manager_opt` getter is gone and `manager()` stays.
#[test]
fn the_dead_manager_opt_getter_is_gone_and_manager_remains() {
    let cli = std::fs::read_to_string(root().join("crates/lca-mcp/src/cli.rs"))
        .expect("lca-mcp cli.rs is readable");
    assert!(
        !cli.contains("manager_opt"),
        "the dead manager_opt getter is removed from cli.rs"
    );
    assert!(
        cli.contains("fn manager(&self) -> Result<&McpManager, String>"),
        "the verbs' manager() stays intact"
    );
    let mut files = Vec::new();
    rust_files(&root().join("crates"), &mut files);
    rust_files(&root().join("extensions"), &mut files);
    for file in files {
        let text = std::fs::read_to_string(&file).expect("read source");
        assert!(
            !text.contains("manager_opt"),
            "{} still names manager_opt",
            file.display()
        );
    }
}
