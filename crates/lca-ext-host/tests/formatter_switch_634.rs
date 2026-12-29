//! Gh #634 slice 2: `/formatter off` is a switch **one** authority owns, and the
//! hook world reads it.
//!
//! A WASM extension's worlds are separate `Store`s: separate linear memories,
//! instantiated independently. The formatter kept its switch in a guest `static`,
//! so the command world's `off` wrote a flag the `hooks-tool-result` world could
//! never see - which makes the switch either a no-op or a coin flip depending on
//! which instance ran first, the "state in a value that is not the authority"
//! defect of this batch.
//!
//! The authority is now the extension's own `state` bag (always granted,
//! identity-scoped by the host). These rows drive the **committed component**
//! through one `ExtHost`: the same handle answers the command and the hook, so a
//! per-instance `static` cannot pass them, and the observable is the hook's own
//! log line (what the guest decided) plus the bag itself.
//!
//! The component is rebuilt by `scripts/wasm-check.sh` and committed beside its
//! source, like every other first-party fixture; that gate also compares this
//! file's interface against a fresh build, so a stale fixture fails there rather
//! than passing here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
#![allow(unsafe_code)] // the env sandbox below: see the SAFETY note

use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch;
use lca_ext_host::ExtensionLimits;
use lca_ext_host::{ExtHost, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};

const NAME: &str = "formatter";
const MANIFEST: &str = include_str!("../../../extensions/formatter/extension.toml");
const COMPONENT: &[u8] = include_bytes!("../../../extensions/formatter/fixtures/component.wasm");

/// The grants `extensions/formatter/extension.toml` declares: `process` for the
/// formatter binaries and workspace read-write for the files. Written here
/// rather than imported, because this crate takes the extension as **bytes**, not
/// as a dependency (the same rule the other bundled-component rows follow).
fn grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        fs: vec![
            lca_permissions::ScopeGrant::parse("workspace", lca_permissions::FsMode::ReadWrite)
                .expect("the manifest's own scope parses"),
        ],
        fs_declared: true,
        process: true,
        ..Default::default()
    }
}

struct Always;
impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

/// A loaded formatter component plus the engine it runs against, so the row can
/// ask the bag directly as well as the guest.
struct Fixture {
    /// The handle the host returned - **concrete**, so `captured_logs` is
    /// reachable: the hook's own words are the observable.
    handle: Arc<lca_ext_host::WasmExtension>,
    cap: Arc<lca_tools::Capabilities>,
}

fn fixture(tag: &str) -> Fixture {
    let root = lca_testkit::scratch_path(&format!("formatter-switch-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let roots = ScopeRoots {
        workspace: root.join("project"),
        private: root.join("private"),
        home_config: root.join("config"),
        temp: root.join("tmp"),
        state_dir: root.join("data"),
    };
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants.json")).expect("store"),
    ));
    // The manifest's own grants: `process` and workspace read-write. The state
    // bag needs no grant (always granted), which is the rule these rows lean on.
    let cap = Arc::new(lca_tools::Capabilities::new(
        NAME,
        grants(),
        roots.clone(),
        Arc::new(Mutex::new(Always)),
        store.clone(),
        root.join("project"),
        None,
    ));
    let env = Arc::new(HostEnvironment {
        roots,
        prompt: Arc::new(Mutex::new(Always)),
        dialogs: lca_permissions::SharedDialogs::default(),
        grant_store: store,
        project: root.join("project"),
        proposals: None,
    });
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env,
    );
    // SAFETY: `lca_testkit`'s environment users serialize on its lock, and nextest
    // runs each test in its own process; the formatter's own `state` bag is the
    // subject here, not the process environment.
    let handle = Arc::new(host.load(COMPONENT, MANIFEST).expect("the component links"));
    Fixture { handle, cap }
}

/// Write a file the hook will claim (`rustfmt` owns `.rs`), and describe the
/// `write` call that produced it.
fn tool_call() -> (lca_protocol::ToolCall, lca_protocol::ToolResult) {
    (
        lca_protocol::ToolCall {
            call_id: "c1".to_string(),
            name: "write".to_string(),
            arguments: r#"{"path":"src/a.rs"}"#.to_string(),
            parent_call_id: None,
        },
        lca_protocol::ToolResult::ok("c1", "wrote"),
    )
}

/// Run one tool-result hook and hand back what the guest logged for it.
///
/// The host drives the guest on a runtime (ADR-0014), so the future is awaited
/// there rather than polled by hand: a manual poll answers `Pending` because
/// nothing is driving the blocking pool it waits on.
fn hook_logs(
    runtime: &tokio::runtime::Runtime,
    handle: &Arc<lca_ext_host::WasmExtension>,
) -> Vec<String> {
    let before = handle.captured_logs().len();
    let (call, result) = tool_call();
    let patch = runtime
        .block_on(handle.on_tool_result(&call, &result))
        .expect("the hook answers");
    assert_eq!(
        patch,
        lca_protocol::ToolResultPatch::default(),
        "the formatter's patch is identity, always"
    );
    handle.captured_logs().into_iter().skip(before).collect()
}

// Verifies: gh #634 slice 2 - the switch is written by the command world and read
// by the hook world, in one session, through one handle.
//
// Three steps, because the interesting fact is that the *same* state survives
// across two worlds: on (default) formats, `off` stops it, `on` restores it. A
// guest `static` passes step 1 and fails step 2 or 3 depending on which instance
// happened to run first - which is exactly the defect.
#[test]
fn the_wasm_formatter_switch_is_read_by_the_hook() {
    // The host drives guests on a Tokio runtime (ADR-0014), so the row owns one.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let _guard = runtime.enter();
    let fx = fixture("switch");

    // 0. The command must be **registered**, not merely invokable: a spec that is
    // missing is a `/formatter` the user cannot type at all.
    let specs = fx
        .handle
        .command_specs()
        .expect("the command world answers");
    assert!(
        specs.iter().any(|spec| spec.name == "formatter"),
        "the spec is registered: {specs:?}"
    );

    // 1. Fresh install: the key is absent, which reads as on.
    assert_eq!(
        fx.cap.state_read("enabled").expect("state reads"),
        None,
        "a fresh install has not written the switch"
    );
    let logs = hook_logs(&runtime, &fx.handle);
    assert!(
        logs.iter()
            .any(|line| line.contains("rustfmt") && line.contains("src/a.rs")),
        "the hook decided a formatter claims the file: {logs:?}"
    );

    // 2. `/formatter off` - the command world writes the one authority.
    let effects = fx
        .handle
        .invoke_command("formatter", "off")
        .expect("the command answers");
    assert!(
        !effects.is_empty(),
        "the command reports what it did: {effects:?}"
    );
    assert_eq!(
        fx.cap.state_read("enabled").expect("state reads"),
        Some(b"0".to_vec()),
        "the switch lives in the extension's state bag, where the hook can read it"
    );
    let logs = hook_logs(&runtime, &fx.handle);
    assert!(
        logs.is_empty(),
        "with the switch off the hook decides nothing and logs nothing: {logs:?}"
    );

    // 3. `/formatter on` again: the same bag, the same hook, formatting back on.
    let _ = fx
        .handle
        .invoke_command("formatter", "on")
        .expect("the command answers");
    assert_eq!(
        fx.cap.state_read("enabled").expect("state reads"),
        Some(b"1".to_vec())
    );
    let logs = hook_logs(&runtime, &fx.handle);
    assert!(
        logs.iter().any(|line| line.contains("rustfmt")),
        "the hook reads the same authority back on: {logs:?}"
    );
}
