//! Gh #770 part 1: the installed component is checked against the lockfile
//! digest at load, not only at install. A changed file answers
//! `Error::DigestMismatch` instead of being loaded silently.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_registry::{Error, InstallTree};

const COMPONENT: &[u8] = include_bytes!("../../extensions/conformance/fixtures/tool-world.wasm");
const MANIFEST: &str = r#"name = "conformance"
version = "0.1.0"
abi = "0.7"
worlds = ["tool"]
"#;

// Verifies: FR-DIST-10, gh #770 - install a fixture, flip one byte, and reading the
// component refuses it as a digest mismatch (FR-DIST-10).
#[test]
fn a_component_changed_after_install_is_refused() {
    let root = lca_testkit::scratch_path("gh770-digest-check");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let pkg = root.join("pkg");
    std::fs::create_dir_all(&pkg).expect("mkdir pkg");
    std::fs::write(pkg.join("extension.toml"), MANIFEST).expect("manifest");
    let component = pkg.join("conformance.wasm");
    std::fs::write(&component, COMPONENT).expect("component");
    let resolved = lca_registry::resolve_local(&component, None).expect("resolves");
    let tree = InstallTree::new(root.join("extensions"));
    let entry = tree.install(resolved).expect("installs");

    let bytes = tree
        .component("conformance", &entry.digest)
        .expect("the untouched file verifies");
    assert_eq!(bytes, COMPONENT);

    let installed = tree.component_path("conformance", &entry.digest);
    let mut changed = std::fs::read(&installed).expect("read installed");
    changed[0] ^= 0xff;
    std::fs::write(&installed, changed).expect("tamper");

    match tree.component("conformance", &entry.digest) {
        Err(Error::DigestMismatch { expected, actual }) => {
            assert_eq!(expected, entry.digest);
            assert_ne!(actual, entry.digest);
        }
        other => panic!("a changed component must be a DigestMismatch, got {other:?}"),
    }
}
