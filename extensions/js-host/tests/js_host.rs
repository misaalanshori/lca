//! Gh #192 phases P0/P2 (ADR-0060): the committed `js-host` component exports
//! the `tool` world, links against the current ABI with only the `tools`
//! capability grant plus the always-granted state/session-turns imports, and
//! answers its canonical QuickJS probe deterministically under the real
//! `ExtHost`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use js_host::{MANIFEST, PROBE_RESULT, TOOL_NAME};
use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_abi::World;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResultStatus};
use wasmparser::{Parser, Payload};

const COMPONENT: &[u8] = include_bytes!("../fixtures/component.wasm");

struct Always;
impl PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn host(tag: &str) -> ExtHost {
    let root = lca_testkit::scratch_path(&format!("lca-js-host-192-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let roots = ScopeRoots {
        workspace: root.join("workspace"),
        private: root.join("private"),
        home_config: root.join("config"),
        temp: root.join("tmp"),
        state_dir: root.join("data"),
    };
    ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        Arc::new(HostEnvironment {
            roots,
            prompt: Arc::new(Mutex::new(Always)),
            grant_store: Arc::new(Mutex::new(
                GrantStore::open(&root.join("grants.json")).expect("grant store"),
            )),
            project: root.join("workspace"),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        }),
    )
}

/// Top-level component imports and exports by full external name.
fn component_interface(bytes: &[u8]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut imports = BTreeSet::new();
    let mut exports = BTreeSet::new();
    let mut depth = 0usize;
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.expect("committed fixture parses as a component") {
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => depth += 1,
            Payload::End(_) => depth = depth.saturating_sub(1),
            Payload::ComponentImportSection(reader) if depth == 0 => {
                for import in reader {
                    let import = import.expect("component import");
                    imports.insert(import.name.full_name().into_owned());
                }
            }
            Payload::ComponentExportSection(reader) if depth == 0 => {
                for export in reader {
                    let export = export.expect("component export");
                    exports.insert(export.name.full_name().into_owned());
                }
            }
            _ => {}
        }
    }
    (imports, exports)
}

// Verifies: gh #192 P0/P2/P3 row - the committed component is a `wasm32-wasip2`
// component exporting the `tool`, `tool-catalog`, `command` and `hooks` worlds,
// and it imports only the shared types, WASI preview2, the always-granted
// state/log/session-turns/ui-dialogs/trust imports, and the fs/tools granted
// imports (net is linked denied until a manifest grants it): never process or
// pty.
#[test]
fn the_js_host_component_builds_for_wasm32_wasip2_and_links_the_tool_world() {
    let (imports, exports) = component_interface(COMPONENT);
    let lca_imports: BTreeSet<String> = imports
        .iter()
        .filter(|name| name.starts_with("lca:"))
        .cloned()
        .collect();
    let expected: BTreeSet<String> = [
        "lca:ext/types@0.7.0",
        "lca:host/state@0.7.0",
        "lca:host/session-turns@0.7.0",
        "lca:host/tools@0.7.0",
        "lca:host/log@0.7.0",
        "lca:host/fs@0.7.0",
        "lca:host/ui-dialogs@0.7.0",
        "lca:host/net@0.7.0",
        "lca:host/trust@0.7.0",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(
        lca_imports, expected,
        "P3 imports types, state/session-turns/log/ui-dialogs/trust, and the fs/tools/net interfaces (gh #192 P3)"
    );
    for import in &imports {
        assert!(
            import.starts_with("lca:") || import.starts_with("wasi:"),
            "unexpected host import `{import}`"
        );
        for forbidden in ["lca:host/process@", "lca:host/pty@"] {
            assert!(
                !import.starts_with(forbidden),
                "the manifest grants no `{forbidden}` capability, but the component imports `{import}`"
            );
        }
    }
    for expected in [
        "lca:ext/tool-schema@0.7.0",
        "lca:ext/execute@0.7.0",
        "lca:ext/catalog@0.7.0",
        "lca:ext/catalog-run@0.7.0",
        "lca:ext/command-spec@0.7.0",
        "lca:ext/invoke@0.7.0",
        "lca:ext/hook-pre-turn@0.7.0",
        "lca:ext/hook-pre-tool-use@0.7.0",
        "lca:ext/hook-post-tool-use@0.7.0",
        "lca:ext/hook-post-turn-end@0.7.0",
        "lca:ext/hook-attention-required@0.7.0",
        "lca:ext/hook-session-close@0.7.0",
    ] {
        assert!(
            exports.contains(expected),
            "the component exports `{expected}`: {exports:?}"
        );
    }

    assert_eq!(
        MANIFEST.matches("[capabilities.").count(),
        2,
        "P3 declares exactly the tools and fs grants:\n{MANIFEST}"
    );
    assert!(
        MANIFEST.contains("[capabilities.tools]"),
        "P3 declares the tools grant:\n{MANIFEST}"
    );
    assert!(
        MANIFEST.contains("reason = \""),
        "the tools grant carries its consent reason:\n{MANIFEST}"
    );
    assert!(
        MANIFEST.contains("workspace = \"read\"") && MANIFEST.contains("private = \"read-write\""),
        "P3 grants workspace read and private read-write for dynamic .js files:\n{MANIFEST}"
    );
    assert!(
        MANIFEST.contains("worlds = [\"tool\", \"tool-catalog\", \"command\", \"hooks\"]"),
        "the manifest declares the four worlds:\n{MANIFEST}"
    );

    let mut host = host("link");
    let handle = host
        .load(COMPONENT, MANIFEST)
        .expect("the committed js-host fixture links on the current host");
    assert_eq!(handle.name(), "js-host");
    assert!(handle.is_enabled());
    for world in [
        World::Tool,
        World::ToolCatalog,
        World::Command,
        World::Hooks,
    ] {
        assert!(handle.worlds().contains(&world), "missing world {world:?}");
    }
}

// Verifies: gh #192 P0 row - the committed component runs its canonical call
// through the real ExtHost: QuickJS evaluates the fixed probe expression,
// returns the deterministic result twice in a row, consumes fuel, and records
// no capability denial.
#[test]
fn the_js_host_fixture_answers_its_canonical_call() {
    let mut host = host("canonical");
    let handle = host
        .load(COMPONENT, MANIFEST)
        .expect("the committed js-host fixture loads");
    let spec = handle.schema().expect("tool schema");
    assert_eq!(spec.name, TOOL_NAME);
    assert!(
        spec.parameters.to_string().contains("\"code\""),
        "P1 adds the optional code property to the probe schema: {}",
        spec.parameters
    );

    let call = ToolCall {
        call_id: "probe".to_string(),
        name: TOOL_NAME.to_string(),
        arguments: "{}".to_string(),
        parent_call_id: None,
    };
    let first = handle.execute(&call).expect("first probe call answers");
    assert_eq!(first.status, ToolResultStatus::Ok, "{}", first.content);
    assert_eq!(first.content, PROBE_RESULT);
    assert!(!first.truncated);
    let fuel = handle.last_call_fuel().expect("the call recorded its fuel");
    assert!(fuel > 0, "QuickJS evaluation consumed fuel");

    let second = handle.execute(&call).expect("second probe call answers");
    assert_eq!(
        second.content, first.content,
        "the canonical call is deterministic within a run"
    );
    assert_eq!(handle.denial_count(), 0, "no capability was attempted");
}
