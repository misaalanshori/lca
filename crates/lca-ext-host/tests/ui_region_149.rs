//! Gh #149 item 3 (ADR-0054): **a region name is a closed vocabulary.**
//!
//! Two boundaries receive a region name from outside the code that owns the
//! vocabulary, and both refuse instead of defaulting:
//!
//! * the **manifest**, where an author writes `capabilities.ui.regions` by hand -
//!   a typo there used to be caught by a `matches!` list, which was correct but was
//!   a second copy of the four names; it is parsed into `lca_protocol::UiRegion` now,
//!   so the four names have one home;
//! * the **interface layer's** `render(region)` seam, which is typed `&str` because
//!   the same string keys the scroll state - a name outside the vocabulary is a
//!   refusal that *names the value*, not the `Ok(None)` that means "this region is
//!   empty". That distinction is the whole item: before this change an unknown
//!   region and an empty one were the same answer.
//!
//! Verifies: gh #149 acceptance 2 (region), FR-UI-6, FR-EXT-9.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::{ExtensionDispatch as _, World};
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, Manifest};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};

fn fixture() -> &'static [u8] {
    include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm")
}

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
    let root = lca_testkit::scratch_path(&format!("lca-149-ui-{tag}"));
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

fn manifest_with(regions: &str) -> String {
    format!(
        "name = \"conformance\"\nversion = \"0.2.0\"\nabi = \"0.7\"\nworlds = [\"ui\"]\n\
         description = \"region vocabulary\"\n\
         [capabilities.ui]\nregions = [{regions}]\n"
    )
}

fn load(tag: &str, regions: &str) -> Arc<lca_ext_host::WasmExtension> {
    let text = manifest_with(regions);
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env(tag),
    );
    Arc::new(host.load(fixture(), &text).expect("load conformance"))
}

// Verifies: gh #149 item 3 - **a typo'd manifest region is refused at parse**, and
// the refusal names the value and the four that exist. This is the only place a
// region name arrives from a human, so it is where the vocabulary has to be
// enforced with a sentence rather than a silent drop.
#[test]
fn a_typo_region_in_the_manifest_is_refused_at_parse() {
    let error = Manifest::parse(&manifest_with("\"pannel\"")).expect_err("pannel is not a region");
    let text = error.to_string();
    assert!(text.contains("pannel"), "the copy names the value: {text}");
    assert!(
        text.contains("status-line, footer, panel, modal"),
        "the copy names the vocabulary: {text}"
    );
}

// Verifies: gh #149 item 3 - the parse is into the **enum**, not a validated string:
// the manifest therefore cannot carry a name the renderer would have to interpret,
// and the grant table is compared by value.
#[test]
fn the_manifest_carries_the_parsed_region_values() {
    let manifest = Manifest::parse(&manifest_with("\"panel\", \"modal\"")).expect("parses");
    assert_eq!(
        manifest.ui_regions,
        vec![lca_protocol::UiRegion::Panel, lca_protocol::UiRegion::Modal]
    );
}

// Verifies: gh #149 item 3 - **an unknown region is a refusal, not an empty
// region.** `Ok(None)` means "this extension has nothing to draw here"; an unknown
// spelling means the caller is wrong, and the two must not look alike. The copy
// names the value and the four that exist.
#[test]
fn an_unknown_region_name_is_refused_rather_than_rendering_nothing() {
    let handle = load(
        "unknown-region",
        "\"status-line\", \"footer\", \"panel\", \"modal\"",
    );
    let error = handle
        .render("pannel")
        .expect_err("an unknown region is a refusal");
    let text = error.to_string();
    assert!(text.contains("pannel"), "the copy names the value: {text}");
    assert!(
        text.contains("status-line, footer, panel, modal"),
        "the copy names the vocabulary: {text}"
    );
    // The contrast the row exists for: a *declared* region that simply has nothing
    // to draw is `Ok(None)`, and that is a different answer.
    assert!(
        matches!(handle.render("panel"), Ok(Some(_))),
        "the declared panel still renders"
    );
}

// Verifies: gh #149 item 3 - **each of the four cases reaches its own region.** The
// fixture answers with a distinct tree per region, so a mapping that sent `panel`
// to `footer` shows up as the wrong tree rather than as a render that merely
// succeeded. (The cross-mode row in `conformance_diff` proves the two delivery
// modes agree; this one proves the cases are not collapsed.)
#[test]
fn every_region_case_renders_its_own_tree() {
    let handle = load(
        "every-region",
        "\"status-line\", \"footer\", \"panel\", \"modal\"",
    );
    let mut trees = Vec::new();
    for region in lca_protocol::UiRegion::ALL {
        let tree = handle
            .render(region.as_str())
            .expect("a declared region renders")
            .expect("the fixture draws all four");
        assert!(!tree.is_empty(), "{region:?} draws something");
        trees.push((region, tree));
    }
    for (index, (left, left_tree)) in trees.iter().enumerate() {
        for (right, right_tree) in &trees[index + 1..] {
            assert_ne!(
                left_tree, right_tree,
                "{left:?} and {right:?} must not render the same tree"
            );
        }
    }
    // The grant table names the same four, and the interface-facing accessor speaks
    // the same vocabulary.
    assert_eq!(
        handle.ui_regions(),
        vec!["status-line", "footer", "panel", "modal"]
    );
    assert!(handle.worlds().contains(&World::Ui));
}
