//! The manifest/consent/enforcement rows for the `process.programs` field
//! (gh #645): the install screen names the command, and the import boundary
//! refuses any other one. Native only; the wasm guest is driven in
//! `crates/lca-ext-host/tests/mcp_server_645.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_permissions::{
    Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
};
use lca_protocol::CapabilityError;
use lca_tools::{Capabilities, CapabilityGrants};

const MANIFEST: &str = include_str!("../extension.toml");

struct Always;

impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        true
    }
}

fn engine(name: &str, programs: Vec<&str>) -> Arc<Capabilities> {
    let root = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    Arc::new(Capabilities::new(
        name,
        CapabilityGrants {
            process: true,
            process_programs: programs.into_iter().map(str::to_string).collect(),
            fs_declared: true,
            fs: vec![ScopeGrant {
                scope: "workspace",
                mode: FsMode::ReadWrite,
            }],
            ..CapabilityGrants::default()
        },
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Always)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    ))
}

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

// Verifies: gh #645 - the allowlist is enforced at the spawn: a declared
// program runs (after the ordinary prompt), any other is refused and recorded.
#[test]
fn a_program_outside_the_allowlist_is_refused_and_recorded() {
    let cap = engine("mcp-server-allowlist", vec!["sh"]);
    let allowed = cap
        .process_spawn("sh", &["-c".into(), "true".into()], "workspace")
        .expect("the declared program runs");
    let _ = cap.process_kill(allowed);
    let error = cap
        .process_spawn("python3", &["-c".into(), "pass".into()], "workspace")
        .expect_err("an undeclared program is refused");
    assert!(
        matches!(error, CapabilityError::Permission(_)),
        "the refusal is a permission error: {error:?}"
    );
    assert!(
        error
            .to_string()
            .contains("not one of this extension's declared"),
        "the refusal names the allowlist: {error}"
    );
    assert!(
        cap.denials()
            .iter()
            .any(|denial| denial.capability == "process" && denial.parameter == "python3"),
        "the refused spawn is recorded: {:?}",
        cap.denials()
    );
}
