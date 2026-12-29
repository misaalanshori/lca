//! Gh #171 slice 6: the optional `command-argv` export's host half.
//!
//! The host probes the component for `lca:ext/command-argv` at load and builds
//! the companion world only when present, exactly like `cli-spec`. The frozen
//! pre-change conformance component still loads and answers its old
//! joined-string path.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ScopeRoots};

const MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");
const FIXTURE: &[u8] = include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");
const PRE_COMMAND_ARGV: &[u8] =
    include_bytes!("../../../tests/data/pre-command-argv/conformance-tool-world.wasm");

struct AllowPrompt;

impl PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
        false
    }
}

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-command-argv-171f-{tag}"));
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
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

// Verifies: gh #171 slice 6 - a component exporting the optional
// `command-argv` interface gets the args list; the scaffold's `argv` mode
// reports every word, including an empty word and an embedded space.
#[test]
fn the_wasm_handle_routes_command_argv_to_the_optional_export() {
    let mut host = ExtHost::new(limits(), env("new"));
    let handle = host.load(FIXTURE, MANIFEST).expect("the fixture loads");
    let args = vec![
        "argv".to_string(),
        "hello world".to_string(),
        String::new(),
        "tail".to_string(),
    ];
    let plan = handle
        .invoke_command_argv("probe", "argv hello world  tail", &args)
        .expect("the argv export answers");
    assert_eq!(
        plan,
        vec![lca_protocol::CommandEffect::ShowWidget(
            "argc=4\n[0]=argv\n[1]=hello world\n[2]=\n[3]=tail".to_string()
        )]
    );
}

// Verifies: gh #171 slice 6 - a pre-change command guest (exports only
// `command-spec` + `invoke`) still loads, and the trait default forwards the
// joined string to its slice-1 `invoke` path.
#[test]
fn a_pre_command_argv_guest_still_loads_and_receives_the_joined_string() {
    let mut host = ExtHost::new(limits(), env("old"));
    let handle = host
        .load(PRE_COMMAND_ARGV, MANIFEST)
        .expect("the pre-change fixture still loads");
    let args = vec![
        "echo:hello".to_string(),
        "world".to_string(),
        "--help".to_string(),
    ];
    let plan = handle
        .invoke_command_argv("probe", &args.join(" "), &args)
        .expect("the old invoke path answers");
    assert_eq!(
        plan,
        vec![lca_protocol::CommandEffect::ShowWidget(
            "echo:hello world --help".to_string()
        )]
    );
}
