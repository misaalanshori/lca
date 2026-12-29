//! The `autocomplete-trigger` capability's host half (gh #408, FR-PERM-3): the
//! manifest's opt-in grant, the guest's declared prefixes and structured rows,
//! its refusal and the host row-cap verdict, and the load-time refusal when the
//! world is declared without the capability.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, LoadError, Manifest};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};

const FIXTURE: &[u8] = include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");
const MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");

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
    let root = lca_testkit::scratch_path(&format!("lca-autocomplete-trigger-{tag}"));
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
        fuel_per_call: 100_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

// Verifies: gh #408 - a granted extension declares its trigger prefixes and
// answers structured rows across the WIT world; a guest refusal stays the inner
// verdict naming why; an oversized answer is refused by name at the host cap.
#[test]
fn a_granted_extension_declares_triggers_and_answers_structured_rows() {
    let mut host = ExtHost::new(limits(), env("rows"));
    let extension = host.load(FIXTURE, MANIFEST).expect("loads");
    assert_eq!(
        extension.autocomplete_triggers().expect("prefixes"),
        vec!["#".to_string(), "issue:".to_string()],
        "the guest's declared prefixes cross in order"
    );

    let rows = extension
        .autocomplete_query("#", "1")
        .expect("transport ok")
        .expect("guest answers");
    assert!(
        rows.iter()
            .any(|row| row.value == "#1" && row.label == "#1"),
        "the structured row crosses: {rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.description.as_deref() == Some("conformance twelve")),
        "the description crosses: {rows:?}"
    );
    let issue = extension
        .autocomplete_query("issue:", "")
        .expect("transport ok")
        .expect("guest answers");
    assert!(
        issue.iter().any(|row| row.value == "issue:open"),
        "a namespaced word trigger answers too: {issue:?}"
    );

    let refused = extension
        .autocomplete_query("#", "fail")
        .expect("a guest refusal is the inner result, not a transport error")
        .expect_err("the guest refused");
    assert!(
        refused.contains("refused this token"),
        "the guest's own reason survives: {refused}"
    );

    let oversized = extension
        .autocomplete_query("#", "oversize")
        .expect("transport ok")
        .expect_err("over the cap is refused");
    assert!(
        oversized.contains("rows")
            && oversized.contains(&lca_protocol::MAX_TRIGGER_ROWS.to_string()),
        "the over-cap row names the count and the host cap: {oversized}"
    );
}

// Verifies: gh #408 - a manifest declaring the `autocomplete-trigger` world
// without `[capabilities."autocomplete.trigger"]` is refused at link time,
// naming the capability and how to grant it; a short or missing reason is a
// parse refusal.
#[test]
fn an_ungranted_extension_cannot_register_an_autocomplete_trigger() {
    let ungranted: String = MANIFEST
        .lines()
        .filter(|line| !line.starts_with("[capabilities.\"autocomplete.trigger\"]"))
        .filter(|line| !line.contains("Completes tokens in the prompt editor"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !ungranted.contains("[capabilities.\"autocomplete.trigger\"]"),
        "the test manifest really removed the grant"
    );
    let mut host = ExtHost::new(limits(), env("ungranted"));
    let err = match host.load(FIXTURE, &ungranted) {
        Err(err) => err,
        Ok(_) => panic!("the world needs the capability"),
    };
    match err {
        LoadError::Link(text) => {
            assert!(
                text.contains("autocomplete-trigger") && text.contains("autocomplete.trigger"),
                "the refusal names the world and capability: {text}"
            );
            assert!(
                text.contains("capabilities.\"autocomplete.trigger\""),
                "and says how to grant it: {text}"
            );
        }
        other => panic!("expected a link refusal, got {other:?}"),
    }

    let manifest = |cap: &str| {
        format!(
            "name = \"probe\"\nversion = \"1.0.0\"\nabi = \"0.7\"\n\
             worlds = [\"autocomplete-trigger\"]\ndescription = \"x\"\n\n{cap}"
        )
    };
    let good = manifest(
        "[capabilities.\"autocomplete.trigger\"]\nreason = \"Completes tokens when a prefix is typed.\"\n",
    );
    let parsed = Manifest::parse(&good).expect("valid manifest parses");
    assert!(parsed.autocomplete_trigger);
    for (label, cap) in [
        (
            "short reason",
            "[capabilities.\"autocomplete.trigger\"]\nreason = \"short\"\n",
        ),
        (
            "missing reason",
            "[capabilities.\"autocomplete.trigger\"]\n",
        ),
    ] {
        assert!(
            Manifest::parse(&manifest(cap)).is_err(),
            "{label} must be refused"
        );
    }
}
