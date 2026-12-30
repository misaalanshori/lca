//! Gh #771 (ADR-0062): the `browse` capability is additive on the 0.7 line: a
//! new host interface and an opt-in world, no existing world changed, and its
//! manifest flag requires a reason.
//!
//! Verifies: FR-PERM-29, FR-PERM-30, FR-PERM-31; gh #771.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

// Verifies: gh #771 - the WIT surface is the issue's interface and world, and
// no existing world grows a browse import (so no existing guest is rebuilt).
#[test]
fn the_browse_interface_is_additive_and_named() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("wit");
    let interface =
        std::fs::read_to_string(root.join("deps/lca-host/browse.wit")).expect("browse.wit exists");
    assert!(interface.contains("package lca:host@0.7.0;"), "{interface}");
    assert!(interface.contains("interface browse {"), "{interface}");
    for call in [
        "open-visit: func(url: string, timeout-ms: u64) -> result<u32, error>;",
        "seal-visit: func(visit: u32) -> result<_, error>;",
        "close-visit: func(visit: u32);",
        "start: func(visit: u32, request: request) -> result<u32, error>;",
        "wait: func(timeout-ms: u64) -> result<list<u32>, error>;",
        "take: func(request: u32) -> result<response, error>;",
        "cancel: func(request: u32);",
    ] {
        assert!(interface.contains(call), "missing `{call}` in {interface}");
    }
    let world =
        std::fs::read_to_string(root.join("world-browse.wit")).expect("world-browse.wit exists");
    assert!(world.contains("world browse {"), "{world}");
    assert!(world.contains("import lca:host/browse@0.7.0;"), "{world}");

    // No existing world imports browse: the world is opt-in, so every guest
    // built before #771 keeps loading and no fixture needed rebuilding.
    for entry in std::fs::read_dir(&root).expect("wit dir") {
        let path = entry.expect("entry").path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if !name.starts_with("world-") || name == "world-browse.wit" {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("world file");
        assert!(
            !text.contains("lca:host/browse"),
            "{name} must not import browse: no existing world changed"
        );
    }

    // The manifest schema carries both the world and the capability shape.
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("schemas/extension-manifest.schema.json"),
        )
        .expect("read schema"),
    )
    .expect("schema parses");
    assert!(
        schema["properties"]["worlds"]["items"]["enum"]
            .as_array()
            .expect("worlds enum")
            .iter()
            .any(|world| world.as_str() == Some("browse")),
        "browse is in the worlds enum"
    );
    assert!(
        schema["$defs"]["browseCapability"]["required"]
            .as_array()
            .expect("required")
            .iter()
            .any(|field| field.as_str() == Some("reason")),
        "the browse capability requires a reason"
    );
}

// Verifies: gh #771 - the manifest flag requires a reason and parses onto the
// host manifest and grant set.
#[test]
fn a_browse_manifest_needs_a_reason() {
    let base = "name = \"browse-probe\"\nversion = \"0.1.0\"\nabi = \"0.7\"\nworlds = [\"tool-catalog\", \"browse\"]\ndescription = \"x\"\n";
    let missing = format!("{base}\n[capabilities.browse]\n");
    assert!(
        lca_ext_host::Manifest::parse(&missing).is_err(),
        "a reason is required"
    );
    let short = format!("{base}\n[capabilities.browse]\nreason = \"short\"\n");
    assert!(
        lca_ext_host::Manifest::parse(&short).is_err(),
        "the reason must say something"
    );
    let good = format!(
        "{base}\n[capabilities.browse]\nreason = \"Opens documentation pages for the model.\"\n"
    );
    let manifest = lca_ext_host::Manifest::parse(&good).expect("parses");
    assert!(manifest.browse, "the grant reaches the manifest");
    let grants = manifest.capability_grants();
    assert!(grants.browse, "and the shared capability grant set");
}
