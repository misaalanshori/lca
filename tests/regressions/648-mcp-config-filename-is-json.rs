//! Gh #648: `docs/mcp.md` called the MCP configuration file `mcp.toml`; the
//! reader's first instruction then pointed at a file nothing reads. The real
//! names are `~/.lca/mcp.json` and `<project>/.lca/mcp.json` (config.rs).
//!
//! The guard scans the docs and the code trees for the stray name, so the
//! wrong filename cannot return to a guide, a comment or an ADR.
//!
//! Verifies: gh #648.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn text_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "target") {
                continue;
            }
            text_files(&path, out);
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext, "md" | "rs" | "toml"))
        {
            out.push(path);
        }
    }
}

// Verifies: gh #648 - the MCP config filename is `mcp.json` everywhere, and the
// wrong `mcp.toml` name appears in no doc, source or manifest in the tree.
#[test]
fn the_mcp_config_filename_is_mcp_json_everywhere() {
    let mcp_doc = std::fs::read_to_string(root().join("docs/mcp.md")).expect("docs/mcp.md");
    assert!(
        mcp_doc.contains("`mcp.json` names the server"),
        "docs/mcp.md's bridge bullet names mcp.json"
    );

    let mut files = Vec::new();
    for dir in ["docs", "crates", "extensions"] {
        text_files(&root().join(dir), &mut files);
    }
    assert!(files.len() > 50, "the walk saw only {} files", files.len());
    for file in files {
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(_) => continue,
        };
        assert!(
            !text.contains("mcp.toml"),
            "{} still names the nonexistent mcp.toml",
            file.display()
        );
    }
}
