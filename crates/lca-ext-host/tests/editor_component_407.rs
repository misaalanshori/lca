//! The `editor-component` capability's host half (gh #407 §4.4, FR-PERM-3):
//! the manifest's opt-in grant, the guest's composer rows in the shared widget
//! vocabulary, and the per-call fallback for a refusal, an invalid row and a
//! trap (journaled once per extension, never fatal to the composer).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, Manifest};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::Composer;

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
    let root = lca_testkit::scratch_path(&format!("lca-editor-component-{tag}"));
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

fn composer(text: &str, focused: bool) -> Composer {
    Composer {
        text: text.to_string(),
        cursor_row: 0,
        cursor_col: text.chars().count() as u32,
        width: 60,
        max_rows: 5,
        focused,
    }
}

// Verifies: gh #407 §4.4 - the declared editor-component draws the composer
// through the shared widget vocabulary, the snapshot's fields cross, and a
// refusal or invalid row is a per-call inner error that records one journal
// entry per extension while the guest stays enabled.
#[test]
fn a_declared_editor_component_draws_rows_and_a_broken_one_falls_back() {
    let mut host = ExtHost::new(limits(), env("normal"));
    let extension = host.load(FIXTURE, MANIFEST).expect("loads");
    assert!(extension.has_editor_component());

    let normal = extension
        .render_editor(&composer("hello editor", true))
        .expect("normal call")
        .expect("the scripted tree");
    normal.validate().expect("the scripted tree is valid");
    let rendered = format!("{:?}", normal.nodes);
    assert!(
        rendered.contains("override composer [focused]"),
        "the focus flag crosses: {rendered}"
    );
    assert!(
        rendered.contains("draft: hello editor"),
        "the draft crosses: {rendered}"
    );
    assert!(rendered.contains("width"), "the width row: {rendered}");

    let unfocused = extension
        .render_editor(&composer("hello editor", false))
        .expect("normal call")
        .expect("tree");
    assert!(format!("{:?}", unfocused.nodes).contains("unfocused"));

    let refused = extension
        .render_editor(&composer("editor-refuse", true))
        .expect("refusal is inner, not transport");
    assert!(
        refused
            .expect_err("the guest refused")
            .contains("refused this composer"),
        "the refusal names why"
    );
    let invalid = extension
        .render_editor(&composer("editor-bad-tree", true))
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
        .filter(|denial| denial.capability == "editor-component")
        .collect();
    assert_eq!(
        denials.len(),
        1,
        "one journal entry per extension, however many broken frames: {denials:?}"
    );
    assert_eq!(denials[0].parameter, "composer");
}

// Verifies: gh #407 §4.4 - a trapping composer renderer is contained per
// call: the caller gets an outer error, the extension is disabled by the
// host's trap policy (FR-EXT-3), and the failure is journaled once.
#[test]
fn a_trapped_editor_renderer_is_per_call_and_recorded_once() {
    let mut host = ExtHost::new(limits(), env("trap"));
    let extension = host.load(FIXTURE, MANIFEST).expect("loads");
    let answer = extension.render_editor(&composer("editor-trap", true));
    assert!(answer.is_err(), "a trap is a host-transport error");
    let _ = extension.render_editor(&composer("editor-trap", true));
    let denials = extension
        .denials()
        .into_iter()
        .filter(|denial| denial.capability == "editor-component")
        .collect::<Vec<_>>();
    assert_eq!(
        denials.len(),
        1,
        "one journal entry for the trapped override"
    );
    assert_eq!(denials[0].parameter, "composer");
}

// Verifies: gh #407 §4.4 - the manifest capability is opt-in: declaring the
// world without `[capabilities.editor-component]` never makes the handle
// eligible and a direct ask is refused and recorded; a short reason and a
// missing reason are refused at parse.
#[test]
fn an_ungranted_editor_component_is_refused_and_bad_manifests_fail() {
    let ungranted_manifest = "name = \"conformance\"\nversion = \"1.0.0\"\nabi = \"0.7\"\n\
        worlds = [\"editor-component\"]\ndescription = \"x\"\n";
    let mut host = ExtHost::new(limits(), env("ungranted"));
    let extension = host
        .load(FIXTURE, ungranted_manifest)
        .expect("the component exports the world");
    assert!(
        !extension.has_editor_component(),
        "the world without the capability is not eligible"
    );
    let answer = extension
        .render_editor(&composer("hi", true))
        .expect("the refusal is inner");
    assert!(
        answer
            .expect_err("an ungranted ask is refused")
            .contains("does not declare"),
        "the refusal names the missing grant"
    );
    let denials = extension
        .denials()
        .into_iter()
        .filter(|denial| denial.capability == "editor-component")
        .collect::<Vec<_>>();
    assert_eq!(denials.len(), 1);
    assert_eq!(denials[0].parameter, "composer");

    let manifest = |cap: &str| {
        format!(
            "name = \"probe\"\nversion = \"1.0.0\"\nabi = \"0.7\"\n\
             worlds = [\"editor-component\"]\ndescription = \"x\"\n\n{cap}"
        )
    };
    let good = manifest("[capabilities.editor-component]\nreason = \"Draws the composer rows.\"\n");
    let parsed = Manifest::parse(&good).expect("valid manifest parses");
    assert!(parsed.editor_component);
    for (label, cap) in [
        (
            "short reason",
            "[capabilities.editor-component]\nreason = \"short\"\n",
        ),
        ("missing reason", "[capabilities.editor-component]\n"),
    ] {
        assert!(
            Manifest::parse(&manifest(cap)).is_err(),
            "{label} must be refused"
        );
    }
}
