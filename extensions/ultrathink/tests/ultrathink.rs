//! The `ultrathink` magic keyword (gh #198): a standalone lowercase
//! `ultrathink` in prompt prose boosts reasoning effort to max for
//! that turn only, leaving the session default untouched.
//!
//! Verifies: prose triggers, casing matters (lowercase only), word
//! boundaries hold (`xultrathink` and `ultrathinks` do not), fenced
//! code blocks and inline code never trigger, and an unclosed fence
//! fails quiet (a missed boost beats a cache-busting false boost).

use ultrathink::should_boost;

// Verifies: the word in prose triggers, in all its positions.
#[test]
fn prose_triggers_in_any_position() {
    assert!(should_boost("ultrathink: how should I redesign this?"));
    assert!(should_boost("How should I redesign this? ultrathink"));
    assert!(should_boost(
        "Think carefully — ultrathink! — about the borrow checker."
    ));
    assert!(should_boost("ultrathink"));
}

// Verifies: only the standalone lowercase word counts.
#[test]
fn casing_and_boundaries_hold() {
    assert!(!should_boost("ULTRATHINK this please"));
    assert!(!should_boost("Ultrathink this please"));
    assert!(!should_boost("xultrathink"));
    assert!(!should_boost("ultrathinks hard"));
    assert!(!should_boost("the ultra_think mode"));
    assert!(should_boost("ultrathink-mode LLC")); // hyphen is a boundary
    assert!(should_boost("(ultrathink)"));
}

// Verifies: fenced code blocks never trigger, fenced or not,
// whatever language tag rides the fence.
#[test]
fn fenced_code_never_triggers() {
    assert!(!should_boost("```\nultrathink\n```"));
    assert!(!should_boost("```rust\nlet x = \"ultrathink\";\n```"));
    assert!(!should_boost(
        "Some prose.\n```\nultrathink\n```\nMore prose."
    ));
    assert!(should_boost(
        "Some prose with ultrathink.\n```\ncode without the word\n```"
    ));
}

// Verifies: inline backtick spans never trigger.
#[test]
fn inline_code_never_triggers() {
    assert!(!should_boost("Run `ultrathink` to boost."));
    assert!(!should_boost("Compare `a` and `ultrathink` here."));
    assert!(should_boost("Compare `a` and b, ultrathink, here."));
}

// Verifies: an unclosed fence fails quiet — the rest reads as code,
// so a stray backtick costs a boost, never a false one.
#[test]
fn an_unclosed_fence_fails_quiet() {
    assert!(!should_boost("```\nultrathink"));
    assert!(!should_boost("Oops `ultrathink"));
}

// Verifies: empty and wordless prompts do nothing.
#[test]
fn empty_prompts_do_nothing() {
    assert!(!should_boost(""));
    assert!(!should_boost("   "));
    assert!(!should_boost("Please refactor this."));
}

// Verifies: the manifest test contract — hooks world with the
// status-line region declared for the indicator half.
#[test]
fn manifest_grants_match_the_manifest() {
    let manifest = ultrathink::MANIFEST;
    assert!(manifest.contains("worlds = [\"hooks\"]"), "{manifest}");
    // Gh #634: the manifest asked for a status-line region it never drew (no `ui`
    // world, no render). A consent screen claiming a surface is the same class as
    // a registered no-op hook, so the claim is gone and this row keeps it gone.
    assert!(
        !manifest.contains("[capabilities.ui]"),
        "no capability is requested: {manifest}"
    );
    assert!(!manifest.contains("[capabilities.fs]"), "{manifest}");
    assert!(!manifest.contains("[capabilities.net]"), "{manifest}");
}

// Verifies: gh #634 - a fence is a run of three or more backticks **or** tildes,
// closed only by the same character at the opening length or longer. The scanner
// used to track "inside a fence" as a boolean that only backticks moved, so `~~~`
// fenced nothing (and could fire the boost from inside a code block) and a
// four-backtick fence was closed by a three-backtick line inside it, which read
// the rest of the file as prose.
#[test]
fn a_backtick_fence_does_not_desync() {
    // `~~~` opens and closes like a backtick fence.
    assert!(!should_boost("~~~\nultrathink\n~~~"));
    assert!(!should_boost("~~~rust\nlet x = \"ultrathink\";\n~~~"));
    assert!(!should_boost("prose\n~~~\nultrathink\n~~~\nmore prose"));
    // A tilde fence inside a backtick fence is content, and vice versa.
    assert!(!should_boost("```\n~~~\nultrathink\n~~~\n```"));
    assert!(!should_boost("~~~\n```\nultrathink\n```\n~~~"));

    // A four-backtick fence contains a three-backtick line; only four close it.
    assert!(!should_boost("````\n```\nultrathink\n```\n````"));
    assert!(!should_boost("````md\n```rust\nultrathink\n```\n````"));
    assert!(
        should_boost("````\ncode\n````\nnow ultrathink this"),
        "the fence closes at its own length, so prose after it boosts"
    );

    // A tilde run shorter than the opener does not close it.
    assert!(!should_boost("~~~~\n~~~\nultrathink\n~~~\n~~~~"));
    // A line that starts a fence but carries an info string still opens one.
    assert!(!should_boost("~~~text\nultrathink\n~~~"));
}

// Verifies: gh #198/gh #634 - the registered hook **does something**: the turn's
// prompt is what decides, and the answer is the level the turn runs at. Before
// this the hook was a no-op in the manifest, which is a lie a reader cannot see.
#[cfg(not(target_arch = "wasm32"))]
#[tokio::test]
async fn the_pre_turn_hook_answers_the_level_this_turn_runs_at() {
    use lca_ext_abi::ExtensionDispatch;
    let root = lca_testkit::scratch_path("ultrathink-hook");
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let cap = std::sync::Arc::new(lca_tools::Capabilities::new(
        "ultrathink",
        // No capabilities: the hook reads the prompt it is handed.
        lca_tools::CapabilityGrants::default(),
        lca_permissions::ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        std::sync::Arc::new(std::sync::Mutex::new(Allow)),
        std::sync::Arc::new(std::sync::Mutex::new(
            lca_permissions::GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    ));
    let handle = ultrathink::Ultrathink::new(cap);

    assert_eq!(
        handle
            .on_pre_turn("please ultrathink the parser")
            .await
            .expect("hook"),
        Some(ultrathink::BOOST_LEVEL.to_string()),
        "a triggering prompt boosts this turn"
    );
    assert_eq!(
        handle
            .on_pre_turn("just a normal question")
            .await
            .expect("hook"),
        None,
        "an ordinary prompt keeps the session's level"
    );
    assert_eq!(
        handle
            .on_pre_turn("```\nultrathink\n```")
            .await
            .expect("hook"),
        None,
        "code is not a request"
    );
}

#[cfg(not(target_arch = "wasm32"))]
struct Allow;
#[cfg(not(target_arch = "wasm32"))]
impl lca_permissions::PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
        true
    }
}
