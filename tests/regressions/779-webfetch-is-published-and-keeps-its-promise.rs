//! Gh #779: `webfetch` is in the next catalog and every publish list, asks
//! for the address it will actually reach, and tells the model what it cannot do.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::PathBuf;

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

// Verifies: gh #779 - the catalog row carries the manifest's version and the
// 0.8.0 host floor, and both publish workflows carry the name in their one
// build/publish/image list.
#[test]
fn webfetch_is_in_the_catalog_and_in_every_list() {
    let manifest = lca_ext_host::Manifest::parse(&read("extensions/webfetch/extension.toml"))
        .expect("manifest parses");
    assert_eq!(manifest.name, "webfetch");
    let catalog: toml::Value =
        toml::from_str(&read("extensions/catalog-next.toml")).expect("catalog parses");
    let row = catalog["extension"]
        .as_array()
        .expect("extension rows")
        .iter()
        .find(|row| row["name"].as_str() == Some("webfetch"))
        .expect("webfetch row in catalog-next.toml");
    assert_eq!(
        row["version"].as_str(),
        Some(manifest.version.as_str()),
        "the catalog row names the manifest's version"
    );
    assert_eq!(row["abi"].as_str(), Some("0.7"));
    assert_eq!(row["category"].as_str(), Some("tool"));
    assert_eq!(row["min_host"].as_str(), Some("0.8.0"));
    assert_eq!(
        row["oci_ref"].as_str(),
        Some("ghcr.io/misaalanshori/lca/webfetch:abi-0.7")
    );
    assert_eq!(
        row["capabilities"].as_array().map(Vec::len),
        Some(1),
        "webfetch declares net only"
    );
    assert_eq!(row["capabilities"][0].as_str(), Some("net"));
    // The released list is v0.7.0 only; webfetch must not be there.
    let released: toml::Value =
        toml::from_str(&read("extensions/catalog.toml")).expect("catalog.toml parses");
    assert!(
        !released["extension"]
            .as_array()
            .expect("rows")
            .iter()
            .any(|row| row["name"].as_str() == Some("webfetch")),
        "a v0.7.0 build must not offer webfetch"
    );

    for workflow in [
        ".github/workflows/unstable.yml",
        ".github/workflows/publish-extensions.yml",
    ] {
        let text = read(workflow);
        let list = text
            .lines()
            .find_map(|line| line.strip_prefix("  EXTENSIONS: "))
            .unwrap_or_else(|| panic!("{workflow} has one EXTENSIONS line"));
        assert!(
            list.split_whitespace().any(|name| name == "webfetch"),
            "{workflow}'s EXTENSIONS list must name webfetch: {list}"
        );
    }
    let manifest_text = read("extensions/webfetch/extension.toml");
    assert!(
        manifest_text.contains("license = \"Apache-2.0\""),
        "the published manifest names its licence"
    );
}
