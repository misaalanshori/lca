//! Gh #792: dot-leading patterns a POSIX shell could expand to `..` review.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

use std::path::PathBuf;

use lca_permissions::shell::workspace_scoped_on;

fn ws() -> PathBuf {
    PathBuf::from("/work/proj")
}

// Verifies: gh #792 - the four rows ask, and ordinary globs stay scoped.
#[test]
fn a_dot_pattern_that_can_become_the_parent_folder_reviews() {
    for c in [
        "cat .[.]/.[.]/.ssh/id_rsa",
        "rm -rf .?/other",
        "ls .*/",
        "echo x > .[.]/out",
    ] {
        assert!(!workspace_scoped_on(c, &ws(), &ws(), false), "{c}");
    }
    for c in ["ls src/*.rs", "ls .github/*", "rm -f *.log"] {
        assert!(workspace_scoped_on(c, &ws(), &ws(), false), "{c}");
    }
}
