//! The catalog rows (gh #8/#112): parsing keeps every hub field, merging marks
//! provenance, ABI filtering follows the host window, and the cache knows fresh
//! from stale.
//!
//! Split out of `tests/registry.rs` beside the `catalog` module.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

// Verifies: #227 - catalog parsing: the format gate refuses, entries
// carry every field the hub lists, and capabilities ride along.
#[test]
fn catalog_parsing_keeps_every_hub_field() {
    let text = r#"
[version]
format = 1

[[extension]]
name = "probe"
version = "1.2.0"
abi = "0.6"
category = "provider"
description = "A probe."
oci_ref = "ghcr.io/example/probe:abi-0.6"
capabilities = ["net", "credentials"]
"#;
    let entries = lca_registry::parse_catalog(text).expect("parses");
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.name, "probe");
    assert_eq!(entry.version, "1.2.0");
    assert_eq!(entry.abi, "0.6");
    assert_eq!(entry.category, "provider");
    assert_eq!(entry.oci_ref, "ghcr.io/example/probe:abi-0.6");
    assert_eq!(entry.capabilities, vec!["net", "credentials"]);
    assert!(lca_registry::parse_catalog("no toml [[[[").is_err());
    assert!(lca_registry::parse_catalog("[version]\nformat = 99\n").is_err());
    assert!(
        lca_registry::parse_catalog("[version]\nformat = 1\n[[extension]]\nname = \"x\"\n")
            .is_err()
    );
}

// Verifies: #227 - provenance merging: official rows lead, each custom
// catalog follows under its own name, and a name present twice lists
// twice so the hub can show both origins.
#[test]
fn catalog_merging_marks_every_provenance() {
    let official = lca_registry::CatalogSource {
        id: "official".to_string(),
        name: "Official (misaalanshori/lca)".to_string(),
        url: None,
    };
    let custom = lca_registry::CatalogSource {
        id: "acme".to_string(),
        name: "Acme Corp".to_string(),
        url: Some("https://example.invalid/catalog.toml".to_string()),
    };
    let entry = |name: &str| lca_registry::CatalogEntry {
        name: name.to_string(),
        version: "1.0.0".to_string(),
        abi: "0.6".to_string(),
        category: "provider".to_string(),
        description: String::new(),
        oci_ref: String::new(),
        capabilities: Vec::new(),
        min_host: None,
    };
    let merged = lca_registry::merge_catalogs(&[
        (official, vec![entry("a"), entry("shared")]),
        (custom, vec![entry("shared"), entry("b")]),
    ]);
    let names: Vec<(&str, &str, bool, Option<&str>)> = merged
        .iter()
        .map(|row| {
            (
                row.entry.name.as_str(),
                row.source_id.as_str(),
                row.official,
                row.source_url.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        names,
        vec![
            ("a", "official", true, None),
            ("shared", "official", true, None),
            (
                "shared",
                "acme",
                false,
                Some("https://example.invalid/catalog.toml")
            ),
            (
                "b",
                "acme",
                false,
                Some("https://example.invalid/catalog.toml")
            ),
        ]
    );
}

// Verifies: #227 - ABI filtering follows the host window: current and
// previous minors load, older lines and garbage do not.
//
// The two lines are **derived** from the contract's current one rather than
// written down: the row is about the rule ("current and the one before"), and a
// literal pair would redden on every line move without telling anyone anything
// the rule does not. The 1.0 amnesty is asserted by name because it is a
// special case, not a relative one.
#[test]
fn catalog_abi_filtering_follows_the_host_window() {
    let entry = |abi: &str| lca_registry::CatalogEntry {
        name: "x".to_string(),
        version: "1.0.0".to_string(),
        abi: abi.to_string(),
        category: "provider".to_string(),
        description: String::new(),
        oci_ref: String::new(),
        capabilities: Vec::new(),
        min_host: None,
    };
    let (major, minor) = lca_ext_abi::ABI_VERSION
        .split_once('.')
        .and_then(|(major, minor)| Some((major, minor.parse::<u32>().ok()?)))
        .expect("the contract states `major.minor`");
    let current = format!("{major}.{minor}");
    let previous = format!("{major}.{}", minor - 1);
    let two_back = format!("{major}.{}", minor - 2);
    let next = format!("{major}.{}", minor + 1);
    for abi in [current.as_str(), previous.as_str(), "1.0"] {
        assert!(
            lca_registry::abi_supported(&entry(abi)),
            "{abi} loads on this host"
        );
    }
    let refused = [two_back.as_str(), next.as_str(), "1.1", "nope", ""];
    for abi in refused {
        assert!(
            !lca_registry::abi_supported(&entry(abi)),
            "{abi} is filtered out"
        );
    }
}

// Verifies: #227 - the shipped first-party catalog parses with every
// row loadable: versions, refs, and capabilities travel together, so
// catalog drift fails here instead of in the hub.
#[test]
fn shipped_catalog_parses_with_every_row_loadable() {
    let text = include_str!("../../../../extensions/catalog-next.toml");
    let entries = lca_registry::parse_catalog(text).expect("shipped catalog parses");
    // SANCTIONED CHANGE (gh #418 Phase A): the floor was 13. `mcp` left the
    // catalog because it is now a first-class internal subsystem
    // (`crates/lca-mcp`, ADR-0047), not an installable extension - there is no
    // `mcp.wasm` to publish any more. The floor still guards the regression it
    // was written for (a row silently vanishing), so it moves with the shipped
    // set rather than being deleted.
    assert!(entries.len() >= 12, "all shippable extensions listed");
    for entry in &entries {
        assert!(
            lca_registry::abi_supported(entry),
            "{} names an installable line: {}",
            entry.name,
            entry.abi
        );
        assert_eq!(
            entry.abi,
            lca_ext_abi::ABI_VERSION,
            "{} names the current ABI line",
            entry.name
        );
        assert!(
            entry.oci_ref.starts_with("ghcr.io/misaalanshori/lca/"),
            "{} names the first-party registry: {}",
            entry.name,
            entry.oci_ref
        );
        assert!(
            !entry.description.is_empty(),
            "{} carries a line",
            entry.name
        );
    }
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    for expected in [
        "openai-compatible",
        "anthropic",
        "antigravity",
        "claude-plugins",
        "codex",
        "github-copilot",
        "grok",
        "kimi-coding",
        "llama",
        "meta",
        "openrouter",
        "compaction-default",
        "patch",
        "batch",
        "js-host",
        "skills",
        "webkanban",
        "webcontrol",
        "time-aware",
        "session-query",
    ] {
        assert!(names.contains(&expected), "{expected} is catalogued");
    }
    // SANCTIONED CHANGE (gh #418 Phase A): `mcp` was on that list. It is a
    // first-class internal subsystem now (`crates/lca-mcp`, ADR-0047) with no
    // WASM guest and nothing to publish, so it is deliberately absent - and the
    // absence is asserted, not merely tolerated, so a stray re-add fails here.
    assert!(
        !names.contains(&"mcp"),
        "mcp is an internal subsystem, not a catalogued extension (gh #418)"
    );
}

// Verifies: #227 - the TTL cache: a fresh copy reads without network,
// and freshness is an age comparison the hub can trust.
#[test]
fn catalog_cache_distinguishes_fresh_from_stale() {
    let dir = lca_testkit::scratch_path("lca-catalog-cache");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("official.toml");
    assert!(lca_registry::read_cache(&path).is_none(), "absent is none");
    let text = "[version]\nformat = 1\n";
    lca_registry::write_cache(&path, text).expect("write");
    let (entries, fresh) = lca_registry::read_cache(&path).expect("reads");
    assert!(entries.is_empty());
    assert!(fresh, "a just-written copy is fresh");
    assert!(
        lca_registry::cache_fresh(std::time::Duration::from_secs(60)),
        "a minute is fresh"
    );
    assert!(
        !lca_registry::cache_fresh(lca_registry::CATALOG_TTL + std::time::Duration::from_secs(1)),
        "past the TTL is stale"
    );
}

/// The entries in `dir` whose names start with `prefix`, sorted.
fn entries_starting_with(dir: &std::path::Path, prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read the cache directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(prefix))
        .collect();
    names.sort();
    names
}

// Verifies: gh #631 - the cache is published atomically, so a reader never sees
// a partial document. Two observations, in the two places the difference is
// visible from outside:
//
//   * a failure at the publish point (a non-empty directory sits where the
//     rename must land) leaves the previous cache untouched and no temp behind -
//     the old code wrote the destination first and would have had nothing to
//     fall back on;
//   * a successful write **replaces** the destination's file identity, which is
//     what makes a reader that already opened the old copy keep reading it
//     whole. An in-place `write` keeps the identity and truncates the bytes the
//     reader is holding.
#[test]
fn a_catalog_cache_is_written_atomically() {
    let dir = lca_testkit::scratch_path("lca-catalog-cache-atomic");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("official.toml");
    let old = "[version]\nformat = 1\n[[extension]]\nname = \"old\"\nversion = \"1.0.0\"\nabi = \"0.6\"\ncategory = \"tool\"\ndescription = \"Old.\"\noci_ref = \"ghcr.io/example/old:abi-0.6\"\n";
    lca_registry::write_cache(&path, old).expect("the first write");

    // Inject the failure where the publish must go: a non-empty directory on the
    // destination path makes the rename fail. Everything else still holds.
    let blocked = dir.join("blocked.toml");
    std::fs::create_dir_all(blocked.join("keep")).expect("block the publish");
    std::fs::write(blocked.join("keep/old.txt"), b"old").expect("previous content");
    let err = lca_registry::write_cache(&blocked, old).expect_err("the publish cannot land");
    assert!(!err.to_string().is_empty(), "the failure is reported");
    assert!(
        blocked.join("keep/old.txt").is_file(),
        "the previous cache survived the failed publish"
    );
    assert!(
        entries_starting_with(&dir, "blocked.tmp-").is_empty(),
        "no temp file was left behind: {:?}",
        entries_starting_with(&dir, "blocked.")
    );

    // The atomic half: a publish is a rename of a *different* file, so the
    // destination's identity changes. On Windows the identity API differs, so
    // the cross-platform assertion is the weaker "no temp survived".
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let before = std::fs::metadata(&path).expect("metadata").ino();
        let new = "[version]\nformat = 1\n[[extension]]\nname = \"new\"\nversion = \"2.0.0\"\nabi = \"0.6\"\ncategory = \"tool\"\ndescription = \"New.\"\noci_ref = \"ghcr.io/example/new:abi-0.6\"\n";
        lca_registry::write_cache(&path, new).expect("replace the cache");
        let after = std::fs::metadata(&path).expect("metadata").ino();
        assert_ne!(
            before, after,
            "the new document was published by rename, not written over the old inode"
        );
    }
    assert!(
        entries_starting_with(&dir, "official.tmp-").is_empty(),
        "a successful publish leaves no temp: {:?}",
        entries_starting_with(&dir, "official.")
    );
    assert!(
        lca_registry::read_cache(&path).is_some(),
        "what is there parses, which a torn write would not"
    );
}
