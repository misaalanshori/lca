//! Gh #652: `docs/abi-versioning.md` said WIT-package publishing "is tracked,
//! not implemented". No issue tracks it and no workflow publishes it, so the
//! sentence told a future maintainer to stop looking. The doc must state what is
//! true today: nothing publishes the package and no open issue tracks it.
//!
//! Verifies: gh #652.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

// Verifies: gh #652 - the ABI policy makes no false tracking claim and names the
// vendoring reality.
#[test]
fn the_abi_policy_makes_no_false_publishing_tracker_claim() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/abi-versioning.md");
    let text = std::fs::read_to_string(&path).expect("abi-versioning.md is readable");
    for stale in ["Publishing is tracked", "tracked, not implemented"] {
        assert!(
            !text.contains(stale),
            "docs/abi-versioning.md still claims `{stale}`"
        );
    }
    for honest in [
        "not published to a registry",
        "Publishing is not implemented and no open issue currently tracks it",
    ] {
        assert!(
            text.contains(honest),
            "docs/abi-versioning.md states `{honest}`"
        );
    }
}
