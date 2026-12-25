//! The dispatch table (SRDD crate decomposition): loaded extension
//! handles in registration order, name namespaces, and collision
//! enforcement (FR-EXT-11). Handles are `Arc<dyn ExtensionDispatch>`, so
//! nothing here branches on the delivery mode (FR-EXT-6).
//!
//! **This module is a partition, not a single file** (gh #548). Gate 11 caps a
//! file at 1,200 lines and this one was 41 lines from it, so the parts that
//! answer their own question moved beside it:
//!
//! - `mod.rs` (here): registration and collisions - `register`, the re-plan
//!   (`refresh`), the entry list, enablement, and the command routes;
//! - [`tools`]: tool exposure and the tools-import surface - which specs
//!   declare, `tool_search`'s discovery, the namespace grouping, and the
//!   `ToolsRegistryView` the `tools` import reaches through the host;
//! - [`hooks`]: the hook chains - pre/post turn, the tool-call and tool-result
//!   composition, settle, compaction, cache warming, trust, stream observation,
//!   session close, and the context-transform chain. **A reader looking for
//!   capability enforcement should follow the hook chain there**: every one of
//!   them runs over `enabled()` and a failure disables or skips rather than ends
//!   (FR-EXT-3);
//! - [`plan`]: the name tables and the collision rules, so a late re-plan runs
//!   exactly the checks `register` runs (gh #584);
//! - [`manage`]: the compaction preference and the manager's rows (gh #3);
//! - [`callable`]: **the one callability decision** (gh #622) - what a request
//!   may declare and what a call may run, asked once and read by both halves.
//!
//! The state stays here: one `entries` list, one `table`, one `active` set. The
//! children are methods on this type, not a second registry, and every direction
//! they reach (`super::ExtensionRegistry`) is a sibling's use of the same reach.

use crate::active_set::ActiveSet;
use std::collections::HashMap;
use std::sync::Arc;

use lca_ext_abi::{DeliveryMode, ExtensionDispatch, World};
use lca_protocol::{CommandEffect, IdentityOutcome};

/// The name tables plus the planning rules (gh #584), split for the file
/// ceiling. One `Table`, one set of rules, shared by registration and re-plan.
mod callable;
mod plan;
pub(crate) mod view;
#[allow(unused_imports)] // the executor and the request builder name these.
pub(crate) use callable::{Callable, DispatchOrigin, Refusal};
use plan::Route;

#[cfg(test)]
mod plan_mode_tests;

/// The hook chains (gh #548).
mod hooks;
// Gh #198: the pre-turn answer's vocabulary check, so `turn/mod.rs` keeps its
// headroom (`548b`'s ratchet).
pub use hooks::accept_pre_turn_override;
/// Tool exposure and the tools-import surface (gh #548).
mod tools;
/// A namespace and the tools grouped under it (gh #77's grouping:
/// related tools list under one heading with the description).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NamespaceView {
    /// The grouping name.
    pub name: String,
    /// Listed alongside the tools.
    pub description: String,
    /// Tool names in the namespace, sorted.
    pub tools: Vec<String>,
}

/// Built-in tool names are reserved (FR-TOOL-1's set; an extension
/// registering one is the later registration and loses, FR-EXT-11).
pub const BUILTIN_TOOLS: &[&str] = &[
    "read", "write", "edit", "list", "glob", "grep", "shell", "skill", "delegate",
];

/// Built-ins that are **opt-in**: they are reserved like every built-in, but
/// are not declared to the model unless the session's tool selection names them
/// (`--tools delegate`, or including `delegate` in `--tools`). `--no-builtin-tools`
/// and `--exclude-tools` still switch an enabled one off like any other built-in
/// (gh #622's one callability predicate).
pub const OPT_IN_BUILTINS: &[&str] = &["delegate"];

/// Whether `name` is an opt-in built-in (`delegate`, gh #409 §4.2).
pub fn is_opt_in_builtin(name: &str) -> bool {
    OPT_IN_BUILTINS.contains(&name)
}

/// Pi-name aliases dispatch as built-ins (gh #119), so they are
/// reserved exactly like the canonical names: an extension registering
/// `find` loses to the host's `glob` alias the same way.
pub const BUILTIN_TOOL_ALIASES: &[&str] = &["find", "ls", "bash"];

/// The built-in a call name reaches (gh #622): the pi-name aliases dispatch as
/// their canonical tool (gh #119), so the callability predicate asks about the
/// tool that will actually run.
pub fn canonical_builtin(name: &str) -> Option<&'static str> {
    let canonical = match name {
        "find" => "glob",
        "ls" => "list",
        "bash" => "shell",
        other => other,
    };
    BUILTIN_TOOLS
        .iter()
        .find(|builtin| **builtin == canonical)
        .copied()
}

/// The discovery tool's reserved name (gh #77): the turn serves it,
/// so no extension may register it (refused as built-in at
/// registration, like the eight built-ins).
pub const TOOL_SEARCH_NAME: &str = "tool_search";

/// Built-in slash command names, reserved the same way (SRDD's list).
pub const BUILTIN_COMMANDS: &[&str] = &["login", "logout", "usage", "model", "compact", "stats"];

/// One of ADR-0012's three identity exports, which the host namespaces
/// under the extension's own name with no work by the author.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityCommand {
    /// The `login` export.
    Login,
    /// The `logout` export.
    Logout,
    /// The `usage` export.
    Usage,
}

/// A reported name collision (FR-EXT-11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollisionReport {
    /// The extension whose registration lost.
    pub extension: String,
    /// The colliding name.
    pub name: String,
    /// `"tool"` or `"command"`.
    pub kind: &'static str,
    /// What kept the name: `"built-in"`, an earlier extension's name, or
    /// the earlier registration's extension.
    pub winner: String,
}

struct Registered {
    handle: Arc<dyn ExtensionDispatch>,
    /// Disabled for the session (duplicate identity, FR-EXT-11).
    /// Atomic: the TUI manager flips it live through the shared
    /// registry (gh #3) while turns hold the same `Arc`.
    enabled: std::sync::atomic::AtomicBool,
}

impl Registered {
    /// Session-enabled, read atomically (gh #3's live toggle).
    fn is_enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Every loaded extension plus its resolved names.
#[derive(Default)]
pub struct ExtensionRegistry {
    entries: Vec<Registered>,
    /// The preferred compaction strategy (gh #3): an extension name
    /// the manager picked. Empty means automatic (first enabled).
    preferred_compaction: std::sync::Mutex<Option<String>>,
    pub(crate) active: std::sync::Mutex<ActiveSet>,
    /// Native capability engines the host resets at the turn boundary
    /// (gh #97): extension name -> weak engine handle. Noting an engine
    /// is registration bookkeeping — the host created the engine and
    /// hands it to the native constructor — never an implementor
    /// burden, which is what makes an interrupt-only native safe. Weak
    /// so a rebuilt registry never keeps a dead engine alive.
    engines: std::sync::Mutex<HashMap<String, std::sync::Weak<lca_tools::Capabilities>>>,
    /// The name tables (gh #584): tools, kept specs, commands, and the
    /// collision log. One lock, because a re-plan must install a whole
    /// handle's names as one snapshot - a reader must never see half of
    /// one handle's set.
    pub(crate) table: std::sync::Mutex<plan::Table>,
}

impl std::fmt::Debug for ExtensionRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let table = self.lock_table();
        f.debug_struct("ExtensionRegistry")
            .field("entries", &self.entries.len())
            .field("tools", &table.tools.keys().collect::<Vec<_>>())
            .field("commands", &table.commands.keys().collect::<Vec<_>>())
            .field("collisions", &table.collisions)
            .field("engines", &crate::lock(&self.engines).len())
            .finish()
    }
}

/// Manager support (gh #3): the compaction preference and the row
/// listing live beside the table so this file stays under the
/// ceiling. Since gh #548 it is an ordinary child of this module
/// (`registry/manage.rs`): the `#[path]` attribute it used to carry was
/// how a plain `registry.rs` reached a sibling file, and a
/// `registry/mod.rs` declares children by `mod` like any other module.
mod manage;
mod plan_mode;

impl ExtensionRegistry {
    /// An empty table.
    pub fn new() -> ExtensionRegistry {
        ExtensionRegistry::default()
    }

    /// Register one extension, resolving its names against the reserved
    /// set and everything registered earlier. A losing name is skipped
    /// and reported; a duplicate extension identity disables the later
    /// handle entirely (FR-EXT-11).
    pub fn register(&mut self, handle: Arc<dyn ExtensionDispatch>) {
        let name = handle.name().to_string();
        if self.entries.iter().any(|entry| entry.handle.name() == name) {
            self.table
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .insert_collision(CollisionReport {
                    extension: name.clone(),
                    name,
                    kind: "extension",
                    winner: "earlier registration".to_string(),
                });
            self.entries.push(Registered {
                handle,
                enabled: std::sync::atomic::AtomicBool::new(false),
            });
            return;
        }

        let worlds = handle.worlds();
        let native_claim = handle.delivery() == DeliveryMode::Native;
        let slots = handle.builtin_command_slots();
        // Gh #584: the fetch is the handle's own work (a WASM handle runs one
        // blocking component call, and a guest may call back into the host from
        // inside it), so it happens with no lock held; the install is a pure
        // function of what came back and the table as it stands.
        let fetched = plan::fetch(handle.as_ref(), &worlds);
        let version = handle.specs_version();
        let entry_index = self.entries.len();
        let planned = {
            let table = self
                .table
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            plan::plan(
                &table,
                &self.entries,
                &name,
                &worlds,
                native_claim,
                &slots,
                fetched,
            )
        };
        {
            let mut table = self
                .table
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            table.insert_collisions(planned.reports.clone());
            table.install(entry_index, planned);
            // Gh #622: the watermark is written with the install. Without it the
            // first refresh re-planned every versioned handle and appended its
            // collision reports a second time - for a handle that had just been
            // planned from the same version.
            if let Some(version) = version {
                table.note_planned(entry_index, version);
            }
        }
        self.entries.push(Registered {
            handle,
            enabled: std::sync::atomic::AtomicBool::new(true),
        });
    }

    /// Re-plan every handle whose **specs version moved** (gh #584).
    ///
    /// This is what closes the landing gap: an MCP server that connects after
    /// `assemble` registered the bridge bumps its version on `land`, and the
    /// next declaration re-reads that handle's live specs, so the model is
    /// told about the tool and `tool_owner` can find it.
    ///
    /// The cost when nothing changed is one atomic load per handle: a handle
    /// answering the trait's `None` default (every WASM guest, every in-tree
    /// extension) is never re-planned, and a settled MCP bridge is compared
    /// against the version it was last planned from. So two consecutive reads
    /// of a settled registry return byte-identical vectors - a re-read that
    /// reordered or re-rendered anything would bust the prompt cache every
    /// turn, which is the regression this shape exists to avoid.
    ///
    /// Failures are reported, never fatal: a handle that cannot answer keeps
    /// the names it has (the re-plan's `(tool world)` collision says so).
    pub(crate) fn refresh(&self) {
        let names: Vec<String> = self
            .entries
            .iter()
            .map(|entry| entry.handle.name().to_string())
            .collect();
        for (index, entry) in self.entries.iter().enumerate() {
            let Some(version) = entry.handle.specs_version() else {
                continue;
            };
            // The watermark is checked, and the swap performed, under **one**
            // table lock (gh #584): `withdraw` then `install` in two scopes would
            // let a concurrent reader see the entry's names missing between them,
            // i.e. a tool that exists flickering out of the declaration. The
            // fetch happens before this, so no foreign call runs under the lock.
            let table = self.lock_table();
            if table.planned.get(index).copied() == Some(version) {
                continue;
            }
            let before = table.tools_of(index);
            drop(table);
            let worlds = entry.handle.worlds();
            let native_claim = entry.handle.delivery() == DeliveryMode::Native;
            let slots = entry.handle.builtin_command_slots();
            let fetched = plan::fetch(entry.handle.as_ref(), &worlds);
            let mut table = self.lock_table();
            // Re-check: another reader may have re-planned this entry while the
            // handle was being asked. Both plans are the same, but skipping the
            // second one keeps this from doing the work twice.
            if table.planned.get(index).copied() == Some(version) {
                continue;
            }
            table.withdraw(index);
            // Gh #622: the re-plan **replaces** this entry's reports rather than
            // appending to them, so a settled handle reports its lost names once.
            table.forget_planned_collisions(&names[index]);
            let planned = plan::plan(
                &table,
                &self.entries,
                &names[index],
                &worlds,
                native_claim,
                &slots,
                fetched,
            );
            table.insert_collisions(planned.reports.clone());
            table.install(index, planned);
            // Written with the install, so a reader either sees the new names
            // and the new version, or neither.
            table.note_planned(index, version);
            let after = table.tools_of(index);
            drop(table);
            // Gh #622: a re-plan that changed what the entry can run is a mid-turn
            // callability change, so the turn records `tool-set-change` before its
            // next request. A version bump that changed nothing stays quiet.
            if before != after {
                self.bump_active_revision();
            }
        }
    }

    /// The table lock (poisoning recovers: a dead manager thread must not
    /// wedge a turn).
    pub(crate) fn lock_table(&self) -> std::sync::MutexGuard<'_, plan::Table> {
        self.table
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Every enabled provider extension's name, in registration order
    /// (FR-PROV-11's list for the generic `/login`).
    pub fn provider_names(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|entry| entry.is_enabled() && entry.handle.worlds().contains(&World::Provider))
            .map(|entry| entry.handle.name().to_string())
            .collect()
    }

    /// Every enabled extension handle, in registration order (gh #12:
    /// the host collects optional per-handle surfaces, like the
    /// Rust-side markdown transform, from these). Disabled entries
    /// (collision losers, FR-EXT-11) contribute nothing.
    pub fn handles(&self) -> Vec<Arc<dyn ExtensionDispatch>> {
        self.entries
            .iter()
            .filter(|entry| entry.is_enabled())
            .map(|entry| entry.handle.clone())
            .collect()
    }

    /// The enabled provider registered under `name` (the configured
    /// active provider resolves through this; `None` is FR-PROV-6's
    /// data and a valid zero-provider state, FR-PROV-9).
    pub fn provider(&self, name: &str) -> Option<&Arc<dyn ExtensionDispatch>> {
        self.entries
            .iter()
            .find(|entry| {
                entry.is_enabled()
                    && entry.handle.name() == name
                    && entry.handle.worlds().contains(&World::Provider)
            })
            .map(|entry| &entry.handle)
    }

    /// Enable or disable one registered extension for the session
    /// (FR-PROV-9's disable knob; enablement itself lives in the grant
    /// store, per `docs/configuration.md`).
    pub fn set_enabled(&self, name: &str, enabled: bool) {
        let mut callability_changed = false;
        for entry in &self.entries {
            if entry.handle.name() == name {
                let was = entry
                    .enabled
                    .swap(enabled, std::sync::atomic::Ordering::SeqCst);
                // Gh #629 §3: the transition enabled -> disabled is when the
                // handle releases call-owned OS handles. Enabling does not
                // sweep, and a repeated disable is not a second sweep.
                if was && !enabled {
                    entry.handle.on_disabled();
                }
                // Gh #622: a real flip on a handle that owns tools changes what
                // may run, so the turn records `tool-set-change` before its next
                // request. A provider or hooks-only handle changes no tool, and a
                // repeated call with the same value changes nothing at all.
                let owns_tools = entry
                    .handle
                    .worlds()
                    .iter()
                    .any(|world| matches!(world, World::Tool | World::ToolCatalog));
                callability_changed |= was != enabled && owns_tools;
            }
        }
        if callability_changed {
            self.bump_active_revision();
        }
    }

    /// Run one identity future to completion from the input editor's
    /// thread. That thread is driven by `main`'s runtime, where a
    /// nested `block_on` panics - the old comment claiming command
    /// invocation ran outside any async context was wrong, and the
    /// audit's test inside a live runtime caught it; `drive_blocking`
    /// owns the bridge (its own thread, its own runtime, joined).
    fn drive<T: Send + 'static>(
        &self,
        future: impl std::future::Future<Output = T> + Send + 'static,
    ) -> T {
        crate::drive_blocking(future)
    }

    /// One identity operation rendered as a notice (the effect the
    /// input editor shows). Text shape is deterministic for tests.
    fn identity_effect(
        &self,
        handle: &Arc<dyn ExtensionDispatch>,
        op: IdentityCommand,
    ) -> CommandEffect {
        let handle = handle.clone();
        self.drive(async move {
            let name = handle.name().to_string();
            match op {
                IdentityCommand::Login => match handle.identity_login().await {
                    Ok(IdentityOutcome::Ok) => {
                        CommandEffect::ShowWidget(format!("logged in via `{name}`"))
                    }
                    Ok(IdentityOutcome::NotSupported) => {
                        CommandEffect::ShowWidget(format!("login is not supported by `{name}`"))
                    }
                    Ok(IdentityOutcome::Failed(reason)) => {
                        CommandEffect::ShowWidget(format!("login failed: {reason}"))
                    }
                    Err(err) => CommandEffect::ShowWidget(format!("login failed: {err}")),
                },
                IdentityCommand::Logout => match handle.identity_logout().await {
                    Ok(IdentityOutcome::Ok) => {
                        CommandEffect::ShowWidget(format!("logged out of `{name}`"))
                    }
                    Ok(IdentityOutcome::NotSupported) => {
                        CommandEffect::ShowWidget(format!("logout is not supported by `{name}`"))
                    }
                    Ok(IdentityOutcome::Failed(reason)) => {
                        CommandEffect::ShowWidget(format!("logout failed: {reason}"))
                    }
                    Err(err) => CommandEffect::ShowWidget(format!("logout failed: {err}")),
                },
                IdentityCommand::Usage => match handle.identity_usage().await {
                    Ok(Ok(usage)) => CommandEffect::ShowWidget(crate::quota::format_usage(&usage)),
                    Ok(Err(IdentityOutcome::NotSupported)) => {
                        // Gh #243: a bare refusal leaves users asking
                        // whether usage exists at all - name the missing
                        // quota endpoint and point at live token spending.
                        CommandEffect::ShowWidget(format!(
                            "usage is not supported by `{name}` (no account quota endpoint); session token spending is available via /session"
                        ))
                    }
                    Ok(Err(IdentityOutcome::Failed(reason))) => {
                        CommandEffect::ShowWidget(format!("usage failed: {reason}"))
                    }
                    Ok(Err(IdentityOutcome::Ok)) => {
                        CommandEffect::ShowWidget(format!("`{name}` returned no usage record"))
                    }
                    Err(err) => CommandEffect::ShowWidget(format!("usage failed: {err}")),
                },
            }
        })
    }

    /// The generic `/login`, `/logout`, and `/usage` (FR-PROV-11):
    /// `login` lists every installed provider when the user has not
    /// chosen one, `logout` and `usage` follow `active`. `None` means
    /// zero providers are enabled — a valid state (FR-PROV-9) that the
    /// caller reports as FR-PROV-6's "no model is available".
    pub fn invoke_generic(
        &self,
        command: &str,
        argument: &str,
        active: &str,
    ) -> Option<Vec<CommandEffect>> {
        let names = self.provider_names();
        if names.is_empty() {
            return None;
        }
        let op = match command {
            "login" => IdentityCommand::Login,
            "logout" => IdentityCommand::Logout,
            "usage" => IdentityCommand::Usage,
            _ => return None,
        };
        let target = match op {
            IdentityCommand::Login => {
                if !argument.is_empty() {
                    if names.iter().any(|name| name == argument) {
                        argument.to_string()
                    } else {
                        return Some(vec![CommandEffect::ShowWidget(format!(
                            "no provider named `{argument}`; installed: {}",
                            names.join(", ")
                        ))]);
                    }
                } else if names.len() == 1 {
                    names[0].clone()
                } else {
                    return Some(vec![CommandEffect::ShowWidget(format!(
                        "{} installed: {}. Choose: /login <name>",
                        names.len(),
                        names.join(", ")
                    ))]);
                }
            }
            IdentityCommand::Logout | IdentityCommand::Usage => match self.provider(active) {
                Some(_) => active.to_string(),
                None => {
                    return Some(vec![CommandEffect::ShowWidget(format!(
                        "no provider is enabled (configured `{active}` is unavailable); installed: {}",
                        names.join(", ")
                    ))]);
                }
            },
        };
        let handle = self.provider(&target)?.clone();
        Some(vec![self.identity_effect(&handle, op)])
    }

    /// Every registered handle's name, enabled or not (the grant
    /// store's enablement filter runs against this, FR-PROV-9).
    pub fn registered_names(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| entry.handle.name().to_string())
            .collect()
    }

    /// Every collision reported during registration or a later re-plan
    /// (FR-EXT-11's report).
    ///
    /// Owned rather than borrowed (gh #584): the log lives behind the table lock
    /// now, and a `&[..]` cannot outlive its guard. One `&` at the one caller.
    pub fn collisions(&self) -> Vec<CollisionReport> {
        self.lock_table().collisions.clone()
    }

    /// Enabled handles in registration order.
    pub fn enabled(&self) -> impl Iterator<Item = &Arc<dyn ExtensionDispatch>> {
        self.entries
            .iter()
            .filter(|entry| entry.is_enabled())
            .map(|entry| &entry.handle)
    }

    /// Whether this handle is enabled (FR-EXT-7's list data pairs it
    /// with `delivery()`).
    pub fn is_enabled(&self, name: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.handle.name() == name && entry.is_enabled())
    }

    /// Full command names without the leading slash, across every route the
    /// command table holds (the CLI resolves extension verbs against this).
    pub fn command_names(&self) -> Vec<String> {
        self.refresh();
        let mut names: Vec<String> = self.lock_table().commands.keys().cloned().collect();
        names.sort();
        names
    }

    /// Full slash-command names without the leading slash (the input editor
    /// adds it). A `cli`-only verb (gh #171 slice 3) runs only from the shell,
    /// so the interface does not advertise it as a slash command.
    pub fn slash_command_names(&self) -> Vec<String> {
        self.refresh();
        let mut names: Vec<String> = self
            .lock_table()
            .commands
            .iter()
            .filter(|(_, route)| !matches!(route, plan::Route::Cli { .. }))
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    /// The optional `cli-spec` metadata for a CLI verb (gh #171 slice 3), when
    /// its extension exported `lca:ext/cli-spec`. `None` for a command-only
    /// verb or a slice-2 cli guest without the export.
    pub fn cli_spec(&self, full: &str) -> Option<lca_protocol::CliSpec> {
        self.refresh();
        self.lock_table().cli_specs.get(full).cloned()
    }

    /// The full names of the registered commands whose spec declared
    /// `extras["dialogs"] = "true"` (gh #224): the interface must invoke them
    /// off its own thread so they may call `lca:host/ui-dialogs` while the
    /// loop answers the question.
    pub fn dialog_commands(&self) -> Vec<String> {
        self.refresh();
        let mut names: Vec<String> = self.lock_table().dialog_commands.iter().cloned().collect();
        names.sort();
        names
    }

    /// Each command's typed argument completion, by full name without the slash
    /// (gh #123): what the input editor completes an argument from.
    ///
    /// A snapshot of the table, so a caller reads names and completions from one
    /// state; a command that declared `none` is absent rather than present-and-empty.
    pub fn command_completions(
        &self,
    ) -> std::collections::BTreeMap<String, lca_protocol::Completion> {
        self.refresh();
        self.lock_table()
            .command_completions
            .iter()
            .map(|(name, completion)| (name.clone(), completion.clone()))
            .collect()
    }

    /// The enabled handle answering `full` in the command table (gh #171
    /// slice 2): CLI dispatch asks whether it also declares the `cli` world so
    /// the verb runs as a real command. `None` when no command has that name
    /// or its extension is disabled - the same conditions
    /// [`invoke_command`](Self::invoke_command) answers `None` for.
    pub fn command_handle(&self, full: &str) -> Option<Arc<dyn ExtensionDispatch>> {
        self.refresh();
        let route = self.lock_table().commands.get(full).cloned()?;
        let entry = route.entry();
        let registered = self.entries.get(entry)?;
        if !registered.enabled.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        Some(registered.handle.clone())
    }

    /// Invoke a full command name (the host namespaced it, it is a
    /// claimed built-in slot, or it is an auto-namespaced identity
    /// export, FR-PROV-10).
    pub fn invoke_command(&self, full: &str, argument: &str) -> Option<Vec<CommandEffect>> {
        // Re-plans first (gh #584): a command a late-landing handle declares
        // becomes invocable too, and a withdrawn one stops being.
        self.refresh();
        let route = self.lock_table().commands.get(full).cloned()?;
        let entry = route.entry();
        let handle = self.entries.get(entry)?.handle.clone();
        if !self.entries[entry]
            .enabled
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return None;
        }
        match route {
            Route::World { leaf, .. } => handle.invoke_command(&leaf, argument).ok(),
            Route::Identity { op, .. } => Some(vec![self.identity_effect(&handle, op)]),
            // A `cli`-only verb has no `command` world to serve the slash form.
            Route::Cli { .. } => None,
        }
    }

    /// Invoke a full command name with the raw argv words a shell or slash
    /// line supplied (gh #171 slice 6). `argument` is the raw/joined fallback;
    /// a handle without an argv-capable export forwards it to its slice-1
    /// `invoke_command` through the trait default.
    pub fn invoke_command_argv(
        &self,
        full: &str,
        argument: &str,
        args: &[String],
    ) -> Option<Vec<CommandEffect>> {
        self.refresh();
        let route = self.lock_table().commands.get(full).cloned()?;
        let entry = route.entry();
        let handle = self.entries.get(entry)?.handle.clone();
        if !self.entries[entry]
            .enabled
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return None;
        }
        match route {
            Route::World { leaf, .. } => handle.invoke_command_argv(&leaf, argument, args).ok(),
            Route::Identity { op, .. } => Some(vec![self.identity_effect(&handle, op)]),
            Route::Cli { .. } => None,
        }
    }

    /// The `tools` import's surface **for one turn** (gh #77, gh #622): the
    /// registry's callability answer plus this turn's own nested endpoint.
    ///
    /// Per-turn because the endpoint is: the registry is shared across sessions
    /// (`lca_sdk::Session::with_extensions` hands out one `Arc`), so a sender
    /// stored on it let one session's nested call reach another session's
    /// executor - and a turn that ended left the slot holding a sender whose
    /// receiver was gone.
    pub fn tools_view(
        self: &std::sync::Arc<Self>,
        nested: tokio::sync::mpsc::UnboundedSender<lca_ext_abi::NestedCall>,
    ) -> std::sync::Arc<view::TurnToolsView> {
        self.tools_view_with_builtins(nested, Vec::new())
    }

    /// Like [`Self::tools_view`], with the executor's built-in declarations
    /// (gh #192 P2) so `list-tools`/`describe-tool` cover every callable tool.
    pub fn tools_view_with_builtins(
        self: &std::sync::Arc<Self>,
        nested: tokio::sync::mpsc::UnboundedSender<lca_ext_abi::NestedCall>,
        builtins: Vec<lca_protocol::ToolSpec>,
    ) -> std::sync::Arc<view::TurnToolsView> {
        view::TurnToolsView::new(self.clone(), nested, builtins)
    }
}
