//! The architecture's dependency rule, as a test (SRDD crate
//! decomposition: "`lca-core` ... sits above the domain and platform
//! crates, and only `lca-sdk` and `lca-cli` depend on it"; "No crate
//! depends on `lca-cli`"; "`lca-protocol` and `lca-config` sit at the
//! bottom with no workspace dependencies"). Drift here is invisible to
//! every behavior test, so the graph itself gets checked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::path::{Path, PathBuf};

fn workspace_crates() -> Vec<(String, PathBuf)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .to_path_buf();
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&crates).expect("read crates") {
        let entry = entry.expect("dir entry");
        let manifest = entry.path().join("Cargo.toml");
        if !manifest.is_file() {
            continue;
        }
        let doc: toml::Table = toml::from_str(&std::fs::read_to_string(&manifest).expect("read"))
            .unwrap_or_else(|err| panic!("{} parses: {err}", manifest.display()));
        let name = doc
            .get("package")
            .and_then(|package| package.get("name"))
            .and_then(toml::Value::as_str)
            .expect("package name")
            .to_string();
        found.push((name, manifest));
    }
    found
}

fn manifest_doc(manifest: &Path) -> toml::Table {
    toml::from_str(&std::fs::read_to_string(manifest).expect("read")).expect("manifest parses")
}

/// Every dependency a manifest declares in `kinds`, in plain and
/// `[target.'cfg(..)']` tables alike, by real package name.
fn declared(doc: &toml::Table, kinds: &[&str]) -> Vec<(String, toml::Value)> {
    let targets = doc.get("target").and_then(toml::Value::as_table);
    let per_target = targets
        .into_iter()
        .flat_map(|t| t.values())
        .filter_map(toml::Value::as_table);
    std::iter::once(doc)
        .chain(per_target)
        .flat_map(|table| {
            kinds
                .iter()
                .filter_map(move |kind| table.get(*kind)?.as_table())
        })
        .flat_map(|deps| deps.iter())
        .map(|(key, spec)| {
            let real = spec
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(key);
            (real.to_string(), spec.clone())
        })
        .collect()
}

#[test]
fn only_the_sdk_and_the_binary_depend_on_the_core() {
    for (name, manifest) in workspace_crates() {
        if name == "lca-core" {
            continue;
        }
        let doc = manifest_doc(&manifest);
        if declared(&doc, &["dependencies"])
            .iter()
            .any(|(dep, _)| dep == "lca-core")
        {
            assert!(
                matches!(name.as_str(), "lca-cli" | "lca-sdk" | "lca-ui"),
                "{name} depends on lca-core; the architecture allows only lca-sdk, lca-ui and lca-cli"
            );
        }
    }
}

#[test]
fn nothing_depends_on_the_binary() {
    for (name, manifest) in workspace_crates() {
        if name == "lca-cli" {
            continue;
        }
        let doc = manifest_doc(&manifest);
        assert!(
            !declared(&doc, &["dependencies"])
                .iter()
                .any(|(dep, _)| dep == "lca-cli"),
            "{name} depends on lca-cli; nothing may"
        );
    }
}

// Verifies: gh #690 - the two web crates sit below the dependency rules:
// `lca-web-io` depends on none of the core/SDK/UI/binary, and `lca-web` (the
// component) on neither the core nor the binary.
#[test]
fn the_web_crates_keep_their_layer_edges() {
    for (name, forbidden) in [
        (
            "lca-web-io",
            &["lca-core", "lca-sdk", "lca-ui", "lca-cli"][..],
        ),
        ("lca-web", &["lca-core", "lca-cli"][..]),
    ] {
        let (_, manifest) = workspace_crates()
            .into_iter()
            .find(|(crate_name, _)| crate_name == name)
            .unwrap_or_else(|| panic!("{name} exists"));
        let deps = declared(&manifest_doc(&manifest), &["dependencies"]);
        for forbidden_dep in forbidden {
            assert!(
                !deps.iter().any(|(dep, _)| dep == forbidden_dep),
                "{name} depends on {forbidden_dep}; the web crates stay below the core and the binary"
            );
        }
    }
}

// Verifies: gh #418 Phase A - `lca-mcp` is a first-class subsystem that sits
// *below* the agent loop, not beside the binary. Its whole reason for leaving
// `extensions/` is that the extension boundary was fiction: it was imported as
// a hard dependency and the host owned its files and prompts. Re-growing an
// `lca-core` or `lca-cli` edge would put it back above the loop, so the
// decoupling is pinned here rather than left to review.
#[test]
fn the_mcp_subsystem_does_not_depend_on_the_core_or_the_binary() {
    let (_, manifest) = workspace_crates()
        .into_iter()
        .find(|(name, _)| name == "lca-mcp")
        .expect("lca-mcp exists");
    let doc = manifest_doc(&manifest);
    // Runtime AND dev edges: a test-only `lca-core` edge would mean the
    // subsystem's tests reach into the agent loop, which is the same
    // inversion one layer down.
    let deps = declared(
        &doc,
        &["dependencies", "dev-dependencies", "build-dependencies"],
    );
    // `lca-ui` and `lca-tui` join the list at gh #418 Phase B: the manager
    // moved into this crate, and it must stay renderable-free - it answers
    // with a notice string and the host decides how to show it. A UI edge
    // would also make `lca-ui -> ... -> lca-mcp` a cycle in waiting.
    for forbidden in ["lca-core", "lca-cli", "lca-ui", "lca-tui"] {
        assert!(
            !deps.iter().any(|(dep, _)| dep == forbidden),
            "lca-mcp carries `{forbidden}` in its manifest; the MCP subsystem must sit below \
             the agent loop and stay UI-free (gh #418 Phases A/B)"
        );
    }
}

#[test]
fn the_bottom_layer_has_no_workspace_dependencies() {
    for bottom in ["lca-protocol", "lca-config"] {
        let (_, manifest) = workspace_crates()
            .into_iter()
            .find(|(name, _)| name == bottom)
            .unwrap_or_else(|| panic!("{bottom} exists"));
        let doc = manifest_doc(&manifest);
        for (dep, spec) in declared(&doc, &["dependencies"]) {
            assert!(
                spec.get("path").is_none(),
                "{bottom} depends on the workspace path {dep}; the bottom layer must not"
            );
        }
    }
}

#[test]
fn a_dependency_in_a_target_table_is_still_an_edge() {
    let doc: toml::Table = toml::from_str(
        r#"
[target.'cfg(not(target_arch = "wasm32"))'.dependencies]
lca-core = { path = "../lca-core" }
"#,
    )
    .expect("fixture manifest parses");
    let deps = declared(&doc, &["dependencies"]);
    assert!(
        deps.iter().any(|(dep, _)| dep == "lca-core"),
        "a dependency gated by a target table is still an edge: {deps:?}"
    );
}

#[test]
fn a_renamed_dependency_is_reported_by_its_real_name() {
    let doc: toml::Table = toml::from_str(
        r#"
[dependencies]
not-the-name = { package = "lca-core", path = "../lca-core" }
"#,
    )
    .expect("fixture manifest parses");
    let deps = declared(&doc, &["dependencies"]);
    assert!(
        deps.iter().any(|(dep, _)| dep == "lca-core"),
        "a renamed dependency is reported by its package name: {deps:?}"
    );
    assert!(
        !deps.iter().any(|(dep, _)| dep == "not-the-name"),
        "a renamed dependency must not hide behind its key: {deps:?}"
    );
}
