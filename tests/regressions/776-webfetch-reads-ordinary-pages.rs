//! Gh #776: `webfetch` reads ordinary pages within its shipped computing
//! limit, converts with an Apache-2.0 library, and the licence check covers
//! the extension crates too.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

// Verifies: gh #776 - the shipped manifest asks for the fuel that covers the
// largest 1 MiB page the tool accepts, and the host honours it.
#[test]
fn the_shipped_limit_covers_the_largest_page() {
    let manifest = lca_ext_host::Manifest::parse(&read("extensions/webfetch/extension.toml"))
        .expect("the webfetch manifest parses");
    let limits = manifest.limits.expect("the manifest declares [limits]");
    assert_eq!(limits.fuel_per_call, 1_000_000_000);
}

// Verifies: gh #776 - both licence-check entry points cover the whole
// workspace (the root manifest alone missed every extension), and the GPL
// converter is gone.
#[test]
fn the_licence_check_covers_the_extensions() {
    let ci = read(".github/workflows/ci.yml");
    assert!(
        ci.contains("cargo deny --log-level warn --manifest-path ./Cargo.toml --workspace --all-features check"),
        "ci.yml's cargo-deny step must pass --workspace"
    );
    let deny = read(".github/workflows/deny.yml");
    assert!(
        deny.contains("--workspace --all-features"),
        "deny.yml's cargo-deny action must pass --workspace --all-features"
    );
    let lock = read("Cargo.lock");
    assert!(
        !lock.contains("name = \"html2md\""),
        "the GPL-3.0 converter must not be in the dependency graph"
    );
    let cargo = read("extensions/webfetch/Cargo.toml");
    assert!(cargo.contains("htmd"), "webfetch uses htmd");
    assert!(
        !cargo.contains("html2md"),
        "webfetch no longer uses html2md"
    );
}
