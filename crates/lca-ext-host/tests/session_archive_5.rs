//! Gh #5: the `session-query` capability's manifest flag and additive link.
//!
//! The interface is imported by the `tool` world additively, so there is no
//! opt-in world to refuse at load: a component keeps loading with or without
//! the grant, and the grant gates every call at run time. These rows cover the
//! manifest parser's required-reason flag, the grant mapping, and that a tool
//! component without the grant still links.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, Manifest};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};

const MANIFEST: &str = include_str!("../../../extensions/session-query/extension.toml");
const FIXTURE: &[u8] = include_bytes!("../../../extensions/session-query/fixtures/component.wasm");

struct AllowPrompt;

impl PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-session-archive-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(AllowPrompt)),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        project: root.join("workspace"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    })
}

fn limits() -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 25_000_000,
        log_limit_bytes: 4096,
    }
}

// Verifies: gh #5 - `[capabilities.session-query]` is a flag with a required
// reason; a valid manifest sets the grant on `CapabilityGrants`, and a short or
// missing reason is refused by name.
#[test]
fn the_session_query_manifest_flag_requires_a_reason_and_reaches_the_grants() {
    let good = "name = \"probe\"\nversion = \"1.0.0\"\nabi = \"0.7\"\n\
                worlds = [\"tool\"]\ndescription = \"x\"\n\n\
                [capabilities.session-query]\n\
                reason = \"Reads earlier sessions in this project for context.\"\n";
    let parsed = Manifest::parse(good).expect("valid manifest parses");
    assert!(parsed.session_query, "the flag is parsed");
    let grants = parsed.capability_grants();
    assert!(grants.session_query, "and reaches the capability grants");
    let parsed_bundled = Manifest::parse(MANIFEST).expect("the extension's manifest parses");
    assert!(parsed_bundled.session_query);

    for (label, cap) in [
        ("missing reason", "[capabilities.session-query]\n"),
        (
            "short reason",
            "[capabilities.session-query]\nreason = \"short\"\n",
        ),
    ] {
        let manifest = format!(
            "name = \"probe\"\nversion = \"1.0.0\"\nabi = \"0.7\"\n\
             worlds = [\"tool\"]\ndescription = \"x\"\n\n{cap}"
        );
        let err = Manifest::parse(&manifest).expect_err(label);
        assert!(
            err.to_string().contains("session-query"),
            "{label} refused naming the capability: {err}"
        );
    }
}

// Verifies: gh #5 - the import is additive: a tool-world component built
// against the new world still links when the manifest does not grant
// `session-query` (the denial is at call time, not load time).
#[test]
fn a_tool_world_component_without_the_session_query_grant_still_links() {
    let ungranted = MANIFEST
        .lines()
        .take_while(|line| {
            !line
                .trim_start()
                .starts_with("[capabilities.session-query]")
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!ungranted.contains("[capabilities.session-query]"));
    let mut host = ExtHost::new(limits(), env("ungranted-link"));
    let handle = host
        .load(FIXTURE, &ungranted)
        .expect("a tool component links without the session-query grant");
    assert_eq!(handle.name(), "session-query");
}
