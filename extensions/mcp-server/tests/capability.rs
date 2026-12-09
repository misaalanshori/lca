//! The manifest/consent/enforcement rows for the `process.programs` field
//! (gh #645): the install screen names the command, and the import boundary
//! refuses any other one. Native only; the wasm guest is driven in
//! `crates/lca-ext-host/tests/mcp_server_645.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

const MANIFEST: &str = include_str!("../extension.toml");

// Verifies: gh #645 - the extension's own manifest names the command, so the
// install consent can say which program it runs.
#[test]
fn the_manifest_names_the_program_the_consent_shows() {
    let manifest = lca_ext_host::Manifest::parse(MANIFEST).expect("the manifest parses");
    assert_eq!(manifest.process_programs, vec!["./mcp-fixture".to_string()]);
    let lines = lca_registry::consent_lines(MANIFEST).expect("consent lines");
    let process = lines
        .iter()
        .find(|line| line.contains("Each command still asks"))
        .unwrap_or_else(|| panic!("a process line: {lines:?}"));
    assert!(
        process.contains("`./mcp-fixture`"),
        "the consent names the exact command: {process}"
    );
}

// Verifies: gh #645 - a manifest that names programs must name at least one,
// and duplicates are refused; absent means "not narrowed" (old manifests).
#[test]
fn program_declarations_are_validated() {
    let with = |programs: &str| {
        format!(
            "name = \"probe\"\nversion = \"0.1.0\"\nabi = \"0.7\"\nworlds = [\"tool-catalog\"]\n\
             description = \"x\"\n\n[capabilities.process]\nreason = \"Runs a server over stdio.\"\n{programs}"
        )
    };
    assert!(
        lca_ext_host::Manifest::parse(&with("programs = []")).is_err(),
        "an empty allowlist says nothing"
    );
    assert!(
        lca_ext_host::Manifest::parse(&with("programs = [\"a\", \"a\"]")).is_err(),
        "a duplicate program is a typo, not a second grant"
    );
    let plain = lca_ext_host::Manifest::parse(&with("")).expect("no programs is valid");
    assert!(plain.process_programs.is_empty());
}
