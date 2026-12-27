//! Gh #727: `ext update` sees a changed manifest or resource behind an
//! unchanged component.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

const V1: &str = r#"name = "word-count"
version = "1.0.0"
abi = "0.7"
worlds = ["tool"]
description = "Counts words."

[limits]
memory_mb = 64
"#;

fn setup(tag: &str, manifest: &str) -> (PathBuf, PathBuf, lca_registry::InstallTree) {
    let root = lca_testkit::scratch_path(tag);
    let _ = std::fs::remove_dir_all(&root);
    let pkg = root.join("pkg");
    std::fs::create_dir_all(&pkg).expect("mkdir pkg");
    std::fs::write(pkg.join("extension.toml"), manifest).expect("write manifest");
    let component = pkg.join("word-count.wasm");
    std::fs::write(&component, b"same-component-bytes").expect("write component");
    let tree = lca_registry::InstallTree::new(root.join("extensions"));
    tree.install(lca_registry::resolve_local(&component, None).expect("resolve v1"))
        .expect("install v1");
    (root, pkg, tree)
}

fn lock_file(tree: &lca_registry::InstallTree) -> (String, serde_json::Value) {
    let text = std::fs::read_to_string(tree.lockfile_path()).expect("lockfile");
    let value: serde_json::Value = serde_json::from_str(&text).expect("lockfile json");
    (text, value)
}

// Verifies: gh #727 - a release that changes only the manifest (same component
// bytes) is installed, and the lockfile records the new package identity while
// the component digest stays the same.
#[tokio::test]
async fn an_update_that_changes_only_the_manifest_is_applied() {
    let (root, pkg, tree) = setup("gh727-manifest-only", V1);
    let (_, before) = lock_file(&tree);
    let old_digest = before["extensions"]["word-count"]["digest"].clone();
    let old_package = before["extensions"]["word-count"]["package_digest"].clone();

    std::fs::write(
        pkg.join("extension.toml"),
        V1.replace("version = \"1.0.0\"", "version = \"1.0.1\"")
            .replace("memory_mb = 64", "memory_mb = 128"),
    )
    .expect("write v2 manifest");
    let code = lca_cli::ext::update_all(&tree).await;
    assert_eq!(code, 0, "update_all reports success");

    let installed = std::fs::read_to_string(tree.manifest_path("word-count")).expect("manifest");
    assert!(installed.contains("version = \"1.0.1\""));
    assert!(installed.contains("memory_mb = 128"));
    let (_, after) = lock_file(&tree);
    assert_eq!(after["extensions"]["word-count"]["version"], "1.0.1");
    assert_eq!(
        after["extensions"]["word-count"]["digest"], old_digest,
        "the component digest did not change"
    );
    assert_ne!(
        after["extensions"]["word-count"]["package_digest"], old_package,
        "the package digest moved with the manifest"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #727 - a release that changes only a resource (same component
// and manifest) is installed.
#[tokio::test]
async fn an_update_that_changes_only_a_resource_is_applied() {
    let manifest = V1.replace(
        "description = \"Counts words.\"",
        "description = \"Counts words.\"\nresources = [\"skills\"]",
    );
    let (root, pkg, _tree) = setup("gh727-resource-only", &manifest);
    let resource = pkg.join("resources/skills/demo/SKILL.md");
    std::fs::create_dir_all(resource.parent().expect("parent")).expect("mkdir");
    std::fs::write(&resource, b"v1 body").expect("write v1 resource");
    // Re-install so the initial tree carries the v1 resource.
    let component = pkg.join("word-count.wasm");
    let tree = lca_registry::InstallTree::new(root.join("extensions2"));
    tree.install(lca_registry::resolve_local(&component, None).expect("resolve v1"))
        .expect("install v1 with resource");
    let (_, before) = lock_file(&tree);
    let old_digest = before["extensions"]["word-count"]["digest"].clone();
    let old_package = before["extensions"]["word-count"]["package_digest"].clone();

    std::fs::write(&resource, b"v2 body").expect("write v2 resource");
    let code = lca_cli::ext::update_all(&tree).await;
    assert_eq!(code, 0, "update_all reports success");
    let installed = std::fs::read_to_string(
        tree.root()
            .join("word-count/resources/skills/demo/SKILL.md"),
    )
    .expect("installed resource");
    assert_eq!(installed, "v2 body");
    let (_, after) = lock_file(&tree);
    assert_eq!(
        after["extensions"]["word-count"]["digest"], old_digest,
        "the component digest did not change"
    );
    assert_ne!(
        after["extensions"]["word-count"]["package_digest"], old_package,
        "the package digest moved with the resource"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #727 - an entry without `package_digest` is compared by its
// installed files: an unchanged package writes nothing, and a manifest change
// installs and records the new field.
#[tokio::test]
async fn an_entry_without_a_package_digest_is_compared_by_its_files() {
    let (root, pkg, tree) = setup("gh727-old-entry", V1);
    let (_, mut lock) = lock_file(&tree);
    lock["extensions"]["word-count"]
        .as_object_mut()
        .expect("entry")
        .remove("package_digest");
    let text = serde_json::to_string_pretty(&lock).expect("lockfile json");
    std::fs::write(tree.lockfile_path(), &text).expect("write old lockfile");

    let code = lca_cli::ext::update_all(&tree).await;
    assert_eq!(code, 0);
    let (after_unchanged, _) = lock_file(&tree);
    assert_eq!(
        after_unchanged, text,
        "nothing is written when the files still match the resolved package"
    );

    std::fs::write(
        pkg.join("extension.toml"),
        V1.replace("version = \"1.0.0\"", "version = \"1.0.1\""),
    )
    .expect("write new manifest");
    let code = lca_cli::ext::update_all(&tree).await;
    assert_eq!(code, 0);
    let (_, updated) = lock_file(&tree);
    assert_eq!(updated["extensions"]["word-count"]["version"], "1.0.1");
    let package = updated["extensions"]["word-count"]["package_digest"]
        .as_str()
        .expect("package digest recorded");
    assert!(package.starts_with("sha256:") && !package.is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
