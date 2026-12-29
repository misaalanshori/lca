//! The live stream-guard capability's host half (gh #194): the opt-in
//! `hooks-stream-guard` world is granted only by `[capabilities.stream-guard]`
//! with a reason, an ungranted manifest is refused at link time by name, and
//! the granted conformance guest answers `continue`/`trip` across the boundary.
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
    let root = lca_testkit::scratch_path(&format!("lca-stream-guard-194-{tag}"));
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

// Verifies: gh #194 - a manifest declaring `hooks-stream-guard` without
// `[capabilities.stream-guard]` is refused at link time naming the world,
// the capability and how to grant it; a short or missing reason is refused;
// a granted guest answers continue/trip across the boundary.
#[test]
fn an_extension_without_the_grant_cannot_intercept_a_live_stream() {
    let ungranted: String = MANIFEST
        .lines()
        .filter(|line| !line.starts_with("[capabilities.stream-guard]"))
        .filter(|line| !line.contains("Answers the live stream-guard seam"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !ungranted.contains("[capabilities.stream-guard]"),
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
                text.contains("hooks-stream-guard") && text.contains("stream-guard"),
                "the refusal names the world and capability: {text}"
            );
            assert!(
                text.contains("[capabilities.stream-guard]"),
                "and says how to grant it: {text}"
            );
        }
        other => panic!("expected a link refusal, got {other:?}"),
    }

    let manifest = |cap: &str| {
        format!(
            "name = \"probe\"\nversion = \"1.0.0\"\nabi = \"0.7\"\n\
             worlds = [\"hooks-stream-guard\"]\ndescription = \"x\"\n\n{cap}"
        )
    };
    let good = manifest(
        "[capabilities.stream-guard]\nreason = \"Inspects streaming replies and cancels a rule violation.\"\n",
    );
    let parsed = Manifest::parse(&good).expect("valid manifest parses");
    assert!(parsed.stream_guard);
    for (label, cap) in [
        (
            "short reason",
            "[capabilities.stream-guard]\nreason = \"short\"\n",
        ),
        ("missing reason", "[capabilities.stream-guard]\n"),
    ] {
        assert!(
            Manifest::parse(&manifest(cap)).is_err(),
            "{label} must be refused"
        );
    }

    let mut granted = ExtHost::new(limits(), env("granted"));
    let extension = granted.load(FIXTURE, MANIFEST).expect("granted loads");
    assert!(
        extension
            .worlds()
            .contains(&lca_ext_abi::World::HooksStreamGuard)
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        assert_eq!(
            extension
                .stream_guard_check("clean text", false)
                .await
                .expect("clean"),
            lca_protocol::StreamGuardVerdict::Continue
        );
        assert_eq!(
            extension
                .stream_guard_check("the conformance-stream-trip marker", false)
                .await
                .expect("trip"),
            lca_protocol::StreamGuardVerdict::Trip(lca_protocol::StreamGuardTrip {
                rule_id: "conformance-rule".to_string(),
                reminder: "conformance course correction".to_string(),
            })
        );
    });
}
