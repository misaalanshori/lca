//! Gh #769 parts 2-3: a guest that exceeds its memory limit is named with the
//! MiB ceiling, and `on_crash = "restart"` discards the instance and keeps the
//! extension enabled up to three crashes in ten minutes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_host::{CallError, ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResultStatus};

const FIXTURE: &[u8] = include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");
const MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-crash-{tag}"));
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
        prompt: Arc::new(Mutex::new(Allow)),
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
        fuel_per_call: 1_000_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

fn manifest(extra: &str) -> String {
    format!("{MANIFEST}\n[limits]\n{extra}\n")
}

fn call(mode: &str) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: "conformance".to_string(),
        arguments: format!(r#"{{"mode":"{mode}"}}"#),
        parent_call_id: None,
    }
}

fn call_number(content: &str) -> u64 {
    content
        .strip_prefix("call ")
        .unwrap_or_else(|| panic!("not a call count: {content}"))
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("not a call count: {content}"))
}

// Verifies: FR-EXT-12, gh #769 part 2 + 3 - a guest over its 64 MiB ceiling is named
// with the MiB count, restarted, and the next call works on a fresh instance.
#[test]
fn a_guest_that_runs_out_of_memory_is_named_and_restarted() {
    let mut host = ExtHost::new(limits(), env("memory"));
    let extension = host
        .load(
            FIXTURE,
            &manifest("memory_mb = 64\nfuel_per_call = 1000000000\non_crash = \"restart\""),
        )
        .expect("loads");
    let err = extension
        .execute(&call("alloc"))
        .expect_err("the 256 MiB allocation hits the 64 MiB ceiling");
    assert!(
        matches!(err, CallError::Restarted { mib: Some(64) }),
        "got {err:?}"
    );
    let text = err.to_string();
    assert!(
        text.contains("needed more than its 64 MiB of memory"),
        "{text}"
    );
    assert!(!text.contains("crashed while running"), "{text}");
    assert!(extension.is_enabled(), "the first crash restarted it");
    let after = extension.execute(&call("call-count")).expect("fresh works");
    assert_eq!(after.status, ToolResultStatus::Ok);
    assert_eq!(call_number(&after.content), 1, "a fresh instance answered");
}

// Verifies: gh #769 part 3 - the third crash within ten minutes disables the
// extension: enabled, enabled, disabled.
#[test]
fn the_third_crash_in_ten_minutes_disables_the_extension() {
    let mut host = ExtHost::new(limits(), env("three"));
    let extension = host
        .load(FIXTURE, &manifest("memory_mb = 64\non_crash = \"restart\""))
        .expect("loads");
    for expected_enabled in [true, true] {
        let err = extension.execute(&call("trap")).expect_err("traps");
        assert!(
            matches!(err, CallError::Restarted { mib: None }),
            "got {err:?}"
        );
        assert_eq!(extension.is_enabled(), expected_enabled);
    }
    let err = extension.execute(&call("trap")).expect_err("third traps");
    assert!(matches!(err, CallError::Trap(_)), "got {err:?}");
    assert!(!extension.is_enabled(), "the third crash disables it");
}

// Verifies: gh #769 part 3 - without the key one crash disables as before.
#[test]
fn without_the_key_one_crash_disables_as_before() {
    let mut host = ExtHost::new(limits(), env("default"));
    let extension = host.load(FIXTURE, MANIFEST).expect("loads");
    let err = extension.execute(&call("trap")).expect_err("traps");
    assert!(matches!(err, CallError::Trap(_)), "got {err:?}");
    assert!(!extension.is_enabled());
}
