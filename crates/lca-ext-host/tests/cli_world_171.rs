//! Gh #171 slice 2: the `cli` world's host half - the link-time capability
//! refusal, argv/exit/stdio plumbing at the host boundary, and the precedence
//! between `cli` and the `command` world's registered verb.
//!
//! The fixture is `extensions/cli-probe/fixtures/component.wasm`, a
//! wasm32-wasip2 component that declares both `command` (the verb name and
//! slash behaviour) and `cli` (`wasi:cli/run`). The CLI subprocess rows live
//! in `crates/lca-cli/tests/cli_world_171b.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, LoadError};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::CommandEffect;

const MANIFEST: &str = include_str!("../../../extensions/cli-probe/extension.toml");
const FIXTURE: &[u8] = include_bytes!("../../../extensions/cli-probe/fixtures/component.wasm");

/// The same manifest with the `[capabilities.cli]` grant removed, for the
/// link-time refusal row.
fn manifest_without_cli() -> String {
    let mut out = String::new();
    for line in MANIFEST.lines() {
        if line.trim_start().starts_with("[capabilities.cli]") {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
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
    let root = lca_testkit::scratch_path(&format!("lca-cli-world-{tag}"));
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

fn load(tag: &str) -> lca_ext_host::WasmExtension {
    let mut host = ExtHost::new(limits(), env(tag));
    host.load(FIXTURE, MANIFEST).expect("the cli probe loads")
}

// Verifies: gh #171 slice 2 - a manifest declaring the `cli` world without
// `[capabilities.cli]` is refused at link time, naming the capability, and no
// extension handle exists to run anything.
#[test]
fn a_cli_world_without_the_capability_is_refused_at_link_time_by_name() {
    let mut host = ExtHost::new(limits(), env("no-capability"));
    let manifest = manifest_without_cli();
    assert!(
        !manifest.contains("[capabilities.cli]"),
        "the fixture manifest controls this row: {manifest}"
    );
    let err = host
        .load(FIXTURE, &manifest)
        .err()
        .expect("a cli world needs the cli capability");
    assert!(
        matches!(err, LoadError::Link(_)),
        "the refusal is a link failure, not a runtime denial: {err:?}"
    );
    let text = err.to_string();
    assert!(
        text.contains("`cli`"),
        "the refusal names the capability: {text}"
    );
    assert!(
        text.contains("[capabilities.cli]"),
        "and names the grant that fixes it: {text}"
    );
}

// Verifies: gh #171 slice 2 - the guest's `wasi:cli/exit` code reaches the
// host as a return code (not a trap), and a clean `run` result maps ok/err to
// 0/1.
#[test]
fn a_cli_world_exit_status_reaches_the_host_as_a_code() {
    let handle = load("exit-code");
    let exit7 = handle
        .run_cli(&[
            "cli-probe.probe".to_string(),
            "exit".to_string(),
            "7".to_string(),
        ])
        .expect("exit-with-code is an exit status, not an error");
    assert_eq!(exit7, 7, "the chosen code is carried as-is");
    let ok = handle
        .run_cli(&["cli-probe.probe".to_string(), "quiet".to_string()])
        .expect("a clean run returns");
    assert_eq!(ok, 0, "ok from wasi:cli/run is exit 0");
    let err = handle
        .run_cli(&["cli-probe.probe".to_string(), "fail".to_string()])
        .expect("err from wasi:cli/run is an exit status");
    assert_eq!(err, 1, "err from wasi:cli/run is exit 1");
}

// Verifies: gh #171 slice 2 - a guest trap is an `ExtensionDispatch` failure
// naming the extension and the crash (never a host panic), which the CLI turns
// into a non-zero exit.
#[test]
fn a_cli_world_guest_trap_is_a_dispatch_failure_not_a_panic() {
    let handle = load("trap");
    let err = handle
        .run_cli(&["cli-probe.probe".to_string(), "trap".to_string()])
        .expect_err("the unreachable instruction traps");
    let text = err.to_string();
    assert!(
        text.contains("cli-probe"),
        "the failure names the extension: {text}"
    );
    assert!(
        text.contains("crashed"),
        "and says what happened in the user's words: {text}"
    );
}

// Verifies: gh #171 slice 2 - a component declaring both worlds keeps its
// `command` world for the interactive slash route; the `cli` world is what
// `lca <verb>` runs (the CLI subprocess row asserts the precedence itself).
#[test]
fn the_command_world_still_answers_when_the_cli_world_is_declared() {
    let handle = load("both-worlds");
    let plan = handle
        .invoke_command("probe", "")
        .expect("the command world still serves the slash route");
    assert_eq!(
        plan,
        vec![CommandEffect::ShowWidget(
            "cli-probe command world (interactive route)".to_string()
        )]
    );
}

/// The `cli-probe` component frozen before gh #171 slice 3 added the optional
/// `cli-spec` export.
const PRE_CLI_SPEC: &[u8] = include_bytes!("../../../tests/data/pre-cli-spec/cli-probe.wasm");

// Verifies: gh #171 slice 3 - the optional `cli-spec` export is read from the
// current guest, and a slice-2 `cli` guest built before it existed still loads
// and runs with no spec (so the new export is genuinely optional at load).
#[test]
fn a_slice_two_cli_guest_without_the_spec_export_still_loads_and_runs() {
    let mut host = ExtHost::new(limits(), env("pre-cli-spec"));
    let old = host
        .load(PRE_CLI_SPEC, MANIFEST)
        .expect("the slice-2 component still links");
    assert_eq!(
        old.cli_spec().expect("no transport error"),
        None,
        "a guest without the cli-spec export reports no spec"
    );
    assert_eq!(
        old.run_cli(&["cli-probe.probe".to_string(), "quiet".to_string()])
            .expect("the old cli guest still runs"),
        0
    );
    let plan = old
        .invoke_command("probe", "")
        .expect("and its command world still answers");
    assert_eq!(
        plan,
        vec![CommandEffect::ShowWidget(
            "cli-probe command world (interactive route)".to_string()
        )]
    );

    let mut host = ExtHost::new(limits(), env("with-cli-spec"));
    let new = host.load(FIXTURE, MANIFEST).expect("the probe loads");
    let spec = new
        .cli_spec()
        .expect("the spec export is readable")
        .expect("the fixture exports cli-spec");
    assert_eq!(spec.name, "probe");
    assert_eq!(spec.hint, "echo|stdin|exit N|fail|trap");
    assert!(
        spec.description
            .as_deref()
            .is_some_and(|text| text.contains("CLI delegation probe")),
        "the description crosses: {spec:?}"
    );
}
