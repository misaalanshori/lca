//! Gh #645 phase 1: an external MCP server behind the extension sandbox.
//!
//! The guest (`extensions/mcp-server`) speaks JSON-RPC over the host's
//! `process` pipes and exports the server's tools through the `tool-catalog`
//! world. These rows drive the **committed component** through the real host:
//! the fixture server is a Python script on the workspace, so the process never
//! leaves the sandbox's declared command.
//!
//! Unix-only: the fixture is a `#!/usr/bin/env python3` script and the test
//! relies on a POSIX executable bit. The client rules that do not need a
//! process (id matching, timeout, notifications) have their own native rows in
//! the extension crate; this file is the sandbox boundary.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResultStatus};

const MANIFEST: &str = include_str!("../../../extensions/mcp-server/extension.toml");

/// The fresh component `scripts/wasm-check.sh` leaves behind. No committed
/// fixture: this component cannot answer a canonical call without its server,
/// so the `fixture_current` walk would have no probe for it - the fresh
/// artifact is the test's input, the same rule `bundled_wasm.rs` follows.
fn fresh_component() -> Option<Vec<u8>> {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    let path = target.join("wasm32-wasip2/release/mcp_server.wasm");
    if path.is_file() {
        return Some(std::fs::read(&path).expect("read the fresh component"));
    }
    if std::env::var_os("LCA_REQUIRE_WASM").is_some() {
        panic!(
            "the mcp-server component is absent at {}; run scripts/wasm-check.sh",
            path.display()
        );
    }
    eprintln!(
        "skip: {} is absent; run scripts/wasm-check.sh to build it",
        path.display()
    );
    None
}
const NAME: &str = "mcp-server";

/// Drive a dispatch future on the test's own runtime (the same shape
/// `nested_parent_149` uses: `execute_tool` hops to the blocking pool).
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(future)
}

struct Always;

impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        true
    }
}

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let root = lca_testkit::scratch_path(&format!("lca-mcp-server-{tag}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        // The declared command is `./mcp-fixture`, relative to the workspace.
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../extensions/mcp-server/tests/mcp-fixture");
        let target = root.join("workspace/mcp-fixture");
        std::fs::copy(&script, &target).expect("copy the fixture server");
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&target).expect("metadata").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&target, permissions).expect("chmod the fixture");
        }
        Sandbox { root }
    }

    fn env(&self) -> Arc<HostEnvironment> {
        Arc::new(HostEnvironment {
            roots: ScopeRoots {
                workspace: self.root.join("workspace"),
                private: self.root.join("private"),
                home_config: self.root.join("config"),
                temp: self.root.join("tmp"),
                state_dir: self.root.join("data"),
            },
            prompt: Arc::new(Mutex::new(Always)),
            grant_store: Arc::new(Mutex::new(
                GrantStore::open(&self.root.join("grants.json")).expect("store"),
            )),
            project: self.root.join("workspace"),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        })
    }
}

fn limits(fuel_per_call: u64) -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call,
        log_limit_bytes: 4096,
    }
}

fn call(name: &str, arguments: &str) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: arguments.to_string(),
        parent_call_id: None,
    }
}

/// The component with no `[capabilities.process]`: the world still links (the
/// host provides every import in a denied state), and the spawn is refused.
fn manifest_without_process() -> String {
    format!(
        "name = \"{NAME}\"\nversion = \"0.1.0\"\nabi = \"0.7\"\nworlds = [\"tool-catalog\"]\n\
         description = \"No process grant.\"\n"
    )
}

fn spec_named<'a>(specs: &'a [lca_protocol::ToolSpec], suffix: &str) -> &'a lca_protocol::ToolSpec {
    specs
        .iter()
        .find(|spec| spec.name.ends_with(suffix))
        .unwrap_or_else(|| panic!("a tool ending in {suffix}: {specs:?}"))
}

// Verifies: gh #645 - the server's tools are listed through the catalog world,
// with the schemas the server declared.
#[test]
fn an_mcp_servers_tools_are_listed_through_the_tool_world() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let sandbox = Sandbox::new("list");
    let mut host = ExtHost::new(limits(100_000_000), sandbox.env());
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension.tool_specs().expect("the catalog lists");
    assert!(
        specs.len() >= 5,
        "echo, snapshot, noise, hang and spin: {specs:?}"
    );
    let echo = spec_named(&specs, "echo");
    assert_eq!(echo.description, "Echoes its text argument back.");
    assert!(
        echo.parameters.to_string().contains("\"text\""),
        "the server's inputSchema crosses: {}",
        echo.parameters
    );
    let _ = spec_named(&specs, "snapshot");
}

// Verifies: gh #645 - a call reaches the server and its text and structured
// payload come back through the catalog result.
#[test]
fn a_tool_call_reaches_the_server_and_its_result_comes_back() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let sandbox = Sandbox::new("call");
    let mut host = ExtHost::new(limits(100_000_000), sandbox.env());
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension.tool_specs().expect("the catalog lists");
    let echo = spec_named(&specs, "echo").name.clone();
    let result = block_on(extension.execute_tool(&call(&echo, r#"{"text":"hello"}"#)))
        .expect("the call runs");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert_eq!(result.content, "echo: hello");

    let snapshot = spec_named(&specs, "snapshot").name.clone();
    let result =
        block_on(extension.execute_tool(&call(&snapshot, "{}"))).expect("the snapshot runs");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert_eq!(result.content, "snapshot taken");
    let structured = result
        .extras
        .get("structured_content")
        .expect("structured content crosses as the declared extras key");
    assert!(
        structured.contains("\"kind\":\"snapshot\""),
        "the payload is the server's: {structured}"
    );
}

// Verifies: gh #645 - a reply for an unknown id is dropped by the guest, and
// the real reply (sent after it) is the one that answers the call.
#[test]
fn a_reply_for_an_unknown_id_is_dropped() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let sandbox = Sandbox::new("noise");
    let mut host = ExtHost::new(limits(100_000_000), sandbox.env());
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension.tool_specs().expect("the catalog lists");
    let noise = spec_named(&specs, "noise").name.clone();
    let result = block_on(extension.execute_tool(&call(&noise, r#"{"text":"still here"}"#)))
        .expect("the call runs");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert_eq!(result.content, "echo: still here");
}

// Verifies: gh #645, FR-PERM-3 - a manifest without `process` cannot spawn, the
// refusal is recorded, and nothing is listed (the guest's error is named, not
// silently turned into an empty catalog that pretends the server has no tools).
#[test]
fn an_undeclared_capability_is_refused_at_the_import_boundary() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let sandbox = Sandbox::new("denied");
    let mut host = ExtHost::new(limits(100_000_000), sandbox.env());
    let extension = host
        .load(&fixture, &manifest_without_process())
        .expect("the world links with the import denied");
    let specs = extension
        .tool_specs()
        .expect("an empty catalog is not an error");
    assert!(specs.is_empty(), "no tools without the spawn: {specs:?}");
    assert!(
        extension.denial_count() >= 1,
        "the refused spawn is recorded"
    );
    assert!(
        extension
            .denials()
            .iter()
            .any(|denial| denial.capability == "process"),
        "the denial names process: {:?}",
        extension.denials()
    );
}

// Verifies: gh #645 - the guest is bounded: a spinning tool traps on fuel
// instead of hanging the turn (the probe's fuel pin, on this guest).
#[test]
fn the_extension_is_bounded() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let sandbox = Sandbox::new("fuel");
    let mut host = ExtHost::new(limits(5_000_000), sandbox.env());
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension.tool_specs().expect("the catalog lists");
    let spin = spec_named(&specs, "spin").name.clone();
    let error = block_on(extension.execute_tool(&call(&spin, "{}")))
        .expect_err("the spin exhausts the fuel");
    let text = format!("{error:?}").to_lowercase();
    assert!(
        text.contains("fuel") || text.contains("trap") || text.contains("exhaust"),
        "the failure names the bound: {error:?}"
    );
}
