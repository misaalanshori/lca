//! The tool-renderer capability's host half (gh #407 §4.4, FR-PERM-3): the
//! manifest's exact-tool grant, the guest's rows in the shared widget
//! vocabulary, and the per-call fallback rule for a refusal, an invalid row,
//! and a trap (recorded once per tool, never fatal to the transcript).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, Manifest};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::ToolCard;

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
    let root = lca_testkit::scratch_path(&format!("lca-tool-card-{tag}"));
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

fn card(args: &str, expanded: bool, is_partial: bool) -> ToolCard {
    ToolCard {
        tool_name: "conformance".to_string(),
        arguments: args.to_string(),
        content: Some("probe result".to_string()),
        expanded,
        is_partial,
    }
}

// Verifies: gh #407 §4.4 - the manifest grants card overrides by exact tool
// name, passing expanded and is_partial, and a refusal or an invalid row is a
// per-call inner error that records one journal entry for that tool while the
// guest stays enabled for the next card.
#[test]
fn a_refused_or_invalid_card_is_a_per_call_error_recorded_once() {
    let mut host = ExtHost::new(limits(), env("refusal"));
    let extension = host.load(FIXTURE, MANIFEST).expect("loads");
    assert_eq!(extension.tool_card_tools(), vec!["conformance".to_string()]);

    let normal = extension
        .render_tool_card(&card(r#"{"mode":"ok"}"#, true, true))
        .expect("normal call")
        .expect("the scripted tree");
    normal.validate().expect("the scripted tree is valid");
    let rendered = format!("{:?}", normal.nodes);
    assert!(
        rendered.contains("conformance card [partial, expanded]"),
        "the bools and partial flag cross: {rendered}"
    );

    let refused = extension
        .render_tool_card(&card(r#"{"card":"refuse"}"#, false, false))
        .expect("refusal is inner, not transport");
    assert!(
        refused
            .expect_err("the guest refused")
            .contains("refused this card"),
        "the refusal names why"
    );
    let repeated = extension
        .render_tool_card(&card(r#"{"card":"refuse"}"#, false, false))
        .expect("second refusal is still inner");
    assert!(repeated.is_err(), "the second call still falls back");
    let invalid = extension
        .render_tool_card(&card(r#"{"card":"bad-tree"}"#, false, false))
        .expect("invalid row is inner");
    assert!(
        invalid
            .expect_err("the invalid tree is refused")
            .contains("invalid row"),
        "the host's arena check names the defect"
    );
    assert!(
        extension.is_enabled(),
        "a refusal or invalid row never disables the extension"
    );
    let denials: Vec<_> = extension
        .denials()
        .into_iter()
        .filter(|denial| denial.capability == "tool-renderer")
        .collect();
    assert_eq!(
        denials.len(),
        1,
        "one journal entry per tool, however many broken answers: {denials:?}"
    );
    assert_eq!(denials[0].parameter, "conformance");
}

// Verifies: gh #407 §4.4 - an ungranted tool name is refused and recorded,
// while the granted one answers; the manifest's exact-name grant is the
// capability boundary, not a guest self-check.
#[test]
fn an_ungranted_tool_never_reaches_the_guest_and_is_recorded() {
    let mut host = ExtHost::new(limits(), env("ungranted"));
    let extension = host.load(FIXTURE, MANIFEST).expect("loads");
    let asked = ToolCard {
        tool_name: "shell".to_string(),
        arguments: "{}".to_string(),
        content: Some("x".to_string()),
        expanded: false,
        is_partial: false,
    };
    let answer = extension
        .render_tool_card(&asked)
        .expect("the refusal is inner");
    assert!(
        answer
            .expect_err("an ungranted tool is refused")
            .contains("does not declare `shell`"),
        "the refusal names the tool"
    );
    let denials = extension
        .denials()
        .into_iter()
        .filter(|denial| denial.capability == "tool-renderer")
        .collect::<Vec<_>>();
    assert_eq!(denials.len(), 1);
    assert_eq!(denials[0].parameter, "shell");
}

// Verifies: gh #407 §4.4 - a trapping renderer is contained per call: the
// caller gets an error, the extension is disabled by the host's trap policy
// (FR-EXT-3), and the failure is journaled once naming the tool.
#[test]
fn a_trapped_card_renderer_is_per_call_and_recorded_once() {
    let mut host = ExtHost::new(limits(), env("trap"));
    let extension = host.load(FIXTURE, MANIFEST).expect("loads");
    let answer = extension.render_tool_card(&card(r#"{"card":"trap"}"#, false, false));
    assert!(answer.is_err(), "a trap is a host-transport error");
    let denials = extension
        .denials()
        .into_iter()
        .filter(|denial| denial.capability == "tool-renderer")
        .collect::<Vec<_>>();
    assert_eq!(denials.len(), 1, "one journal entry for the trapped tool");
    assert_eq!(denials[0].parameter, "conformance");
}

// Verifies: gh #407 §4.4 - the manifest's tool-renderer grant is exact-name
// only: a wildcard, a duplicate, a missing tool list, and a short reason are
// all refused at parse, because the names are the consent gate.
#[test]
fn the_tool_renderer_capability_refuses_wildcards_and_bad_shapes() {
    let manifest = |cap: &str| {
        format!(
            "name = \"probe\"\nversion = \"1.0.0\"\nabi = \"0.7\"\n\
             worlds = [\"tool-renderer\"]\ndescription = \"x\"\n\n{cap}"
        )
    };
    let good = manifest(
        "[capabilities.tool-renderer]\ntools = [\"shell\"]\nreason = \"Draws shell cards.\"\n",
    );
    let parsed = Manifest::parse(&good).expect("valid manifest parses");
    assert_eq!(parsed.tool_cards, vec!["shell".to_string()]);
    for (label, cap) in [
        (
            "wildcard",
            "[capabilities.tool-renderer]\ntools = [\"*\"]\nreason = \"Draws every card.\"\n",
        ),
        (
            "duplicate",
            "[capabilities.tool-renderer]\ntools = [\"shell\", \"shell\"]\nreason = \"Draws shell cards.\"\n",
        ),
        (
            "empty",
            "[capabilities.tool-renderer]\ntools = []\nreason = \"Draws no cards at all.\"\n",
        ),
        (
            "missing",
            "[capabilities.tool-renderer]\nreason = \"Draws some cards.\"\n",
        ),
        (
            "short reason",
            "[capabilities.tool-renderer]\ntools = [\"shell\"]\nreason = \"short\"\n",
        ),
    ] {
        assert!(
            Manifest::parse(&manifest(cap)).is_err(),
            "{label} must be refused"
        );
    }
}
