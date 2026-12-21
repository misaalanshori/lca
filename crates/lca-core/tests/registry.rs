//! Dispatch-table tests: name namespaces, reserved built-ins, and
//! collision handling (FR-EXT-11), with both delivery modes registered
//! through the one trait (FR-EXT-6). Gh #584's late-landing rows live at the
//! end.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::Arc;

use lca_core::ExtensionRegistry;
use lca_ext_abi::{DeliveryMode, ExtensionDispatch, World};
use lca_protocol::{
    CliSpec, CommandEffect, CommandSpec, DispatchError, HookAction, ToolCall, ToolSpec,
};

struct FakeExt {
    name: String,
    delivery: DeliveryMode,
    worlds: Vec<World>,
    tools: Vec<ToolSpec>,
    commands: Vec<CommandSpec>,
    cli: Option<CliSpec>,
    slots: Vec<String>,
    patch: Option<lca_protocol::ToolCallPatch>,
    /// How many times the registry told this handle it was disabled (gh #629 §3).
    disabled_calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl FakeExt {
    fn new(name: &str) -> FakeExt {
        FakeExt {
            name: name.to_string(),
            delivery: DeliveryMode::Wasm,
            worlds: Vec::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            cli: None,
            slots: Vec::new(),
            patch: None,
            disabled_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    /// Answer every `tool_call` hook with this patch (gh #45's chain).
    fn with_patch(mut self, patch: lca_protocol::ToolCallPatch) -> FakeExt {
        self.worlds.push(World::HooksToolCall);
        self.patch = Some(patch);
        self
    }

    fn with_tool(mut self, tool: &str) -> FakeExt {
        self.worlds.push(World::Tool);
        self.tools.push(ToolSpec {
            name: tool.to_string(),
            description: "test tool".to_string(),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: None,
            exposure: ToolExposure::Direct,
            namespace: None,
            annotations: None,
            extras: Default::default(),
        });
        self
    }

    fn with_compaction(mut self) -> FakeExt {
        self.worlds.push(World::Compaction);
        self
    }

    fn with_command(mut self, leaf: &str) -> FakeExt {
        self.worlds.push(World::Command);
        self.commands.push(CommandSpec {
            name: leaf.to_string(),
            hint: String::new(),
            completion: lca_protocol::Completion::None,
            extras: Default::default(),
        });
        self
    }

    fn with_dialog_command(mut self, leaf: &str) -> FakeExt {
        self.worlds.push(World::Command);
        let mut extras = std::collections::BTreeMap::new();
        extras.insert("dialogs".to_string(), "true".to_string());
        self.commands.push(CommandSpec {
            name: leaf.to_string(),
            hint: String::new(),
            completion: lca_protocol::Completion::None,
            extras,
        });
        self
    }

    /// Add the `cli` world, optionally with the optional `cli-spec` export.
    fn with_cli(mut self, spec: Option<CliSpec>) -> FakeExt {
        self.worlds.push(World::Cli);
        self.cli = spec;
        self
    }

    fn native(mut self) -> FakeExt {
        self.delivery = DeliveryMode::Native;
        self
    }

    fn claiming(mut self, slot: &str) -> FakeExt {
        self.slots.push(slot.to_string());
        self
    }
}

impl ExtensionDispatch for FakeExt {
    fn name(&self) -> &str {
        &self.name
    }
    fn delivery(&self) -> DeliveryMode {
        self.delivery
    }
    fn worlds(&self) -> Vec<World> {
        self.worlds.clone()
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Ok(self.tools.clone())
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: self.name.clone(),
            world: "tool",
        })))
    }

    fn on_pre_tool_use<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<HookAction, DispatchError>> {
        Box::pin(std::future::ready(Ok(HookAction::Allow)))
    }
    fn on_tool_call<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolCallPatch, DispatchError>> {
        Box::pin(std::future::ready(Ok(self
            .patch
            .clone()
            .unwrap_or_default())))
    }

    fn on_post_tool_use<'a>(
        &'a self,
        _observation: &'a lca_protocol::PostToolObservation,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_post_turn_end(
        &self,
        _status: lca_protocol::TurnStatus,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<(), DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_attention_required<'a>(
        &'a self,
        _reason: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_session_close(&self) -> lca_ext_abi::DispatchFuture<'static, Result<(), DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Ok(self.commands.clone())
    }
    fn invoke_command(
        &self,
        name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Ok(vec![CommandEffect::ShowWidget(format!(
            "{}:{name}",
            self.name
        ))])
    }
    fn cli_spec(&self) -> Result<Option<CliSpec>, DispatchError> {
        Ok(self.cli.clone())
    }

    fn builtin_command_slots(&self) -> Vec<String> {
        self.slots.clone()
    }
    fn on_disabled(&self) {
        self.disabled_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

fn spec_name(tool: &str) -> ToolSpec {
    ToolSpec {
        name: tool.to_string(),
        description: String::new(),
        parameters: serde_json::json!({}),
        output_schema: None,
        exposure: ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras: Default::default(),
    }
}

// Verifies: FR-EXT-11 (an extension registering a built-in tool name
// loses the name; the built-in registration stays).
#[test]
fn builtin_tool_names_are_reserved() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("greedy").with_tool("read")));
    assert!(
        registry.tool_owner("read").is_none(),
        "built-in keeps the name"
    );
    let collisions = registry.collisions();
    assert_eq!(collisions.len(), 1);
    assert_eq!(collisions[0].kind, "tool");
    assert_eq!(collisions[0].winner, "built-in");
    assert_eq!(collisions[0].extension, "greedy");
    assert!(
        registry.enabled().count() == 1,
        "the extension keeps its other worlds"
    );
}

// Verifies: FR-EXT-11 + gh #119 (a pi-name alias is reserved like its
// canonical tool): an extension registering `find` loses to the host's
// `glob` alias the same way registering `read` loses.
#[test]
fn pi_name_aliases_are_reserved_like_builtin_tools() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("greedy").with_tool("find")));
    assert!(
        registry.tool_owner("find").is_none(),
        "the host alias keeps the name"
    );
    let collisions = registry.collisions();
    assert_eq!(collisions.len(), 1);
    assert_eq!(collisions[0].kind, "tool");
    assert_eq!(collisions[0].winner, "built-in");
    assert_eq!(collisions[0].extension, "greedy");
}

// Verifies: FR-EXT-11 (of two extensions, the earlier registration wins).
#[test]
fn the_earlier_tool_registration_wins() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("first").with_tool("widget")));
    registry.register(Arc::new(FakeExt::new("second").with_tool("widget")));

    let owner = registry.tool_owner("widget").expect("registered").clone();
    assert_eq!(owner.name(), "first");
    assert_eq!(registry.tool_specs().len(), 1, "one surviving spec");
    assert_eq!(registry.collisions().len(), 1);
    assert_eq!(registry.collisions()[0].winner, "first");
}

// Verifies: FR-EXT-11's extension identity rule: a duplicate handle is
// disabled for the session and reported.
#[test]
fn duplicate_extension_identities_disable_the_later_one() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("twin").with_command("probe")));
    registry.register(Arc::new(FakeExt::new("twin").with_command("probe")));

    let collisions = registry.collisions();
    assert_eq!(
        collisions.len(),
        1,
        "the duplicate stops at the identity check: {collisions:?}"
    );
    assert_eq!(collisions[0].kind, "extension");
    assert_eq!(collisions[0].winner, "earlier registration");
    // The second handle contributed nothing: only one command entry.
    assert_eq!(registry.command_names().len(), 1);
}

// Extension commands namespace as `<extension>.<command>` (ADR-0012's
// mechanism per the SRDD), so they cannot shadow a built-in slash name.
#[test]
fn extension_commands_are_namespaced() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("foo").with_command("stats")));
    assert_eq!(registry.command_names(), vec!["foo.stats".to_string()]);
    assert_eq!(
        registry.invoke_command("foo.stats", ""),
        Some(vec![CommandEffect::ShowWidget("foo:stats".to_string())])
    );
    assert_eq!(registry.invoke_command("stats", ""), None, "no bare shadow");
}

// Verifies: gh #224 - a command whose spec declares `extras["dialogs"] = "true"`
// is reported by the registry so the interface can invoke it off its own
// thread; a plain command is not.
#[test]
fn a_command_declaring_dialogs_is_reported_by_the_registry() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(
        FakeExt::new("revert").with_dialog_command("revert"),
    ));
    registry.register(Arc::new(FakeExt::new("plain").with_command("probe")));
    assert_eq!(
        registry.dialog_commands(),
        vec!["revert.revert".to_string()]
    );
}

// A first-party native handle fills a reserved built-in slot, which is
// how /stats moved onto the extension path (ADR-0019, the Phase 2 move).
#[test]
fn a_native_handle_fills_a_reserved_builtin_slot() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(
        FakeExt::new("stats-native")
            .with_command("stats")
            .native()
            .claiming("stats"),
    ));
    assert_eq!(registry.command_names(), vec!["stats".to_string()]);
    assert_eq!(
        registry.invoke_command("stats", ""),
        Some(vec![CommandEffect::ShowWidget(
            "stats-native:stats".to_string()
        )])
    );

    // A second claim of the same slot loses to the earlier one
    // (FR-EXT-11).
    registry.register(Arc::new(
        FakeExt::new("stats-two")
            .with_command("stats")
            .native()
            .claiming("stats"),
    ));
    let collisions = registry.collisions();
    assert_eq!(collisions.len(), 1, "{collisions:?}");
    assert_eq!(collisions[0].kind, "command");
    assert_eq!(collisions[0].winner, "stats-native");
    assert_eq!(
        registry.invoke_command("stats", ""),
        Some(vec![CommandEffect::ShowWidget(
            "stats-native:stats".to_string()
        )]),
        "the winner keeps the slot"
    );
}

// Sandboxed handles may not claim slots even if they ask (the trait
// default is not reachable from a manifest); their commands always
// namespace (FR-EXT-7's sibling rule, deny by default).
#[test]
fn wasm_handles_never_claim_builtin_slots() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(
        FakeExt::new("sandboxed")
            .with_command("stats")
            .claiming("stats"),
    ));
    assert_eq!(
        registry.command_names(),
        vec!["sandboxed.stats".to_string()]
    );
    assert!(
        registry.collisions().is_empty(),
        "namespacing needs no collision"
    );
}

// Verifies: FR-EXT-6 (both delivery modes register through the same
// trait and table — a native first-party handle sits alongside a
// sandboxed one).
#[test]
fn both_delivery_modes_share_one_table() {
    use lca_ext_abi::DeliveryMode as Mode;
    assert_eq!(Mode::Wasm.label(), "sandboxed");
    assert_eq!(Mode::Native.label(), "in-process (unsandboxed)");

    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("sandboxed").with_command("probe")));
    registry.register(Arc::new(
        FakeExt::new("native").with_command("probe").native(),
    ));
    // A native handle without a command world contributes nothing but
    // still registers through the identical path.
    assert_eq!(
        registry.command_names(),
        vec!["native.probe".to_string(), "sandboxed.probe".to_string()],
        "both namespace through the same table"
    );
    let native: Arc<dyn ExtensionDispatch> = Arc::new(FakeExt::new("native-two").native());
    assert_eq!(native.delivery(), DeliveryMode::Native);
    assert_eq!(native.name(), "native-two");
}

/// Build the real native conformance handle over scratch capabilities.
fn native_conformance_handle(tag: &str) -> Arc<dyn ExtensionDispatch> {
    let store_root = lca_testkit::scratch_path(tag);
    let _ = std::fs::remove_dir_all(&store_root);
    std::fs::create_dir_all(store_root.join("workspace")).expect("mkdir");
    let roots = lca_permissions::ScopeRoots {
        workspace: store_root.join("workspace"),
        private: store_root.join("private"),
        home_config: store_root.join("config"),
        temp: store_root.join("tmp"),
        state_dir: store_root.join("data"),
    };
    struct Allow;
    impl lca_permissions::PermissionPrompt for Allow {
        fn ask(&mut self, _: &lca_permissions::Action) -> lca_permissions::Decision {
            lca_permissions::Decision::Always
        }
        fn review_proposals(&mut self, _: &lca_permissions::ProposalDiff) -> bool {
            false
        }
    }
    let caps = Arc::new(lca_tools::Capabilities::new(
        "conformance",
        lca_tools::CapabilityGrants {
            fs: vec![
                lca_permissions::ScopeGrant::parse("workspace", lca_permissions::FsMode::ReadWrite)
                    .expect("grant"),
            ],
            fs_declared: true,
            process: true,
            pty: true,
            ..Default::default()
        },
        roots,
        Arc::new(std::sync::Mutex::new(Allow)),
        Arc::new(std::sync::Mutex::new(
            lca_permissions::GrantStore::open(&store_root.join("grants.json")).expect("store"),
        )),
        store_root.join("workspace"),
        None,
    ));
    Arc::new(conformance::NativeConformance::new(caps))
}

// The real native conformance handle registers through the same table
// (FR-EXT-6 with the Phase 2 fixture, not just a test double).
#[test]
fn the_native_conformance_handle_registers_through_the_table() {
    let handle = native_conformance_handle("lca-reg-conf");
    let mut registry = ExtensionRegistry::new();
    registry.register(handle);
    // The command world's own spec plus ADR-0012's auto-namespaced
    // identity trio (FR-PROV-10), since conformance is a provider.
    assert_eq!(
        registry.command_names(),
        vec![
            "conformance.login".to_string(),
            "conformance.logout".to_string(),
            "conformance.probe".to_string(),
            "conformance.usage".to_string(),
        ]
    );
    assert_eq!(
        registry.invoke_command("conformance.probe", "submit"),
        Some(vec![CommandEffect::SubmitPrompt(
            "conformance submitted".to_string()
        )])
    );
    // Gh #77's suite: three tools through the table, sorted.
    assert_eq!(registry.tool_specs().len(), 3);
    let _ = spec_name("unused");
}

// Verifies: gh #171 slice 5 - a native command-world-only handle stays on
// slice 1's route: it declares no cli world and its dotted command verb takes
// the CLI's joined argument string unchanged.
#[test]
fn a_native_command_world_handle_keeps_its_slice_one_behaviour() {
    let handle = native_conformance_handle("lca-reg-conf-slice1");
    assert_eq!(handle.delivery(), DeliveryMode::Native);
    assert!(
        !handle.worlds().contains(&World::Cli),
        "the conformance native twin is command-world-only"
    );
    assert!(
        handle.cli_spec().expect("cli_spec default").is_none(),
        "no cli-spec means no cli-only verb"
    );

    let mut registry = ExtensionRegistry::new();
    registry.register(handle);
    assert!(
        registry
            .command_names()
            .contains(&"conformance.probe".to_string()),
        "the command world still names its dotted verb"
    );
    let joined = "echo:hello world --help";
    assert_eq!(
        registry.invoke_command("conformance.probe", joined),
        Some(vec![CommandEffect::ShowWidget(joined.to_string())]),
        "the joined CLI argument reaches the command unchanged"
    );
}

// Verifies: the tool table handed to the provider is deterministic (sorted by
// name), so prompt-cache bytes and the assembly snapshot do not depend on a
// HashMap's iteration order.
#[test]
fn tool_specs_are_sorted_for_a_stable_request() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("zeta").with_tool("zebra")));
    registry.register(Arc::new(FakeExt::new("alpha").with_tool("aardvark")));
    let names: Vec<String> = registry
        .tool_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    assert_eq!(names, vec!["aardvark".to_string(), "zebra".to_string()]);
}

// ---------------------------------------------------------------------------
// Gh #77: exposure, namespaces, and dynamic activation.
// ---------------------------------------------------------------------------

use lca_protocol::{ToolAnnotations, ToolExposure, ToolNamespace};

impl FakeExt {
    fn with_suite_tool(
        mut self,
        tool: &str,
        exposure: ToolExposure,
        namespace: Option<ToolNamespace>,
    ) -> FakeExt {
        if !self.worlds.contains(&World::Tool) {
            self.worlds.push(World::Tool);
        }
        self.tools.push(ToolSpec {
            name: tool.to_string(),
            description: format!("{tool} tool"),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: None,
            exposure,
            namespace,
            annotations: None,
            extras: Default::default(),
        });
        self
    }

    /// Attach an extras entry to an already-added tool (#78's ride).
    fn with_extras(mut self, tool: &str, key: &str, value: &str) -> FakeExt {
        if let Some(spec) = self.tools.iter_mut().find(|spec| spec.name == tool) {
            spec.extras.insert(key.to_string(), value.to_string());
        }
        self
    }

    /// Declare structural annotations on an already-added tool (the
    /// catalog world's shape, which always wins over extras).
    fn with_annotations(mut self, tool: &str, annotations: ToolAnnotations) -> FakeExt {
        if let Some(spec) = self.tools.iter_mut().find(|spec| spec.name == tool) {
            spec.annotations = Some(annotations);
        }
        self
    }
}

impl FakeExt {
    fn with_annotated_tool(mut self, tool: &str) -> FakeExt {
        if !self.worlds.contains(&World::Tool) {
            self.worlds.push(World::Tool);
        }
        self.tools.push(ToolSpec {
            name: tool.to_string(),
            description: format!("{tool} tool"),
            parameters: serde_json::json!({"type": "object"}),
            output_schema: None,
            exposure: ToolExposure::Direct,
            namespace: None,
            annotations: Some(ToolAnnotations {
                read_only_hint: Some(true),
                destructive_hint: Some(false),
                idempotent_hint: None,
                open_world_hint: None,
            }),
            extras: Default::default(),
        });
        self
    }
}

fn namespaced(name: &str) -> Option<ToolNamespace> {
    Some(ToolNamespace {
        name: name.to_string(),
        description: format!("{name} things"),
        instructions: None,
    })
}

// Verifies: gh #77 - only `direct` tools are declared to the model;
// hidden and model-only tools never are.
#[test]
fn only_direct_tools_are_declared_to_the_model() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(
        FakeExt::new("suite")
            .with_suite_tool("seen", ToolExposure::Direct, None)
            .with_suite_tool("quiet", ToolExposure::ModelOnly, None)
            .with_suite_tool("lazy", ToolExposure::Deferred, None)
            .with_suite_tool("gone", ToolExposure::Hidden, None),
    ));
    let declared: Vec<String> = registry
        .declared_tool_specs()
        .iter()
        .map(|spec| spec.name.clone())
        .collect();
    assert_eq!(declared, vec!["seen".to_string()]);
}

// Verifies: gh #77 - namespace grouping rows name the namespace and
// its tools.
#[test]
fn namespaces_group_their_tools() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(
        FakeExt::new("suite")
            .with_suite_tool("gh_open", ToolExposure::Direct, namespaced("github"))
            .with_suite_tool("gh_close", ToolExposure::Direct, namespaced("github"))
            .with_suite_tool("lonely", ToolExposure::Direct, None),
    ));
    let groups = registry.namespaces();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "github");
    assert_eq!(
        groups[0].tools,
        vec!["gh_close".to_string(), "gh_open".to_string()]
    );
}

// Verifies: gh #77 - deferred tools resolve on first use: search
// finds them, activation declares them, unknown names are ignored.
#[test]
fn a_deferred_tool_resolves_on_first_use() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(
        FakeExt::new("suite")
            .with_suite_tool("seen", ToolExposure::Direct, None)
            .with_suite_tool("lazy", ToolExposure::Deferred, namespaced("github")),
    ));
    let found: Vec<String> = registry
        .tool_search("lazy")
        .iter()
        .map(|spec| spec.name.clone())
        .collect();
    assert_eq!(found, vec!["lazy".to_string()]);
    // Hidden tools are unreachable even to search.
    registry.register(Arc::new(FakeExt::new("hideout").with_suite_tool(
        "gone",
        ToolExposure::Hidden,
        None,
    )));
    assert!(registry.tool_search("gone").is_empty());
    // Activation applies registered names and ignores the rest;
    // the set replaces, so `seen` must be named to stay declared.
    let (applied, ignored) =
        registry.set_active_tools(&["lazy".to_string(), "seen".to_string(), "nope".to_string()]);
    assert_eq!(applied, vec!["lazy".to_string(), "seen".to_string()]);
    assert_eq!(ignored, vec!["nope".to_string()]);
    // A deferred tool stays undeclared even when active: discovery,
    // not declaration, is its path to the model.
    let declared: Vec<String> = registry
        .declared_tool_specs()
        .iter()
        .map(|spec| spec.name.clone())
        .collect();
    assert_eq!(declared, vec!["seen".to_string()]);
}

// Verifies: gh #77 - callable means direct-while-active plus
// codemode/deferred-while-registered; model-only and hidden never.
#[test]
fn callable_is_direct_active_plus_registered_codemode() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(
        FakeExt::new("suite")
            .with_suite_tool("seen", ToolExposure::Direct, None)
            .with_suite_tool("code", ToolExposure::Codemode, None)
            .with_suite_tool("lazy", ToolExposure::Deferred, None)
            .with_suite_tool("quiet", ToolExposure::ModelOnly, None)
            .with_suite_tool("gone", ToolExposure::Hidden, None),
    ));
    for name in ["seen", "code", "lazy"] {
        assert!(registry.is_callable(name), "{name} is callable");
    }
    for name in ["quiet", "gone", "unregistered"] {
        assert!(!registry.is_callable(name), "{name} is not callable");
    }
    // Deactivating a direct tool withdraws its callability; a
    // codemode tool stays callable while registered.
    registry.set_active_tools(&["code".to_string()]);
    assert!(!registry.is_callable("seen"));
    assert!(registry.is_callable("code"));
    assert!(registry.is_callable("lazy"));
}

// Verifies: gh #77 - annotations ride the spec without deciding
// anything (a hint is not a bypass: the registry keeps them, the
// permission layer never reads them).
#[test]
fn annotations_ride_the_spec() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(
        FakeExt::new("suite").with_annotated_tool("readish"),
    ));
    let spec = registry.tool_schema("readish").expect("registered");
    assert_eq!(spec.exposure, ToolExposure::Direct);
    let annotations = spec.annotations.as_ref().expect("kept");
    assert_eq!(annotations.read_only_hint, Some(true));
    assert_eq!(annotations.destructive_hint, Some(false));
}

// Verifies: gh #45 - the mutation chain composes in order (each
// handler sees the previous arguments) and a block vetoes with its
// reason.
#[tokio::test]
async fn the_mutation_chain_composes_and_blocks() {
    use lca_protocol::ToolCallPatch;
    let call = ToolCall {
        call_id: "c1".to_string(),
        name: "read".to_string(),
        arguments: r#"{"path":"a"}"#.to_string(),
        parent_call_id: None,
    };
    // Identity: no hooks-tool-call handle, the call passes through.
    let plain = ExtensionRegistry::new();
    assert_eq!(plain.mutate_tool_call(&call).await.expect("passes"), call);
    // Composition in registration order.
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("first").with_patch(ToolCallPatch {
        arguments: Some(r#"{"path":"b"}"#.to_string()),
        block: None,
    })));
    registry.register(Arc::new(FakeExt::new("second").with_patch(ToolCallPatch {
        arguments: Some(r#"{"path":"c"}"#.to_string()),
        block: None,
    })));
    let mutated = registry.mutate_tool_call(&call).await.expect("mutates");
    assert_eq!(mutated.arguments, r#"{"path":"c"}"#);
    // A block vetoes with its reason, wherever it sits.
    let mut blocked = ExtensionRegistry::new();
    blocked.register(Arc::new(FakeExt::new("veto").with_patch(ToolCallPatch {
        arguments: None,
        block: Some("no reads here".to_string()),
    })));
    assert_eq!(
        blocked.mutate_tool_call(&call).await.expect_err("blocks"),
        "no reads here"
    );
}

// Verifies: gh #45 - cache votes default warm and trust votes default
// undecided when no extension declares those worlds.
#[tokio::test]
async fn cache_and_trust_default_without_their_worlds() {
    let registry = ExtensionRegistry::new();
    assert!(registry.cache_warm("p", "m").await);
    assert_eq!(
        registry.project_trust("/tmp/work").await,
        (lca_protocol::TrustVote::Undecided, false)
    );
}

// Verifies: #55 (PG-003) - search declares: a deferred tool is absent
// from the request until `tool_search` names it, and the next
// declaration carries it. Unknown names never take effect.
#[test]
fn search_declares_deferred_hits_for_the_next_request() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(
        FakeExt::new("suite")
            .with_suite_tool("seen", ToolExposure::Direct, None)
            .with_suite_tool("lazy", ToolExposure::Deferred, None),
    ));
    let declared: Vec<String> = registry
        .declared_tool_specs()
        .iter()
        .map(|spec| spec.name.clone())
        .collect();
    assert_eq!(declared, vec!["seen".to_string()]);
    assert_eq!(
        registry.note_discovered(&["lazy".to_string(), "nope".to_string()]),
        vec!["lazy".to_string()]
    );
    let declared: Vec<String> = registry
        .declared_tool_specs()
        .iter()
        .map(|spec| spec.name.clone())
        .collect();
    assert_eq!(declared, vec!["lazy".to_string(), "seen".to_string()]);
}

// Verifies: #78 (PG-026) - annotations ride spec extras: a guest
// without a structural annotations field declares hints as JSON under
// the `annotations` extras key, and the registered spec carries them.
// Invalid JSON degrades to absent; explicit annotations always win.
#[test]
fn annotations_ride_spec_extras() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(
        FakeExt::new("probe")
            .with_suite_tool("readish", ToolExposure::Direct, None)
            .with_extras("readish", "annotations", r#"{"read_only_hint":true}"#)
            .with_suite_tool("broken", ToolExposure::Direct, None)
            .with_extras("broken", "annotations", "nope{")
            .with_suite_tool("loud", ToolExposure::Direct, None)
            .with_annotations(
                "loud",
                ToolAnnotations {
                    destructive_hint: Some(true),
                    ..Default::default()
                },
            )
            .with_extras("loud", "annotations", r#"{"read_only_hint":true}"#),
    ));
    let readish = registry.tool_schema("readish").expect("registered");
    assert_eq!(
        readish
            .annotations
            .as_ref()
            .and_then(|hints| hints.read_only_hint),
        Some(true),
        "hints ride extras"
    );
    let broken = registry.tool_schema("broken").expect("registered");
    assert!(
        broken.annotations.is_none(),
        "invalid JSON degrades to absent"
    );
    let loud = registry.tool_schema("loud").expect("registered");
    assert_eq!(
        loud.annotations
            .as_ref()
            .and_then(|hints| hints.destructive_hint),
        Some(true),
        "explicit annotations win over extras"
    );
    assert_eq!(
        loud.annotations
            .as_ref()
            .and_then(|hints| hints.read_only_hint),
        None,
        "extras do not merge into explicit annotations"
    );
}

// Verifies: gh #3 - a preferred compaction strategy wins over
// registration order; an unknown or disabled name falls back to the
// first enabled strategy.
#[test]
fn preferred_compaction_strategy_wins_and_falls_back() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("first").with_compaction()));
    registry.register(Arc::new(FakeExt::new("second").with_compaction()));
    assert_eq!(
        registry
            .compaction_strategy()
            .map(|handle| handle.name().to_string()),
        Some("first".to_string())
    );
    registry.set_preferred_compaction(Some("second".to_string()));
    assert_eq!(
        registry
            .compaction_strategy()
            .map(|handle| handle.name().to_string()),
        Some("second".to_string()),
        "the preferred strategy wins"
    );
    registry.set_preferred_compaction(Some("ghost".to_string()));
    assert_eq!(
        registry
            .compaction_strategy()
            .map(|handle| handle.name().to_string()),
        Some("first".to_string()),
        "an unknown name falls back"
    );
    registry.set_enabled("second", false);
    registry.set_preferred_compaction(Some("second".to_string()));
    assert_eq!(
        registry
            .compaction_strategy()
            .map(|handle| handle.name().to_string()),
        Some("first".to_string()),
        "a disabled preferred strategy falls back"
    );
}

// Verifies: gh #629 §3 - disabling tells the handle once per enabled -> disabled
// transition; enabling, or disabling twice, is not a second sweep.
#[test]
fn disabling_an_extension_sweeps_its_handles_once() {
    let ext = FakeExt::new("sweep").with_tool("t");
    let calls = Arc::clone(&ext.disabled_calls);
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(ext));
    let seen = || calls.load(std::sync::atomic::Ordering::SeqCst);
    registry.set_enabled("sweep", false);
    assert_eq!(seen(), 1, "the transition told the handle");
    registry.set_enabled("sweep", false);
    assert_eq!(seen(), 1, "a repeated disable is not a sweep");
    registry.set_enabled("sweep", true);
    assert_eq!(seen(), 1, "enabling does not sweep");
    registry.set_enabled("sweep", false);
    assert_eq!(seen(), 2, "a new transition sweeps again");
}

// Verifies: gh #584 - a handle that answers the trait's `None` default is never
// re-planned, so the fixed path pays only one atomic load and no allocation.
//
// Measured through the handle's own counter rather than by reading the code:
// `tool_specs()` must not be called again after registration.
#[test]
fn a_fixed_handle_is_never_asked_for_its_specs_again() {
    struct Counting {
        inner: FakeExt,
        asked: std::sync::atomic::AtomicU64,
    }
    impl ExtensionDispatch for Counting {
        fn name(&self) -> &str {
            self.inner.name()
        }
        fn delivery(&self) -> DeliveryMode {
            self.inner.delivery()
        }
        fn worlds(&self) -> Vec<World> {
            self.inner.worlds()
        }
        fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.tool_specs()
        }
        fn execute_tool<'a>(
            &'a self,
            call: &'a ToolCall,
        ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>>
        {
            self.inner.execute_tool(call)
        }
        fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
            self.inner.command_specs()
        }
        fn invoke_command(
            &self,
            name: &str,
            argument: &str,
        ) -> Result<Vec<CommandEffect>, DispatchError> {
            self.inner.invoke_command(name, argument)
        }
    }
    let counting = Arc::new(Counting {
        inner: FakeExt::new("fixed").with_tool("readish"),
        asked: std::sync::atomic::AtomicU64::new(0),
    });
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::clone(&counting) as Arc<dyn ExtensionDispatch>);
    assert_eq!(
        counting.asked.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "registration asks once"
    );
    for _ in 0..5 {
        registry.declared_tool_specs();
        registry.tool_specs();
        registry.tool_owner("readish");
    }
    assert_eq!(
        counting.asked.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "a handle with no specs version is never re-asked (gh #584): a re-read \
         per declaration would cost every fixed extension an allocation per turn"
    );
}

// Verifies: gh #171 slice 3 - a `cli`-only handle (no `command` world)
// registers its verb from the optional `cli-spec` export, and the verb is
// shell-only: listed for the CLI table, absent from slash suggestions, and
// not invocable through the command-world route.
#[test]
fn a_cli_only_handle_registers_its_verb_from_the_cli_spec() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("only").with_cli(Some(CliSpec {
        name: "probe".to_string(),
        hint: "echo|quiet".to_string(),
        description: Some("CLI only.".to_string()),
    }))));
    assert_eq!(registry.command_names(), vec!["only.probe".to_string()]);
    assert!(
        registry.slash_command_names().is_empty(),
        "a cli-only verb is not advertised as a slash command"
    );
    assert_eq!(
        registry.invoke_command("only.probe", ""),
        None,
        "there is no command world to serve the slash form"
    );
    assert_eq!(
        registry.cli_spec("only.probe").map(|spec| spec.hint),
        Some("echo|quiet".to_string())
    );

    // Without the optional export a cli-only manifest still registers no verb.
    let mut bare = ExtensionRegistry::new();
    bare.register(Arc::new(FakeExt::new("only").with_cli(None)));
    assert!(
        bare.command_names().is_empty(),
        "cli-spec is what names a cli-only verb"
    );
}

// Verifies: gh #171 slice 3 - when both worlds are declared the command spec
// still names the verb (cli-spec's own name does not register a second verb),
// and a matching cli-spec decorates it with `--help` metadata.
#[test]
fn a_both_worlds_handle_keeps_the_command_spec_name() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeExt::new("both").with_command("run").with_cli(
        Some(CliSpec {
            name: "other".to_string(),
            hint: "[args]".to_string(),
            description: Some("help".to_string()),
        }),
    )));
    assert_eq!(
        registry.command_names(),
        vec!["both.run".to_string()],
        "command-spec names the verb; cli-spec's name adds no second verb"
    );
    assert!(
        registry.cli_spec("both.run").is_some(),
        "matching leaf/decorating rule attaches help: {:?}",
        registry.cli_spec("both.run")
    );
    assert!(registry.cli_spec("both.other").is_none());

    // A matching cli-spec name attaches to the command verb too.
    let mut matching = ExtensionRegistry::new();
    matching.register(Arc::new(FakeExt::new("both").with_command("run").with_cli(
        Some(CliSpec {
            name: "run".to_string(),
            hint: "[args]".to_string(),
            description: None,
        }),
    )));
    assert_eq!(
        matching.cli_spec("both.run").map(|spec| spec.hint),
        Some("[args]".to_string())
    );
    assert_eq!(
        matching.slash_command_names(),
        vec!["both.run".to_string()],
        "a both-worlds verb stays a slash command"
    );
}
