//! Gh #769 part 1: a product host honours the limits a manifest asks for,
//! up to the host ceiling, instead of clamping every extension to the
//! defaults. `js-host` declares 512 MiB and 1,000,000,000 fuel; before the
//! fix the product host cut both to 64 MiB and 25,000,000.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_host::{ExtHost, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResultStatus};

const COMPONENT: &[u8] = include_bytes!("../../extensions/js-host/fixtures/component.wasm");
const MANIFEST: &str = include_str!("../../extensions/js-host/extension.toml");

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
    let root = lca_testkit::scratch_path(&format!("gh769-limits-{tag}"));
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

// Verifies: gh #769 part 1 - a product host honours js-host's declared
// 512 MiB / 1e9 fuel. The 100 MiB script fails before the fix (the request
// was cut to 64 MiB / 25M), and answers okay after.
#[test]
fn an_extension_gets_the_limits_its_manifest_asks_for() {
    let mut host = ExtHost::for_product(4096, env("js-host"));
    let handle = host.load(COMPONENT, MANIFEST).expect("js-host loads");
    let call = ToolCall {
        call_id: "fill".to_string(),
        name: "codemode".to_string(),
        arguments: serde_json::json!({
            "code": "// @options: {\"timeout_ms\": 30000}\nlet a = [];\nfor (let i = 0; i < 100; i++) a.push(new ArrayBuffer(1024 * 1024));\nreturn a.length;"
        })
        .to_string(),
        parent_call_id: None,
    };
    let result = handle.execute(&call).expect("the guest answers");
    assert_eq!(
        result.status,
        ToolResultStatus::Ok,
        "a 100 MiB script fits in the manifest's 512 MiB: {}",
        result.content
    );
    assert!(result.content.contains("100"), "{}", result.content);
}
