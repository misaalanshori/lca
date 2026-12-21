//! Name planning (gh #584): the registry's tables and the collision rules,
//! in one place so a handle re-planned **after** registration runs exactly
//! the checks `register` runs. Split from `registry.rs` for the file ceiling;
//! the tables stay owned by `ExtensionRegistry` (one `Mutex<Table>`, no
//! second copy of anything).
//!
//! The division of labour is deliberate:
//!
//! - [`fetch`] calls the handle. It is foreign, possibly blocking (a WASM
//!   handle runs one component call) and possibly re-entrant (a guest may ask
//!   the host's `ToolsRegistryView` from inside `tool_specs`), so it runs
//!   **outside** the table lock.
//! - [`plan`] is pure: it reads the table and the handle's answer and returns
//!   what should be installed. No lock, no mutation, so it cannot deadlock.
//! - [`Table::install`] and [`Table::withdraw`] are the mutations, under the
//!   caller's lock.

use std::collections::{HashMap, HashSet};

use lca_ext_abi::{ExtensionDispatch, World};
use lca_protocol::{CliSpec, CommandSpec, DispatchError, ToolSpec};

use super::{
    BUILTIN_COMMANDS, BUILTIN_TOOL_ALIASES, BUILTIN_TOOLS, CollisionReport, IdentityCommand,
    Registered, TOOL_SEARCH_NAME,
};

/// Where a full command name leads: the extension's `command` world, one of
/// its `provider`-world identity exports (FR-PROV-10), or a `cli`-only verb
/// declared by the optional `cli-spec` export (gh #171 slice 3).
#[derive(Debug, Clone)]
pub(crate) enum Route {
    World { entry: usize, leaf: String },
    Identity { entry: usize, op: IdentityCommand },
    Cli { entry: usize },
}

impl Route {
    /// The entry that answers this route.
    pub(crate) fn entry(&self) -> usize {
        match self {
            Route::World { entry, .. } | Route::Identity { entry, .. } | Route::Cli { entry } => {
                *entry
            }
        }
    }
}

/// A planned route before its entry index is known (see `plan`).
pub(crate) enum PendingRoute {
    World(String),
    Identity(IdentityCommand),
    Cli,
}

/// The registry's name tables (gh #584): behind one lock so a re-plan,
/// a lookup and a declaration all see the same snapshot. There is exactly
/// one of each - a per-handle spec cache beside these would be a second
/// source of truth.
#[derive(Default)]
pub(crate) struct Table {
    /// Bare tool name -> entry index.
    pub(crate) tools: HashMap<String, usize>,
    /// The kept spec per registered tool name, so arguments can be validated
    /// against the schema the model saw before `execute` runs.
    pub(crate) tool_schemas: HashMap<String, ToolSpec>,
    /// Full command name (`ext.command`, a claimed built-in leaf, or an
    /// auto-namespaced identity export) -> where it leads.
    pub(crate) commands: HashMap<String, Route>,
    /// The typed argument completion each command's spec declared (gh #123).
    ///
    /// Kept beside the routes rather than re-asked of the handles: the editor asks
    /// on every keystroke, and a guest call per keystroke would be a per-key
    /// round-trip to another process. Absent means the command declared none.
    pub(crate) command_completions: HashMap<String, lca_protocol::Completion>,
    /// The collision log (FR-EXT-11's report).
    pub(crate) collisions: Vec<CollisionReport>,
    /// The specs version each entry was planned from (gh #584): the watermark
    /// that decides whether a re-plan is needed. No entry means "planned at
    /// registration, from the handle's `None` default" - a fixed handle is
    /// never re-planned and costs one atomic load.
    pub(crate) planned: Vec<u64>,
    /// Commands whose spec declared `extras["dialogs"] = "true"` (gh #224):
    /// the interface runs these off its own thread so they may call
    /// `lca:host/ui-dialogs` while the loop answers it. Full command names.
    pub(crate) dialog_commands: HashSet<String>,
    /// The optional `cli-spec` metadata per full verb (gh #171 slice 3): the
    /// `--help` hint and description for a CLI verb whose extension exported
    /// `lca:ext/cli-spec` (and declined to have a `command` world name it or
    /// supplied help for one that did).
    pub(crate) cli_specs: HashMap<String, CliSpec>,
}

/// What one handle answered, fetched **outside** the table lock (gh #584).
pub(crate) struct Fetch {
    tools: Result<Vec<ToolSpec>, DispatchError>,
    commands: Result<Vec<CommandSpec>, DispatchError>,
    cli: Result<Option<CliSpec>, DispatchError>,
}

/// What [`plan`] decided, ready to install.
pub(crate) struct Planned {
    tools: Vec<ToolSpec>,
    commands: Vec<(String, PendingRoute, lca_protocol::Completion)>,
    /// Full names of the commands that declared `extras["dialogs"] = "true"`
    /// (gh #224): the interface must invoke them off the loop thread.
    dialog_commands: Vec<String>,
    /// Optional `cli-spec` help keyed by full verb (gh #171 slice 3).
    cli_specs: Vec<(String, CliSpec)>,
    /// The collisions this handle lost (FR-EXT-11's report).
    pub(crate) reports: Vec<CollisionReport>,
}

impl Table {
    /// Record a collision outside any planning pass (duplicate identities,
    /// which are decided before a handle is planned at all).
    pub(crate) fn insert_collision(&mut self, report: CollisionReport) {
        self.collisions.push(report);
    }

    /// Append the reports one plan produced.
    pub(crate) fn insert_collisions(&mut self, reports: Vec<CollisionReport>) {
        self.collisions.extend(reports);
    }

    /// Remember which version this entry's names were planned from. Written
    /// with the install, so a reader sees the names and the watermark together.
    pub(crate) fn note_planned(&mut self, entry: usize, version: u64) {
        if self.planned.len() <= entry {
            self.planned.resize(entry + 1, 0);
        }
        self.planned[entry] = version;
    }

    /// The tool names one entry owns, sorted.
    ///
    /// A re-plan compares this before and after: that difference **is** whether
    /// the entry's callable set changed, which is what the active-set revision
    /// tracks (gh #622).
    pub(crate) fn tools_of(&self, entry: usize) -> Vec<String> {
        let mut names: Vec<String> = self
            .tools
            .iter()
            .filter(|(_, index)| **index == entry)
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    /// Drop the collision reports this entry's **plan** produced.
    ///
    /// A re-plan replaces its own reports; appending them again made every
    /// version bump log the same collision a second time, so `/ext` showed one
    /// lost name twice and again after every turn (gh #622). The
    /// duplicate-identity report is left alone: that one is decided before a
    /// handle is planned at all (`register`), not by a plan.
    pub(crate) fn forget_planned_collisions(&mut self, name: &str) {
        self.collisions
            .retain(|report| !(report.extension == name && report.kind != "extension"));
    }

    /// Install one handle's planned names.
    pub(crate) fn install(&mut self, entry: usize, planned: Planned) {
        for spec in planned.tools {
            self.tools.insert(spec.name.clone(), entry);
            self.tool_schemas.insert(spec.name.clone(), spec);
        }
        for (full, pending, completion) in planned.commands {
            let route = match pending {
                PendingRoute::World(leaf) => Route::World { entry, leaf },
                PendingRoute::Identity(op) => Route::Identity { entry, op },
                PendingRoute::Cli => Route::Cli { entry },
            };
            if !matches!(completion, lca_protocol::Completion::None) {
                self.command_completions.insert(full.clone(), completion);
            }
            self.commands.insert(full, route);
        }
        for full in planned.dialog_commands {
            self.dialog_commands.insert(full);
        }
        for (full, spec) in planned.cli_specs {
            self.cli_specs.insert(full, spec);
        }
    }

    /// Remove every name this entry owns **before** it is re-planned (gh #584).
    ///
    /// Without this a shrinking tool set could never shrink (the old names
    /// would stay registered), and a handle would collide with its own
    /// previous names. With it, the asymmetry FR-EXT-11 already has is preserved
    /// exactly: only *this* entry's names are released, so a name another
    /// handle owns stays with it, and the re-plan then loses it the same way
    /// `register` would.
    pub(crate) fn withdraw(&mut self, entry: usize) {
        let owned: Vec<String> = self
            .tools
            .iter()
            .filter(|(_, index)| **index == entry)
            .map(|(name, _)| name.clone())
            .collect();
        for name in owned {
            self.tools.remove(&name);
            self.tool_schemas.remove(&name);
        }
        let withdrawn: Vec<String> = self
            .commands
            .iter()
            .filter(|(_, route)| route.entry() == entry)
            .map(|(name, _)| name.clone())
            .collect();
        for name in &withdrawn {
            self.command_completions.remove(name);
            self.dialog_commands.remove(name);
            self.cli_specs.remove(name);
        }
        self.commands.retain(|_, route| route.entry() != entry);
    }
}

/// Ask one handle for its specs, outside any lock. A world the handle does
/// not declare is not asked at all, which is what keeps `register` from
/// reporting a `MissingWorld` error as a collision for every non-command
/// handle.
pub(crate) fn fetch(handle: &dyn ExtensionDispatch, worlds: &[World]) -> Fetch {
    let tools = if worlds.contains(&World::Tool) || worlds.contains(&World::ToolCatalog) {
        handle.tool_specs()
    } else {
        Ok(Vec::new())
    };
    let commands = if worlds.contains(&World::Command) {
        handle.command_specs()
    } else {
        Ok(Vec::new())
    };
    let cli = if worlds.contains(&World::Cli) {
        handle.cli_spec()
    } else {
        Ok(None)
    };
    Fetch {
        tools,
        commands,
        cli,
    }
}

/// Plan one handle's names against the table, mutating nothing.
///
/// The rules are the registration rules, verbatim: built-in names,
/// pi-name aliases and `tool_search` are reserved (FR-TOOL-1, gh #119,
/// gh #77), an earlier registration keeps a name another handle wants
/// (FR-EXT-11), and only a native handle claiming one of the documented
/// built-in slots gets the bare command name (ADR-0019).
pub(crate) fn plan(
    table: &Table,
    entries: &[Registered],
    name: &str,
    worlds: &[World],
    native_claim: bool,
    slots: &[String],
    fetched: Fetch,
) -> Planned {
    let mut planned = Planned {
        tools: Vec::new(),
        commands: Vec::new(),
        dialog_commands: Vec::new(),
        cli_specs: Vec::new(),
        reports: Vec::new(),
    };
    plan_tools(table, entries, name, worlds, fetched.tools, &mut planned);
    plan_commands(
        table,
        entries,
        name,
        worlds,
        native_claim,
        slots,
        fetched.commands,
        fetched.cli,
        &mut planned,
    );
    planned
}

fn plan_tools(
    table: &Table,
    entries: &[Registered],
    name: &str,
    worlds: &[World],
    fetched: Result<Vec<ToolSpec>, DispatchError>,
    planned: &mut Planned,
) {
    if !(worlds.contains(&World::Tool) || worlds.contains(&World::ToolCatalog)) {
        return;
    }
    match fetched {
        Ok(specs) => {
            for spec in specs {
                let winner = if BUILTIN_TOOLS.contains(&spec.name.as_str())
                    || BUILTIN_TOOL_ALIASES.contains(&spec.name.as_str())
                    || spec.name == TOOL_SEARCH_NAME
                {
                    Some("built-in".to_string())
                } else {
                    table
                        .tools
                        .get(&spec.name)
                        .and_then(|index| entries.get(*index))
                        .map(|entry| entry.handle.name().to_string())
                };
                match winner {
                    Some(winner) => planned.reports.push(CollisionReport {
                        extension: name.to_string(),
                        name: spec.name,
                        kind: "tool",
                        winner,
                    }),
                    // #78: single-tool guests declare hints through extras;
                    // normalize on the way in so every consumer sees one shape.
                    None => planned.tools.push(spec.with_annotations_from_extras()),
                }
            }
        }
        Err(err) => {
            // A handle that cannot enumerate its tools keeps its other worlds;
            // report through the collision log.
            planned.reports.push(CollisionReport {
                extension: name.to_string(),
                name: "(tool world)".to_string(),
                kind: "tool",
                winner: format!("unavailable: {err}"),
            });
        }
    }
}

#[allow(clippy::too_many_arguments)] // every argument is one fact from the handle; grouping them into a struct here would be a fourth parameter shape to keep in sync.
fn plan_commands(
    table: &Table,
    entries: &[Registered],
    name: &str,
    worlds: &[World],
    native_claim: bool,
    slots: &[String],
    fetched: Result<Vec<CommandSpec>, DispatchError>,
    fetched_cli: Result<Option<CliSpec>, DispatchError>,
    planned: &mut Planned,
) {
    // The command-world verbs this handle planned, by (full, leaf), so the
    // optional `cli-spec` help can attach to the verb the `command` world
    // named (gh #171 slice 3: command spec still names the verb).
    let mut command_verbs: Vec<(String, String)> = Vec::new();
    if worlds.contains(&World::Command) {
        match fetched {
            Ok(specs) => {
                for spec in specs {
                    // Gh #224: a command that may call `lca:host/ui-dialogs`
                    // declares it in the spec's reserved extras; the interface
                    // then invokes it off its own thread.
                    let dialogs = spec
                        .extras
                        .get("dialogs")
                        .is_some_and(|value| value == "true");
                    // Only a native first-party handle may claim a reserved
                    // built-in slot, and only for one of the documented built-in
                    // names (ADR-0019); everything else namespaces as
                    // `<extension>.<command>` (ADR-0012's mechanism), so a
                    // third-party command can never shadow a built-in.
                    let claims_builtin = native_claim
                        && slots.contains(&spec.name)
                        && BUILTIN_COMMANDS.contains(&spec.name.as_str());
                    let full = if claims_builtin {
                        spec.name.clone()
                    } else {
                        format!("{name}.{}", spec.name)
                    };
                    let winner = table
                        .commands
                        .get(&full)
                        .and_then(|route| entries.get(route.entry()))
                        .map(|entry| entry.handle.name().to_string());
                    match winner {
                        Some(winner) => planned.reports.push(CollisionReport {
                            extension: name.to_string(),
                            name: full,
                            kind: "command",
                            winner,
                        }),
                        None => {
                            if dialogs {
                                planned.dialog_commands.push(full.clone());
                            }
                            command_verbs.push((full.clone(), spec.name.clone()));
                            planned.commands.push((
                                full,
                                PendingRoute::World(spec.name),
                                spec.completion,
                            ));
                        }
                    }
                }
            }
            Err(err) => {
                planned.reports.push(CollisionReport {
                    extension: name.to_string(),
                    name: "(command world)".to_string(),
                    kind: "command",
                    winner: format!("unavailable: {err}"),
                });
            }
        }
    }

    if worlds.contains(&World::Provider) {
        // FR-PROV-10 / ADR-0012: the host namespaces the three identity
        // exports itself, so two providers that both export `usage` can never
        // collide.
        for (leaf, op) in [
            ("login", IdentityCommand::Login),
            ("logout", IdentityCommand::Logout),
            ("usage", IdentityCommand::Usage),
        ] {
            let full = format!("{name}.{leaf}");
            let winner = table
                .commands
                .get(&full)
                .and_then(|route| entries.get(route.entry()))
                .map(|entry| entry.handle.name().to_string());
            match winner {
                Some(winner) => planned.reports.push(CollisionReport {
                    extension: name.to_string(),
                    name: full,
                    kind: "command",
                    winner,
                }),
                // An identity export declares no argument completion (its
                // argument is a provider name, and the editor's own `/login` row
                // completes those).
                None => planned.commands.push((
                    full,
                    PendingRoute::Identity(op),
                    lca_protocol::Completion::None,
                )),
            }
        }
    }

    // Gh #171 slice 3: a `cli` guest's optional `cli-spec` export names a verb
    // when no `command` world does, and supplies `--help` metadata. When both
    // worlds are declared the `command` spec still names the verb (slice 2's
    // precedence is unchanged); the cli spec only decorates it.
    if worlds.contains(&World::Cli) {
        match fetched_cli {
            Ok(Some(spec)) => {
                if worlds.contains(&World::Command) {
                    // Precedence: command spec names the verb. Attach help to
                    // the command verb whose leaf matches the cli spec's name,
                    // or to the one command verb when there is exactly one.
                    let target = command_verbs
                        .iter()
                        .find(|(_, leaf)| leaf == &spec.name)
                        .map(|(full, _)| full.clone())
                        .or_else(|| (command_verbs.len() == 1).then(|| command_verbs[0].0.clone()));
                    if let Some(full) = target {
                        planned.cli_specs.push((full, spec));
                    }
                } else {
                    let full = format!("{name}.{}", spec.name);
                    let winner = table
                        .commands
                        .get(&full)
                        .and_then(|route| entries.get(route.entry()))
                        .map(|entry| entry.handle.name().to_string())
                        .or_else(|| {
                            planned
                                .commands
                                .iter()
                                .find(|(planned_full, ..)| planned_full == &full)
                                .map(|_| name.to_string())
                        });
                    match winner {
                        Some(winner) => planned.reports.push(CollisionReport {
                            extension: name.to_string(),
                            name: full,
                            kind: "command",
                            winner,
                        }),
                        None => {
                            planned.commands.push((
                                full.clone(),
                                PendingRoute::Cli,
                                lca_protocol::Completion::None,
                            ));
                            planned.cli_specs.push((full, spec));
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                planned.reports.push(CollisionReport {
                    extension: name.to_string(),
                    name: "(cli spec)".to_string(),
                    kind: "command",
                    winner: format!("unavailable: {err}"),
                });
            }
        }
    }
}
