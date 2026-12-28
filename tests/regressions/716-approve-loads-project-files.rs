//! Gh #716: session trust loads the same project files as stored trust, and
//! only the startup rule asks the narrow stored-trust question.
//!
//! Verifies: gh #716's two regression rows.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lca_cli::{CliFlags, apply_startup_trust};
use lca_permissions::GrantStore;

// Verifies: gh #716 - `--approve` reaches the same general trust question as a
// stored grant, writes nothing, and only the startup rule asks whether the
// trust was stored.
#[test]
fn session_trust_loads_what_stored_trust_loads() {
    let root = lca_testkit::scratch_path("lca-716-session-trust");
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("project");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let mut stored = GrantStore::open(&root.join("stored.json")).expect("stored open");
    stored.set_trusted(&dir, true).expect("store trust");
    let session_path = root.join("session.json");
    let mut session = GrantStore::open(&session_path).expect("session open");
    apply_startup_trust(
        &mut session,
        &dir,
        &CliFlags {
            approve: true,
            ..CliFlags::default()
        },
        "ask",
    );
    assert!(stored.is_trusted_here(&dir));
    assert!(session.is_trusted_here(&dir));
    assert!(stored.is_trust_stored(&dir));
    assert!(!session.is_trust_stored(&dir));
    assert!(!session_path.exists(), "--approve writes no grants file");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #716 - in production code `is_trust_stored(` is called only by
// the startup rule.
#[test]
fn only_the_startup_rule_asks_for_stored_trust() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("crates");
    let mut hits = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().and_then(|n| n.to_str()) == Some("src") {
                    stack.push(path);
                } else if path.components().all(|c| c.as_os_str() != "target") {
                    // A crate root: only descend into its src.
                    let src = path.join("src");
                    if src.is_dir() {
                        stack.push(path);
                    }
                }
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let text = std::fs::read_to_string(&path).expect("read source");
                if text.contains("is_trust_stored(") {
                    let rel = path
                        .strip_prefix(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    hits.push(rel);
                }
            }
        }
    }
    hits.sort();
    assert_eq!(
        hits,
        vec![
            "crates/lca-cli/src/trust.rs".to_string(),
            "crates/lca-permissions/src/trust.rs".to_string(),
        ],
        "only the startup rule asks the narrow stored question: {hits:?}"
    );
}
