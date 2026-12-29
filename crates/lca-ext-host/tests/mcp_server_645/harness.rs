//! The gh #645 harness: the fresh component, the sandbox, and the prompt the
//! rows answer through. Phase 1's stdio rows and phase 2's HTTP rows share it.
//!
//! Split out of `mcp_server_645.rs` when the phase-2 rows arrived (gate 11's
//! shape: an integration-test root is a crate root, so a sibling is reached with
//! `#[path]` and lives in a subdirectory, which is not itself a test binary).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lca_ext_host::{ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::ToolCall;

pub(crate) const MANIFEST: &str = include_str!("../../../../extensions/mcp-server/extension.toml");

/// The fresh component `scripts/wasm-check.sh` leaves behind. No committed
/// fixture: this component cannot answer a canonical call without its server,
/// so the `fixture_current` walk would have no probe for it - the fresh
/// artifact is the test's input, the same rule `bundled_wasm.rs` follows.
pub(crate) fn fresh_component() -> Option<Vec<u8>> {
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
pub(crate) const NAME: &str = "mcp-server";

/// Drive a dispatch future on the test's own runtime (the same shape
/// `nested_parent_149` uses: `execute_tool` hops to the blocking pool).
pub(crate) fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(future)
}

pub(crate) struct Always;

impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        true
    }
}

pub(crate) struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    pub(crate) fn new(tag: &str) -> Sandbox {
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

    /// The same environment, with the row's own prompt (for the rows that count
    /// questions).
    pub(crate) fn env_with_prompt(
        &self,
        prompt: Arc<Mutex<dyn lca_permissions::PermissionPrompt>>,
    ) -> Arc<HostEnvironment> {
        Arc::new(HostEnvironment {
            roots: ScopeRoots {
                workspace: self.root.join("workspace"),
                private: self.root.join("private"),
                home_config: self.root.join("config"),
                temp: self.root.join("tmp"),
                state_dir: self.root.join("data"),
            },
            prompt,
            grant_store: Arc::new(Mutex::new(
                GrantStore::open(&self.root.join("grants.json")).expect("store"),
            )),
            project: self.root.join("workspace"),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        })
    }

    pub(crate) fn env(&self) -> Arc<HostEnvironment> {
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

pub(crate) fn limits(fuel_per_call: u64) -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

pub(crate) fn call(name: &str, arguments: &str) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: name.to_string(),
        arguments: arguments.to_string(),
        parent_call_id: None,
    }
}

/// The component with no `[capabilities.process]`: the world still links (the
/// host provides every import in a denied state), and the spawn is refused.
pub(crate) fn manifest_without_process() -> String {
    format!(
        "name = \"{NAME}\"\nversion = \"0.1.0\"\nabi = \"0.7\"\nworlds = [\"tool-catalog\"]\n\
         description = \"No process grant.\"\n"
    )
}

pub(crate) fn spec_named<'a>(
    specs: &'a [lca_protocol::ToolSpec],
    suffix: &str,
) -> &'a lca_protocol::ToolSpec {
    specs
        .iter()
        .find(|spec| spec.name.ends_with(suffix))
        .unwrap_or_else(|| panic!("a tool ending in {suffix}: {specs:?}"))
}
