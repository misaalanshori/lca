//! The dispatch table's **re-plan** rows: a handle whose specs land, change, or go
//! away after registration (gh #584), and the transition rules a re-plan has to
//! obey (gh #622): one report per lost name, one owner per tool, and a revision
//! bump exactly when what may run changed.
//!
//! Split out of `registry.rs` when that file reached the 1,200-line ceiling
//! (gate 11), by the subject the file already had: its `LateExt` fixture and the
//! rows that drive it. `registry.rs` keeps registration and the collision rules
//! at assembly time; `a_fixed_handle_is_never_asked_for_its_specs_again` stays
//! there because its fixture is `FakeExt`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::Arc;

use lca_core::ExtensionRegistry;
use lca_ext_abi::{DeliveryMode, ExtensionDispatch, World};
use lca_protocol::{CommandEffect, CommandSpec, DispatchError, ToolExposure, ToolSpec};

/// The minimal spec a `LateExt` lands: a direct tool with an empty schema.
fn tool_spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        description: String::new(),
        parameters: serde_json::json!({}),
        output_schema: None,
        exposure: ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras: Default::default(),
    }
}

// ---------------------------------------------------------------------------
// Gh #584: a handle whose specs land after registration is re-planned.
// ---------------------------------------------------------------------------

/// A handle whose tool set can change **after** registration, which is what an
/// MCP bridge does when a server connects on a background worker (gh #418
/// Phase E) and what every fixed handle never does.
struct LateExt {
    name: String,
    /// Behind a lock so the mutation is a real post-registration change and not
    /// a test-only shortcut: `tool_specs` reads it through the same accessor
    /// the bridge uses.
    tools: std::sync::Mutex<Vec<ToolSpec>>,
    commands: std::sync::Mutex<Vec<CommandSpec>>,
    version: std::sync::atomic::AtomicU64,
    /// How many times the registry asked for specs: registration plus re-plans.
    /// A settled versioned handle must be asked exactly once (gh #622).
    asked: std::sync::atomic::AtomicU64,
}

impl LateExt {
    fn new(name: &str) -> Arc<LateExt> {
        Arc::new(LateExt {
            name: name.to_string(),
            tools: std::sync::Mutex::new(Vec::new()),
            commands: std::sync::Mutex::new(Vec::new()),
            version: std::sync::atomic::AtomicU64::new(0),
            asked: std::sync::atomic::AtomicU64::new(0),
        })
    }

    /// Land a tool, the way `McpBridge::land` installs a connected row: the set
    /// and the version move together.
    fn land_tool(&self, tool: &str) {
        self.tools.lock().expect("tools").push(tool_spec(tool));
        self.version
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Land a command too, so the same re-plan covers the command table.
    fn land_command(&self, leaf: &str) {
        self.commands.lock().expect("commands").push(CommandSpec {
            name: leaf.to_string(),
            hint: String::new(),
            completion: lca_protocol::Completion::None,
            extras: Default::default(),
        });
        self.version
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// How many times the registry asked this handle for its specs.
    fn asked(&self) -> u64 {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Withdraw every tool, as `McpBridge`'s reconnect/shutdown does when the
    /// server's row goes away.
    fn withdraw_all(&self) {
        self.tools.lock().expect("tools").clear();
        self.version
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ExtensionDispatch for LateExt {
    fn name(&self) -> &str {
        &self.name
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::Tool, World::Command]
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.tools.lock().expect("tools").clone())
    }
    fn specs_version(&self) -> Option<u64> {
        Some(self.version.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Ok(self.commands.lock().expect("commands").clone())
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a lca_protocol::ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: self.name.clone(),
            world: "tool",
        })))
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
}

// Verifies: gh #584 - a tool that lands **after** registration is declared to
// the model and resolves to its owner on the next read.
//
// This is both halves of the shipped defect: `declared_tool_specs()` used to
// omit it (the model was never told the tool existed) and `tool_owner` used to
// answer `None` (the turn answered `unknown tool`). Registration happens while
// the set is empty, exactly as `registry::assemble` registers the bridge before
// any server has connected.
#[test]
fn a_tool_that_lands_after_registration_is_declared_and_owned() {
    let late = LateExt::new("late");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::clone(&late) as Arc<dyn ExtensionDispatch>);
    assert!(
        registry.declared_tool_specs().is_empty(),
        "nothing is declared before the landing"
    );
    assert!(
        registry.tool_owner("landed").is_none(),
        "and no tool has an owner yet"
    );

    late.land_tool("landed");

    let declared: Vec<String> = registry
        .declared_tool_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    assert_eq!(
        declared,
        vec!["landed"],
        "the landed tool is declared on the next request (gh #584)"
    );
    let owner = registry.tool_owner("landed").expect("the owner resolves");
    assert_eq!(
        owner.name(),
        "late",
        "and dispatch finds the handle that just landed it"
    );
    assert!(
        registry.tool_schema("landed").is_some(),
        "the schema travels with the name, so arguments still validate"
    );
}

// Verifies: gh #584 - a command that lands after registration is invocable, and
// the re-plan covers the command table as well as the tool table.
//
// Kept next to the tool row because the same planning pass installs both: a
// re-plan that fixed tools and forgot commands would leave `/late.probe`
// answering "no such command" with no test noticing.
#[test]
fn a_command_that_lands_after_registration_is_invocable() {
    let late = LateExt::new("late");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::clone(&late) as Arc<dyn ExtensionDispatch>);
    assert!(
        registry.command_names().is_empty(),
        "no command is registered yet"
    );

    late.land_command("probe");

    assert_eq!(
        registry.invoke_command("late.probe", ""),
        Some(vec![CommandEffect::ShowWidget("late:probe".to_string())]),
        "the landed command routes to its handle's world (gh #584)"
    );
}

// Verifies: gh #584 - no cache churn when nothing changed.
//
// The regression this change can introduce is a re-plan that re-sorts or
// re-renders differently on every read: the request's stable prefix would move
// every turn and bill the prompt cache for nothing (ADR-0017 / FR-CACHE-5). Two
// consecutive reads of a settled registry must be byte-identical, in the same
// order, and a version that did **not** move must not re-plan at all.
#[test]
fn a_settled_registry_declares_byte_identical_specs_on_every_read() {
    let late = LateExt::new("late");
    // A second, fixed handle ahead of it: the sorted order and the collision
    // bookkeeping both have to survive a neighbouring re-plan.
    let mut registry = ExtensionRegistry::new();
    let fixed = LateExt::new("fixed");
    fixed.land_tool("aardvark");
    registry.register(Arc::clone(&fixed) as Arc<dyn ExtensionDispatch>);
    registry.register(Arc::clone(&late) as Arc<dyn ExtensionDispatch>);
    late.land_tool("zebra");

    let first = registry.declared_tool_specs();
    let second = registry.declared_tool_specs();
    assert_eq!(
        serde_json::to_string(&first).expect("serialize"),
        serde_json::to_string(&second).expect("serialize"),
        "two reads of a settled set are byte-identical (gh #584)"
    );
    assert_eq!(
        first.iter().map(|spec| &spec.name).collect::<Vec<_>>(),
        vec!["aardvark", "zebra"],
        "and share the sorted order every read"
    );

    // A version that moves *without* a set change must not disturb the bytes
    // either: the re-plan is idempotent.
    late.land_tool("aardvark-not-quite");
    late.withdraw_all();
    late.land_tool("zebra");
    let third = registry.declared_tool_specs();
    assert_eq!(
        serde_json::to_string(&third).expect("serialize"),
        serde_json::to_string(&first).expect("serialize"),
        "a re-plan that ends at the same set renders the same bytes"
    );
}

// Verifies: gh #584 - a set that shrinks really shrinks.
//
// The withdrawal is what makes this possible at all: without removing the entry's
// previous names before re-planning, a server that went away would keep being
// declared, and a reconnect would collide with its own old names and report
// itself as a loser.
#[test]
fn a_late_withdrawal_stops_the_tool_being_declared_and_owned() {
    let late = LateExt::new("late");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::clone(&late) as Arc<dyn ExtensionDispatch>);
    late.land_tool("landed");
    assert!(registry.tool_owner("landed").is_some());

    late.withdraw_all();

    assert!(
        registry.tool_owner("landed").is_none(),
        "a withdrawn tool has no owner, so dispatch no longer reaches it (gh #584)"
    );
    assert!(
        registry
            .declared_tool_specs()
            .iter()
            .all(|spec| spec.name != "landed"),
        "and it is no longer declared"
    );
    assert!(
        registry
            .collisions()
            .iter()
            .all(|report| report.name != "landed"),
        "a handle withdrawing its own name is not a collision with itself: {:?}",
        registry.collisions()
    );
}

// Verifies: gh #584 + FR-EXT-11 - a late name that is already owned loses to its
// owner and reports it, exactly as a registration-time collision would.
//
// Both halves matter: the collision must be *reported* (a silent loss is how an
// extension argument becomes unfalsifiable), and the name must not move (a late
// handle that could steal a built-in or an earlier registration's name would be
// a privilege escalation by timing).
#[test]
fn a_late_tool_name_that_is_already_owned_loses_and_is_reported() {
    let late = LateExt::new("late");
    let mut registry = ExtensionRegistry::new();
    let first = LateExt::new("first");
    first.land_tool("widget");
    registry.register(Arc::clone(&first) as Arc<dyn ExtensionDispatch>);
    registry.register(Arc::clone(&late) as Arc<dyn ExtensionDispatch>);

    late.land_tool("widget");
    late.land_tool("read");

    let owner = registry.tool_owner("widget").expect("still owned");
    assert_eq!(
        owner.name(),
        "first",
        "the earlier registration keeps the name (FR-EXT-11)"
    );
    assert!(
        registry.tool_owner("read").is_none(),
        "a built-in keeps its name; a late handle cannot shadow it"
    );
    let reports = registry.collisions();
    assert!(
        reports
            .iter()
            .any(|report| report.name == "widget" && report.winner == "first"),
        "the late loser is reported against the earlier owner: {reports:?}"
    );
    assert!(
        reports
            .iter()
            .any(|report| report.name == "read" && report.winner == "built-in"),
        "and against the built-in it tried to shadow: {reports:?}"
    );
}

// ---------------------------------------------------------------------------
// Gh #622: a re-plan is a transition, not an append.
// ---------------------------------------------------------------------------

// Verifies: gh #622 - a handle planned at registration is **not** re-planned by
// the first read. `register` never wrote the watermark, so the first
// `declared_tool_specs()` re-asked a handle that had just answered and re-applied
// its plan - the duplicate half of the defect, and a guest call nobody needed.
#[test]
fn a_handle_planned_at_registration_is_not_replanned_by_the_first_read() {
    let late = LateExt::new("late");
    late.land_tool("alpha");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::clone(&late) as Arc<dyn ExtensionDispatch>);
    assert_eq!(late.asked(), 1, "registration asked once");

    for _ in 0..3 {
        let _ = registry.declared_tool_specs();
    }
    assert_eq!(
        late.asked(),
        1,
        "the watermark is written with the install, so a settled versioned handle \
         is not asked again"
    );
}

// Verifies: gh #622 - a refresh **replaces** an entry's plan instead of appending
// to it: one owner, one report, however many version bumps re-plan the handle.
#[test]
fn a_refresh_that_would_duplicate_a_tool_leaves_one_entry() {
    let first = LateExt::new("first");
    first.land_tool("shared");
    let late = LateExt::new("late");
    // The collision exists at registration (version 1, planned and lost), which is
    // the case the missing watermark re-planned a second time.
    late.land_tool("shared");
    // A second loser, on a name it also does not own: re-planning `late` must
    // leave *this* entry's report alone (the replace is per entry, not a sweep).
    let second = LateExt::new("second");
    second.land_tool("shared");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::clone(&first) as Arc<dyn ExtensionDispatch>);
    registry.register(Arc::clone(&late) as Arc<dyn ExtensionDispatch>);
    registry.register(Arc::clone(&second) as Arc<dyn ExtensionDispatch>);

    let reports = |registry: &ExtensionRegistry, extension: &str| -> Vec<String> {
        registry
            .collisions()
            .into_iter()
            .filter(|report| report.name == "shared" && report.extension == extension)
            .map(|report| report.winner)
            .collect()
    };
    assert_eq!(
        reports(&registry, "late"),
        vec!["first".to_string()],
        "the loss is reported once at registration"
    );
    assert_eq!(
        reports(&registry, "second"),
        vec!["first".to_string()],
        "and once for the other entry that lost the same name"
    );

    // Version bumps that change no tool: the plan is the same, so its report must
    // not be appended again.
    late.land_command("probe");
    let _ = registry.declared_tool_specs();
    late.land_command("probe2");
    let _ = registry.declared_tool_specs();
    assert_eq!(
        reports(&registry, "late"),
        vec!["first".to_string()],
        "still one report after two re-plans"
    );
    assert_eq!(
        reports(&registry, "second"),
        vec!["first".to_string()],
        "and the neighbour's report survived `late`'s re-plans - the replace is \
         per entry, not a sweep of every planned report"
    );

    let declared: Vec<String> = registry
        .declared_tool_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    assert_eq!(
        declared.iter().filter(|name| *name == "shared").count(),
        1,
        "the name is declared once: {declared:?}"
    );
    assert_eq!(
        registry.tool_owner("shared").expect("owned").name(),
        "first",
        "and still resolves to the registration that won it"
    );
}

// Verifies: gh #622 - a re-plan that changes what the entry can run bumps the
// active-set revision (so the turn records `tool-set-change` before its next
// request), and a version bump that changes nothing stays quiet.
#[test]
fn a_refresh_that_changes_callability_bumps_the_revision() {
    let late = LateExt::new("late");
    late.land_tool("alpha");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::clone(&late) as Arc<dyn ExtensionDispatch>);
    let settled = registry.active_revision();

    late.land_tool("beta");
    let names: Vec<String> = registry
        .declared_tool_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    assert!(names.contains(&"beta".to_string()), "{names:?}");
    let landed = registry.active_revision();
    assert_eq!(
        landed,
        settled + 1,
        "a landed tool is a callability change the turn must record"
    );

    late.land_command("probe");
    let _ = registry.declared_tool_specs();
    assert_eq!(
        registry.active_revision(),
        landed,
        "a version bump that changed no callable name records nothing"
    );

    late.withdraw_all();
    let _ = registry.declared_tool_specs();
    assert_eq!(
        registry.active_revision(),
        landed + 1,
        "a withdrawal is a callability change too"
    );
}

// Verifies: gh #622 - enabling or disabling an extension that owns tools is a
// callability change (the shipped code flipped the flag and told nobody, so the
// next request served a set the model had just been told was runnable, with no
// `tool-set-change` record to read it back from). A handle with no tool world
// changes nothing, and a repeated call with the same value is not a transition.
#[test]
fn disabling_an_extension_that_owns_tools_bumps_the_revision() {
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(FakeTwin::new("toolful")));
    registry.register(Arc::new(FakeTwin::new("plain")));
    let before = registry.active_revision();

    registry.set_enabled("toolful", false);
    assert_eq!(
        registry.active_revision(),
        before + 1,
        "disabling changes what may run"
    );
    registry.set_enabled("toolful", false);
    assert_eq!(
        registry.active_revision(),
        before + 1,
        "a repeated disable is not a transition"
    );
    registry.set_enabled("toolful", true);
    assert_eq!(
        registry.active_revision(),
        before + 2,
        "enabling changes it back"
    );

    registry.set_enabled("plain", false);
    assert_eq!(
        registry.active_revision(),
        before + 2,
        "a handle with no tool world owns nothing to withdraw"
    );
}

/// A handle with no versioned specs and no commands: `toolful` declares one tool,
/// `plain` declares none. Only the enablement transitions matter to its row.
struct FakeTwin {
    name: &'static str,
}

impl FakeTwin {
    fn new(name: &'static str) -> FakeTwin {
        FakeTwin { name }
    }
}

impl ExtensionDispatch for FakeTwin {
    fn name(&self) -> &str {
        self.name
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        if self.name == "toolful" {
            vec![World::Tool]
        } else {
            Vec::new()
        }
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        if self.name == "toolful" {
            Ok(vec![tool_spec("gated")])
        } else {
            Ok(Vec::new())
        }
    }
    fn execute_tool<'a>(
        &'a self,
        call: &'a lca_protocol::ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Ok(lca_protocol::ToolResult::ok(
            call.call_id.clone(),
            "ran",
        ))))
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Ok(Vec::new())
    }
}
