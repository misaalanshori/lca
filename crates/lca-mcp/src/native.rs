//! The in-process twin: spawns each server through the shared
//! [`Capabilities`](lca_tools::Capabilities) engine and serves the
//! `tool-catalog` world from the live connections.
//!
//! **The server table is a lookup, never a lease** (gh #554). It is taken to
//! resolve a call and released before any I/O; the per-server session lock is
//! what serialises one JSON-RPC exchange at a time, and it lives behind an `Arc`
//! so a call can hold it without holding the table. A slow or hung server
//! therefore cannot freeze `/mcp`, the status line, a settings change, or a
//! reconnect's kill. The call itself runs on `tokio::task::spawn_blocking`
//! (`tool_call.rs`), because the transports are synchronous by design and a
//! turn awaits this from a Tokio worker - an embedder may run a current-thread
//! runtime, where `block_in_place` panics.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::ServerConfig;

/// The capability grants this subsystem needs: `process` to spawn the
/// servers, `fs` (workspace read) for the scope they run in, and `temp`
/// (read-write) for staging binary resource payloads (gh #344).
///
/// This is the **only** declaration now. It used to be paired with
/// `extension.toml`, with a parity test keeping the two in step; the WASM
/// guest and its manifest died with ADR-0047, so the concern the parity test
/// guarded — one capability set with one source of truth — is satisfied by
/// there being exactly one table left to read.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        process: true,
        fs: vec![
            // Gh #556: infallible constructors for names in the fixed vocabulary,
            // so nothing here can be a panicking path any more.
            lca_permissions::ScopeGrant::workspace(lca_permissions::FsMode::Read),
            // gh #344: binary resource payloads stage in the per-session
            // temp scope (owner-only, scope-checked), never shared /tmp.
            lca_permissions::ScopeGrant::temp(lca_permissions::FsMode::ReadWrite),
        ],
        fs_declared: true,
        ..Default::default()
    }
}

/// [`Stdio`](crate::Stdio) over one spawned child.
pub(crate) struct ChildPipe {
    caps: Arc<lca_tools::Capabilities>,
    handle: u32,
}

impl crate::Stdio for ChildPipe {
    fn write_all(&self, bytes: &[u8]) -> Result<(), String> {
        self.caps
            .process_write_stdin(self.handle, bytes)
            .map(|_| ())
            .map_err(|err| format!("MCP server write failed: {err}"))
    }

    fn read_some(&self, max: usize) -> Result<Option<Vec<u8>>, String> {
        self.caps
            .process_read_stdout(self.handle, max)
            .map_err(|err| format!("MCP server read failed: {err}"))
    }
}

/// One live server: a stdio child or a remote endpoint. Both serve
/// the same spec and call shapes; only the pipe differs.
pub(crate) enum LiveServer {
    Stdio {
        caps: Arc<lca_tools::Capabilities>,
        handle: u32,
        /// One JSON-RPC exchange at a time per server, which is also
        /// what keeps response ids matched to their requests. Behind an
        /// `Arc` so a call can hold it without holding the server table
        /// (gh #554): the table is the only owner of the *set* of servers,
        /// and this only moves the per-server lock out of the table's scope.
        session: Arc<Mutex<crate::Session<ChildPipe>>>,
        specs: Vec<lca_protocol::ToolSpec>,
        /// Qualified name back to the server-side tool name.
        calls: BTreeMap<String, String>,
        /// Every tool the server listed, hidden included, with the name it was
        /// assigned and its effective exposure (gh #586). `specs` is this minus
        /// the hidden entries; the surfaces that answer "what does this server
        /// have" read this, the ones that answer "what can the model reach" read
        /// `specs`.
        listing: Vec<lca_protocol::ToolSpec>,
        /// The entry's exposure (resource-tool width included).
        exposure: lca_protocol::ToolExposure,
        /// Whether the handshake offered resources.
        resources: bool,
    },
    Http {
        /// Same rule as the stdio session above (gh #554).
        session: Arc<Mutex<crate::remote::HttpSession>>,
        specs: Vec<lca_protocol::ToolSpec>,
        /// Qualified name back to the server-side tool name.
        calls: BTreeMap<String, String>,
        /// Same rule as the stdio listing above (gh #586).
        listing: Vec<lca_protocol::ToolSpec>,
        /// The entry's exposure (resource-tool width included).
        exposure: lca_protocol::ToolExposure,
        /// Whether the handshake offered resources.
        resources: bool,
    },
}

impl LiveServer {
    fn shutdown(&self) {
        if let LiveServer::Stdio { caps, handle, .. } = self {
            let _ = caps.process_kill(*handle);
        }
    }

    pub(crate) fn specs(&self) -> &[lca_protocol::ToolSpec] {
        match self {
            LiveServer::Stdio { specs, .. } | LiveServer::Http { specs, .. } => specs,
        }
    }

    pub(crate) fn calls(&self) -> &BTreeMap<String, String> {
        match self {
            LiveServer::Stdio { calls, .. } | LiveServer::Http { calls, .. } => calls,
        }
    }

    /// The server's listing (gh #586): every tool it said it has, `hidden`
    /// included, with the assigned name and effective exposure on each. Crate
    /// visibility because two in-crate surfaces read it - the status row's count
    /// and the CLI's tool names - and a public accessor would be a second name
    /// for a fact `specs` already half-tells.
    pub(crate) fn listing(&self) -> &[lca_protocol::ToolSpec] {
        match self {
            LiveServer::Stdio { listing, .. } | LiveServer::Http { listing, .. } => listing,
        }
    }

    pub(crate) fn exposure(&self) -> lca_protocol::ToolExposure {
        match self {
            LiveServer::Stdio { exposure, .. } | LiveServer::Http { exposure, .. } => *exposure,
        }
    }

    pub(crate) fn offers_resources(&self) -> bool {
        match self {
            LiveServer::Stdio { resources, .. } | LiveServer::Http { resources, .. } => *resources,
        }
    }
}

/// One `list_mcp_resources` row (pi's shape, plus the server).
pub(crate) fn resource_row(server: &str, resource: &crate::McpResource) -> serde_json::Value {
    let mut row = serde_json::json!({
        "server": server,
        "uri": resource.uri,
        "name": resource.name,
    });
    if let Some(title) = &resource.title {
        row["title"] = title.clone().into();
    }
    if let Some(description) = &resource.description {
        row["description"] = description.clone().into();
    }
    if let Some(mime) = &resource.mime_type {
        row["mimeType"] = mime.clone().into();
    }
    row
}

/// Map read contents to one result: text stays text, images ride the image
/// lane, other bytes stage into the session's temp scope and the model
/// receives that path (pi's rule).
///
/// Gh #344: staging used to write `<system tmp>/lca-mcp-resources/
/// {server}-{counter}-{safe}` with a raw `std::fs::write`. That directory is
/// shared and world-writable, the counter restarts at 0 every process, and
/// `fs::write` follows symlinks - so a local attacker could pre-plant a link
/// at a predictable name and have the user's own process write through it.
/// It also bypassed the capability scopes entirely and never cleaned up.
///
/// Staging now goes through [`Capabilities::fs_write_new`] on the `temp`
/// scope: one private directory per session (`<data>/tmp/<session>`, removed
/// at exit by the session-temp guard), created with `create_new` so a
/// planted entry is an error rather than a target, owner-only `0600`.
pub(crate) fn read_result(
    caps: &lca_tools::Capabilities,
    call_id: &str,
    server: &str,
    contents: Vec<crate::ResourceContent>,
) -> Result<lca_protocol::ToolResult, String> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut text = String::new();
    let mut images = Vec::new();
    for content in contents {
        match content {
            crate::ResourceContent::Text { text: part, .. } => text.push_str(&part),
            crate::ResourceContent::Blob {
                uri,
                mime_type,
                bytes,
            } => {
                let image = mime_type
                    .as_deref()
                    .is_some_and(|mime| mime.starts_with("image/"));
                if image {
                    images.push(lca_protocol::ImageContent {
                        media_type: mime_type.unwrap_or_else(|| "image/png".to_string()),
                        bytes,
                    });
                    continue;
                }
                let staged = stage_blob(caps, server, &uri, &bytes, &COUNTER)
                    .map_err(|err| format!("cannot stage the resource: {err}"))?;
                text.push_str(&staged.to_string_lossy());
            }
        }
    }
    let mut result = lca_protocol::ToolResult::ok(call_id.to_string(), text);
    result.images = images;
    Ok(result)
}

/// Write one binary resource into the session temp scope and return its
/// absolute path, for the model to read.
///
/// The scope resolves the relative name against `<data>/tmp/<session>`, so
/// the directory is per-session and private; the name only has to be unique
/// *within* it, which the counter plus the server name gives. The write is
/// `create_new`, and a collision retries with the next counter value rather
/// than clobbering whatever is there.
fn stage_blob(
    caps: &lca_tools::Capabilities,
    server: &str,
    uri: &str,
    bytes: &[u8],
    counter: &std::sync::atomic::AtomicU64,
) -> Result<std::path::PathBuf, String> {
    let leaf = uri.rsplit('/').next().unwrap_or("resource");
    let safe: String = leaf
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let server_part: String = server
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    // The scope check runs inside `fs_write_new`; a refusal is reported as
    // the staging failure (the denial is recorded by the capability layer).
    let mut last = String::new();
    for _ in 0..8 {
        let id = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("{server_part}-{id}-{safe}");
        match caps.fs_write_new("temp", &name, bytes) {
            Ok(()) => {
                // The path the model must read: the slot the scope resolved,
                // not the system temp dir.
                let base = caps.scope_root("temp").ok_or_else(|| {
                    "the temp scope is not available to this extension".to_string()
                })?;
                return Ok(base.join(&name));
            }
            Err(err) => {
                last = err.to_string();
                // A name collision (another server used this slot) retries;
                // any other refusal is final.
                if !last.contains("exists") {
                    break;
                }
            }
        }
    }
    Err(last)
}

/// One worker's report: the generation it was started for, and the row it
/// produced (gh #632 §2). The generation travels **with** the row so a stale
/// worker cannot land into a newer table.
pub(crate) type Landed = (u64, ManagedServer);

/// What one managed server is doing (the `/mcp` rows read these).
#[derive(Debug, Clone)]
pub struct ServerStatus {
    /// pi's server name.
    pub name: String,
    /// How the model reaches its tools.
    pub exposure: crate::config::McpExposure,
    /// Which file defined it (edits persist there, or to the
    /// project override).
    pub source: crate::config::ServerSource,
    /// Whether it is switched on.
    pub enabled: bool,
    /// The connection state.
    pub state: ServerStateKind,
    /// How many tools the server **listed** (gh #586): `hidden` entries count,
    /// because the server does have them - they are simply not offered to the
    /// model. Zero unless connected. Counting registered specs made a `hidden`
    /// server read `0 tools` while the server had one, and the same word then
    /// meant two different numbers in two surfaces.
    pub tools: usize,
    /// Whether the live handshake offered resources (gh #585).
    ///
    /// False unless connected: no connection, no claim. That is not the same
    /// statement as "connected and said no" - a server still connecting has
    /// not been asked yet, so the reader must not take `false` as a denial.
    pub offers_resources: bool,
}

/// One managed server's connection state.
#[derive(Debug, Clone)]
pub enum ServerStateKind {
    /// Handshook and listed.
    Connected,
    /// Kept without connecting.
    Disabled,
    /// A background worker is connecting it (gh #418 Phase E: a slow or
    /// hanging server must not hold up the interface, so startup returns
    /// immediately and the row says so instead of lying about "Failed").
    Connecting,
    /// The handshake failed; the string names the cause.
    Failed(String),
    /// The server wants OAuth; the string says which scopes.
    NeedsSignIn(String),
}

/// What one managed server *is* (gh #632): the live handle lives **inside**
/// `Connected`, so "connected with nothing live" cannot be written down.
///
/// The old shape kept `state: ServerStateKind` and `live: Option<LiveServer>` as
/// two independent fields, and a reader could observe the pair
/// `(Connected, None)` - "connected (0 tools)" - in the window
/// `rebuild_connecting` opened between shutting a session down and installing
/// its replacement. Encoding the handle in the variant removes the window rather
/// than narrowing it: there is no `live` field to be out of step with a state.
pub(crate) enum ServerState {
    /// Kept without connecting.
    Disabled,
    /// A background worker of this **generation** is connecting it (gh #418
    /// Phase E: a slow server must not hold up the interface).
    Connecting {
        /// The rebuild that spawned the worker. A landing is accepted only by
        /// the placeholder of its own generation (gh #632 §2), so a worker from
        /// before a `/mcp logout` cannot resurrect the session it was built for.
        generation: u64,
    },
    /// Handshook and listed. The live handle is the state.
    Connected {
        /// The session, owned by the row.
        live: LiveServer,
    },
    /// The handshake failed; the string names the cause.
    Failed(String),
    /// The server wants OAuth; the string says which scopes.
    NeedsSignIn(String),
}

impl ServerState {
    /// The public view of this state (no handle: [`ServerStatus`] is what
    /// surfaces render).
    fn kind(&self) -> ServerStateKind {
        match self {
            ServerState::Disabled => ServerStateKind::Disabled,
            ServerState::Connecting { .. } => ServerStateKind::Connecting,
            ServerState::Connected { .. } => ServerStateKind::Connected,
            ServerState::Failed(err) => ServerStateKind::Failed(err.clone()),
            ServerState::NeedsSignIn(detail) => ServerStateKind::NeedsSignIn(detail.clone()),
        }
    }

    /// The live session, when this row has one.
    pub(crate) fn live(&self) -> Option<&LiveServer> {
        match self {
            ServerState::Connected { live } => Some(live),
            _ => None,
        }
    }

    fn is_connecting(&self) -> bool {
        matches!(self, ServerState::Connecting { .. })
    }
}

/// One managed server: its entry and what it is doing.
///
/// Crate-visible because a background worker hands its finished row back to
/// the manager through a channel (gh #418 Phase E); the type never leaves the
/// crate, and [`McpBridge::statuses`] is the public view.
pub(crate) struct ManagedServer {
    pub(crate) entry: crate::config::ServerEntry,
    pub(crate) state: ServerState,
}

impl ManagedServer {
    fn status(&self) -> ServerStatus {
        ServerStatus {
            name: self.entry.name.clone(),
            exposure: self.entry.exposure,
            source: self.entry.source,
            enabled: self.entry.enabled,
            state: self.state.kind(),
            tools: self
                .state
                .live()
                .map(|live| live.listing().len())
                .unwrap_or(0),
            offers_resources: self.state.live().is_some_and(LiveServer::offers_resources),
        }
    }

    /// Close this row's session, if it has one.
    ///
    /// The row becomes `Disabled` because it no longer is anything: every caller
    /// replaces or clears it on the next line, and leaving it `Connected` with
    /// no session was exactly the state gh #632 removed.
    fn shutdown(&mut self) {
        if let ServerState::Connected { live } =
            std::mem::replace(&mut self.state, ServerState::Disabled)
        {
            live.shutdown();
        }
    }
}

/// The bridge: one long-lived session per connected server, plus a
/// state row for every managed entry (connected or not). The rows sit
/// behind a lock so the manager can rebuild in place: the registry
/// keeps one handle and later turns see the new table with no
/// re-registration.
pub struct McpBridge {
    /// The set of servers. A call never holds this across its I/O (gh #554):
    /// it takes what it needs out and drops the guard.
    pub(crate) servers: Mutex<Vec<ManagedServer>>,
    /// How many times the **row set has changed** (gh #584): bumped by every
    /// mutation, read by the registry to decide whether the specs it holds are
    /// still the bridge's. A version, not a count of tools - two servers
    /// swapping tool names keeps a count identical, and that is exactly a
    /// change `ExtensionRegistry` has to re-plan for.
    servers_version: std::sync::atomic::AtomicU64,
    /// The bridge's own capability engine (gh #344). Binary resources are
    /// staged through its `temp` scope, so the write is scope-checked and
    /// owner-only instead of a raw write into a shared world-writable
    /// directory.
    pub(crate) caps: Arc<lca_tools::Capabilities>,
    /// The generation each rebuild mints (gh #632 §2). A worker carries the
    /// value it started under, and only the placeholder of that same value
    /// accepts its landing.
    generation: std::sync::atomic::AtomicU64,
}

/// Qualify one server's listed tools and build its call routing.
///
/// One helper for both transports, because the routing map must be keyed
/// by the name `qualify_tools` *assigned* - for a sanitized collision or an
/// overlong name that is the `_<hash8>` form, not the server's spelling.
/// Deriving it from the specs instead of the listing is what keeps two
/// colliding tools separately callable (gh #418 Phase C#C2).
/// What one connection's listing qualified into (gh #586).
struct Qualified {
    /// The listing, `hidden` included: every tool the server said it has.
    listing: Vec<lca_protocol::ToolSpec>,
    /// The reachable subset: the listing minus `hidden`.
    specs: Vec<lca_protocol::ToolSpec>,
    /// Qualified name back to the server-side spelling, for call routing.
    calls: BTreeMap<String, String>,
}

/// One plan, two views (gh #586).
///
/// `assigned_pairs` resolves every listed tool - the entry's exposure, its
/// `toolExposure` rules, a sanitized collision, the `_<hash8>` suffix - and
/// `hidden` is the only thing that separates "what the server has" from "what
/// the model can reach". Splitting the result here rather than after a second
/// planning pass keeps the two views provably identical.
fn qualify_listed(
    name: &str,
    listed: Vec<crate::ServerTool>,
    entry: &crate::config::ServerEntry,
) -> Result<Qualified, String> {
    let pairs = crate::assigned_pairs(name, listed, entry.exposure, &entry.tool_exposure)?;
    let calls: BTreeMap<String, String> = pairs
        .iter()
        .filter(|(_, spec)| spec.exposure != lca_protocol::ToolExposure::Hidden)
        .map(|(original, spec)| (spec.name.clone(), original.clone()))
        .collect();
    let listing: Vec<lca_protocol::ToolSpec> = pairs.iter().map(|(_, spec)| spec.clone()).collect();
    let specs: Vec<lca_protocol::ToolSpec> = pairs
        .into_iter()
        .filter(|(_, spec)| spec.exposure != lca_protocol::ToolExposure::Hidden)
        .map(|(_, spec)| spec)
        .collect();
    Ok(Qualified {
        listing,
        specs,
        calls,
    })
}

/// Connect one stdio entry: spawn (the permission layer asks),
/// handshake, list, qualify with the entry's exposure.
/// Kills a spawned MCP child unless it was defused (gh #632 §3).
///
/// Every handshake failure path - `initialize`, `tools/list`, the schema
/// qualification pass, a timeout - used to return the error and **leak the OS
/// process**: `process_kill` was only ever called on a successful session's
/// shutdown. A guard makes the kill a property of the function's exit rather
/// than of each `return`, so a new failure path cannot forget it.
struct ChildGuard<'a> {
    caps: &'a lca_tools::Capabilities,
    handle: u32,
}

impl Drop for ChildGuard<'_> {
    fn drop(&mut self) {
        let _ = self.caps.process_kill(self.handle);
    }
}

fn connect_one_stdio(
    caps: &Arc<lca_tools::Capabilities>,
    entry: &crate::config::ServerEntry,
    config: &ServerConfig,
) -> Result<LiveServer, String> {
    let handle = caps
        .process_spawn_in(
            &config.command,
            &config.args,
            "workspace",
            config.cwd.as_deref(),
            &config.env,
        )
        .map_err(|err| format!("MCP server {:?} did not start: {err}", entry.name))?;
    let guard = ChildGuard { caps, handle };
    let outcome = (|| -> Result<LiveServer, String> {
        let mut session = crate::Session::new(ChildPipe {
            caps: caps.clone(),
            handle,
        });
        let offers = session.initialize()?;
        let listed = session.tools(&entry.name)?;
        let qualified = qualify_listed(&entry.name, listed, entry)?;
        Ok(LiveServer::Stdio {
            caps: caps.clone(),
            handle,
            session: Arc::new(Mutex::new(session)),
            specs: qualified.specs,
            calls: qualified.calls,
            listing: qualified.listing,
            exposure: entry.exposure.as_tool_exposure(),
            resources: offers,
        })
    })();
    match outcome {
        Ok(live) => {
            // The live session owns the handle from here; the guard must not
            // kill what it just handed over.
            std::mem::forget(guard);
            Ok(live)
        }
        Err(err) => {
            // Read the child's tail **before** the guard drops (the kill ends
            // the process the tail came from), then let `Drop` kill it: a
            // handshake that failed halfway left a child with pipes nobody
            // reads, which outlived the error forever.
            let tail = crate::stdio_tail::stderr_tail(caps, handle);
            drop(guard);
            Err(format!("MCP server {:?} failed: {err}{tail}", entry.name))
        }
    }
}

/// Connect one remote entry, sorting the outcome into live, silent
/// sign-in, or failure (a 401 is a state, not a transport error).
fn connect_one_http(
    caps: &Arc<lca_tools::Capabilities>,
    entry: &crate::config::ServerEntry,
    config: &crate::HttpServerConfig,
) -> Result<LiveServer, ServerStateKind> {
    let mut session = crate::remote::HttpSession::new(caps.clone(), config.clone());
    let offers = match session.initialize() {
        Ok(offers) => offers,
        Err(err) => {
            return Err(if err.contains(crate::remote::NEEDS_AUTH_MARKER) {
                ServerStateKind::NeedsSignIn(err)
            } else {
                ServerStateKind::Failed(err)
            });
        }
    };
    let listed = session
        .tools(&entry.name)
        .map_err(ServerStateKind::Failed)?;
    let qualified = qualify_listed(&entry.name, listed, entry).map_err(ServerStateKind::Failed)?;
    Ok(LiveServer::Http {
        session: Arc::new(Mutex::new(session)),
        specs: qualified.specs,
        calls: qualified.calls,
        listing: qualified.listing,
        exposure: entry.exposure.as_tool_exposure(),
        resources: offers,
    })
}

/// Wrap one inline stdio config in a default entry (the phase-1
/// constructor: direct, enabled, never persisted).
fn inline_stdio(config: ServerConfig) -> crate::config::ServerEntry {
    crate::config::ServerEntry {
        name: config.name.clone(),
        kind: crate::config::EntryKind::Stdio {
            command: config.command.clone(),
            args: config.args.clone(),
            cwd: config.cwd.clone(),
            env: config.env.clone(),
        },
        enabled: true,
        exposure: crate::config::McpExposure::Direct,
        tool_exposure: Vec::new(),
        description: String::new(),
        source: crate::config::ServerSource::Inline,
    }
}

/// Wrap one inline HTTP config in a default entry (the phase-2
/// constructor).
fn inline_http(config: crate::HttpServerConfig) -> crate::config::ServerEntry {
    crate::config::ServerEntry {
        name: config.name.clone(),
        kind: crate::config::EntryKind::Http {
            url: config.url.clone(),
            headers: config.headers.clone(),
            timeout_secs: config.timeout_secs,
            oauth: config.oauth.clone(),
        },
        enabled: true,
        exposure: crate::config::McpExposure::Direct,
        tool_exposure: Vec::new(),
        description: String::new(),
        source: crate::config::ServerSource::Inline,
    }
}

impl McpBridge {
    /// Connect managed entries: every enabled server is tried, and
    /// every entry lands a state row (connected, disabled, failed, or
    /// needs-sign-in). One server's failure never blocks the rest;
    /// the strict constructors below are the all-or-nothing twins.
    pub fn connect_managed(
        caps: Arc<lca_tools::Capabilities>,
        entries: Vec<crate::config::ServerEntry>,
    ) -> McpBridge {
        Self::connect_managed_blocking(caps, entries)
    }

    /// Connect every enabled entry **synchronously** (the all-in-one shape
    /// the standalone constructors and the tests use).
    fn connect_managed_blocking(
        caps: Arc<lca_tools::Capabilities>,
        entries: Vec<crate::config::ServerEntry>,
    ) -> McpBridge {
        let mut servers = Vec::with_capacity(entries.len());
        for entry in entries {
            servers.push(Self::connect_entry(&caps, entry));
        }
        McpBridge {
            servers: Mutex::new(servers),
            servers_version: std::sync::atomic::AtomicU64::new(0),
            generation: std::sync::atomic::AtomicU64::new(1),
            caps,
        }
    }

    /// Build the row for one entry, connecting now.
    fn connect_entry(
        caps: &Arc<lca_tools::Capabilities>,
        entry: crate::config::ServerEntry,
    ) -> ManagedServer {
        if !entry.enabled {
            return ManagedServer {
                entry,
                state: ServerState::Disabled,
            };
        }
        match &entry.kind {
            crate::config::EntryKind::Stdio { .. } => {
                let Some(config) = entry.stdio_config() else {
                    return ManagedServer {
                        entry,
                        state: ServerState::Failed("no stdio config".to_string()),
                    };
                };
                match connect_one_stdio(caps, &entry, &config) {
                    Ok(live) => ManagedServer {
                        entry,
                        state: ServerState::Connected { live },
                    },
                    Err(err) => ManagedServer {
                        entry,
                        state: ServerState::Failed(err),
                    },
                }
            }
            crate::config::EntryKind::Http { .. } => {
                let Some(config) = entry.http_config() else {
                    return ManagedServer {
                        entry,
                        state: ServerState::Failed("no http config".to_string()),
                    };
                };
                match connect_one_http(caps, &entry, &config) {
                    Ok(live) => ManagedServer {
                        entry,
                        state: ServerState::Connected { live },
                    },
                    Err(kind) => ManagedServer {
                        entry,
                        state: match kind {
                            ServerStateKind::NeedsSignIn(detail) => {
                                ServerState::NeedsSignIn(detail)
                            }
                            other => ServerState::Failed(match other {
                                ServerStateKind::Failed(err) => err,
                                _ => "the server did not connect".to_string(),
                            }),
                        },
                    },
                }
            }
        }
    }

    /// Start every enabled entry connecting on a background worker and
    /// return at once (gh #418 Phase E, NFR-3's cold start).
    ///
    /// Each worker hands its finished row back through `done`, so the
    /// manager can land it without the worker touching the table (the
    /// table is rebuilt on every edit, and a worker writing into a table
    /// that has since been replaced would resurrect a dead server's row).
    /// Until a row lands its state is [`ServerStateKind::Connecting`], which
    /// `/mcp` reports honestly rather than silently omitting the server.
    ///
    /// A disabled entry is never spawned: it lands its `Disabled` row
    /// immediately and no worker starts.
    pub(crate) fn spawn_connections(
        caps: Arc<lca_tools::Capabilities>,
        entries: Vec<crate::config::ServerEntry>,
        done: std::sync::mpsc::Sender<Landed>,
    ) -> McpBridge {
        // A fresh bridge is generation 1: the placeholders and the workers that
        // will land into them carry the same number, and every rebuild mints the
        // next one (gh #632 §2).
        let generation = 1;
        let (servers, work) = McpBridge::placeholders(entries, generation);
        McpBridge {
            servers: Mutex::new(servers),
            servers_version: std::sync::atomic::AtomicU64::new(0),
            generation: std::sync::atomic::AtomicU64::new(generation),
            caps: caps.clone(),
        }
        .starting(caps, work, done)
    }

    /// The rows one generation starts from, and the entries that need a worker.
    ///
    /// Pure: it builds placeholders and never spawns. [`Self::rebuild_connecting`]
    /// installs these **before** any worker exists, which is the ordering gh #632
    /// §1 is about - a worker cannot land into a table that does not match its
    /// generation yet.
    fn placeholders(
        entries: Vec<crate::config::ServerEntry>,
        generation: u64,
    ) -> (Vec<ManagedServer>, Vec<(u64, crate::config::ServerEntry)>) {
        let mut servers = Vec::with_capacity(entries.len());
        let mut work = Vec::new();
        for entry in entries {
            if !entry.enabled {
                servers.push(ManagedServer {
                    entry,
                    state: ServerState::Disabled,
                });
                continue;
            }
            servers.push(ManagedServer {
                entry: entry.clone(),
                state: ServerState::Connecting { generation },
            });
            work.push((generation, entry));
        }
        (servers, work)
    }

    /// Start one worker per entry in `work`; each reports `(generation, row)`.
    fn starting(
        self,
        caps: Arc<lca_tools::Capabilities>,
        work: Vec<(u64, crate::config::ServerEntry)>,
        done: std::sync::mpsc::Sender<Landed>,
    ) -> McpBridge {
        for (index, (generation, entry)) in work.into_iter().enumerate() {
            let caps_for_worker = caps.clone();
            let done_for_worker = done.clone();
            // A named thread per server: a hung handshake must not consume a
            // shared pool worker for the whole 10-second window (and the
            // process capability's spawn is a blocking call by design).
            let spawned = std::thread::Builder::new()
                .name(format!("mcp-connect-{index}"))
                .spawn(move || {
                    let row = McpBridge::connect_entry(&caps_for_worker, entry);
                    let _ = done_for_worker.send((generation, row));
                });
            if let Err(err) = spawned {
                // The thread could not start: say so rather than leave the row
                // "connecting" forever, which would look like a slow server.
                let mut servers = self.locked_mut();
                if let Some(slot) = servers.iter_mut().find(|server| {
                    matches!(
                        &server.state,
                        ServerState::Connecting { generation: g } if *g == generation
                    )
                }) {
                    slot.state = ServerState::Failed(format!("cannot start a worker: {err}"));
                }
            }
        }
        self
    }

    /// Land one finished row: install it iff the placeholder waiting for it is
    /// **this generation's** (gh #632 §2).
    ///
    /// Matched by name *and* generation. Name alone was the unversioned shape:
    /// a worker started before `/mcp logout` or `/mcp exposure … hidden` landed
    /// into the *new* generation's plain `Connecting` slot, resurrecting a
    /// session the user had just ended - and the correct worker, arriving
    /// second, found `Connected` and was discarded. A landing from another
    /// generation is dropped and its session is shut down (which kills the
    /// child), so a stale worker can neither win nor leak.
    pub(crate) fn land(&self, generation: u64, row: ManagedServer) -> bool {
        // Gh #584: a row landing adds (or frees) the tools this bridge
        // declares, so the registry has to see a new version.
        let mut servers = self.locked_mut();
        let Some(slot) = servers.iter_mut().find(|server| {
            server.entry.name == row.entry.name
                && matches!(
                    &server.state,
                    ServerState::Connecting { generation: g } if *g == generation
                )
        }) else {
            // Dropped: the table moved on (or this is a stale generation). Kill
            // whatever the worker opened so it does not outlive its row.
            let mut row = row;
            row.shutdown();
            return false;
        };
        *slot = row;
        true
    }

    /// Whether any row is still connecting (the startup wait's question).
    pub fn has_connecting(&self) -> bool {
        self.locked()
            .iter()
            .any(|server| server.state.is_connecting())
    }

    /// The names of servers still connecting, in entry order.
    pub fn connecting_names(&self) -> Vec<String> {
        self.locked()
            .iter()
            .filter(|server| server.state.is_connecting())
            .map(|server| server.entry.name.clone())
            .collect()
    }

    /// Reconnect every managed entry in place (the manager calls
    /// this after any edit): old sessions shut down, states refresh,
    /// and the same handle serves the new table.
    ///
    /// Synchronous; the manager's own path is `rebuild_connecting`, which
    /// keeps the edit instant for the same reason startup is (gh #418
    /// Phase E).
    pub fn rebuild(
        &self,
        caps: Arc<lca_tools::Capabilities>,
        entries: Vec<crate::config::ServerEntry>,
    ) {
        let mut servers = self.locked_mut();
        for server in servers.iter_mut() {
            server.shutdown();
        }
        *servers = McpBridge::connect_managed(caps, entries).take_servers();
    }

    /// [`McpBridge::rebuild`] without blocking: replace the rows with this
    /// generation's `Connecting` placeholders, then let the workers report back.
    ///
    /// **The ordering is the fix** (gh #632 §1). The old body shut the sessions
    /// down, *dropped the lock*, started the workers (which could already land),
    /// then re-locked and shut **everything** down again - destroying a fast
    /// worker's landing - and installed placeholders whose worker had already
    /// exited: a permanent `Connecting` zombie. It also left a window in which a
    /// reader saw `(Connected, live: None)`.
    ///
    /// Now the new placeholders are built first, and the old sessions' shutdown
    /// and the row swap happen under **one** lock hold, so a reader sees either
    /// the old row or `Connecting { this generation }` - never a row whose
    /// session is gone, and never a table a worker could land into early. The
    /// workers start only after the swap is published.
    pub(crate) fn rebuild_connecting(
        &self,
        caps: Arc<lca_tools::Capabilities>,
        entries: Vec<crate::config::ServerEntry>,
        done: std::sync::mpsc::Sender<Landed>,
    ) {
        let generation = self
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let (fresh, work) = McpBridge::placeholders(entries, generation);
        {
            let mut servers = self.locked_mut();
            for server in servers.iter_mut() {
                server.shutdown();
            }
            *servers = fresh;
        }
        // Published: every enabled row now waits for `generation`, so a worker
        // from an older one is dropped by `land` instead of resurrecting it.
        McpBridge::start_workers(&caps, work, done);
    }

    /// Start the workers for `work` (the free-function half of [`Self::starting`],
    /// used by a rebuild that already published its placeholders).
    fn start_workers(
        caps: &Arc<lca_tools::Capabilities>,
        work: Vec<(u64, crate::config::ServerEntry)>,
        done: std::sync::mpsc::Sender<Landed>,
    ) {
        for (index, (generation, entry)) in work.into_iter().enumerate() {
            let caps_for_worker = caps.clone();
            let done_for_worker = done.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("mcp-reconnect-{index}"))
                .spawn(move || {
                    let row = McpBridge::connect_entry(&caps_for_worker, entry);
                    let _ = done_for_worker.send((generation, row));
                });
            if let Err(err) = spawned {
                // A thread that cannot start leaves its placeholder waiting
                // forever; say so instead (the row is this generation's, so the
                // caller cannot mistake it for an older one).
                eprintln!("warning: cannot start an MCP reconnect worker: {err}");
            }
        }
    }

    /// Take the rows out (rebuild plumbing only).
    fn take_servers(self) -> Vec<ManagedServer> {
        // Bumped like every other change: the rows are leaving this bridge, and
        // a caller that kept the handle has to re-plan against an empty set.
        self.locked_mut().drain(..).collect()
    }

    /// Spawn every server (each spawn asks the permission layer),
    /// handshake, and list tools. A refusal stops the bridge: a server
    /// the user declined never starts, and the denial is recorded on
    /// the engine by the spawn itself.
    pub fn connect(
        caps: Arc<lca_tools::Capabilities>,
        servers: Vec<ServerConfig>,
    ) -> Result<McpBridge, String> {
        let entries = servers.into_iter().map(inline_stdio).collect::<Vec<_>>();
        let bridge = McpBridge::connect_managed(caps, entries);
        for server in bridge.locked().iter() {
            if let ServerState::Failed(err) = &server.state {
                return Err(err.clone());
            }
        }
        Ok(bridge)
    }

    /// Connect every remote server over streamable HTTP (each
    /// handshake asks nothing: authentication rides stored tokens,
    /// and a 401 reports that sign-in is needed). A failure stops
    /// the bridge with the server and the cause named.
    pub fn connect_http(
        caps: Arc<lca_tools::Capabilities>,
        servers: Vec<crate::HttpServerConfig>,
    ) -> Result<McpBridge, String> {
        let entries = servers.into_iter().map(inline_http).collect::<Vec<_>>();
        let bridge = McpBridge::connect_managed(caps, entries);
        for server in bridge.locked().iter() {
            match &server.state {
                ServerState::Failed(err) | ServerState::NeedsSignIn(err) => {
                    return Err(err.clone());
                }
                // The standalone constructors are synchronous, so a
                // `Connecting` row cannot occur here; listing it keeps the
                // match exhaustive as the state set grows.
                ServerState::Connected { .. }
                | ServerState::Disabled
                | ServerState::Connecting { .. } => {}
            }
        }
        Ok(bridge)
    }

    /// Lock the rows for one **read** (poisoning recovers: a dead manager
    /// thread must not wedge the turn). A read never bumps the version, so
    /// `/mcp`'s polling does not make the registry re-plan.
    pub(crate) fn locked(&self) -> std::sync::MutexGuard<'_, Vec<ManagedServer>> {
        self.servers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Lock the rows to **change** them (gh #584), bumping the specs version
    /// first. One helper rather than a bump at each site: a missed *read* is
    /// harmless, a missed *write* is the whole signal. Every mutation of the
    /// row set goes through here - `land`, `rebuild`, `rebuild_connecting`,
    /// `take_servers`, `Drop` - and the sites are countable
    /// (`grep -n "locked_mut()"`).
    pub(crate) fn locked_mut(&self) -> std::sync::MutexGuard<'_, Vec<ManagedServer>> {
        self.servers_version
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.locked()
    }

    /// The version the specs the registry holds were built from (gh #584): `0`
    /// before any change, `1` after the first. `ExtensionRegistry` re-plans a
    /// handle only when this moves.
    pub fn specs_version(&self) -> u64 {
        self.servers_version
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// One state row per managed entry, in entry order (the `/mcp`
    /// rows read these).
    pub fn statuses(&self) -> Vec<ServerStatus> {
        self.locked().iter().map(ManagedServer::status).collect()
    }

    /// The servers offering resources, in entry order (borrows
    /// the locked rows the caller holds). Hidden servers stay out:
    /// their tools never registered, and neither do their resources.
    fn resource_servers(servers: &[ManagedServer]) -> Vec<(String, &LiveServer)> {
        servers
            .iter()
            .filter_map(|server| {
                server.state.live().and_then(|live| {
                    (live.offers_resources()
                        && live.exposure() != lca_protocol::ToolExposure::Hidden)
                        .then(|| (server.entry.name.clone(), live))
                })
            })
            .collect()
    }

    /// One server's **listing** with each tool's effective exposure (gh #418
    /// Phase G's inspector). Empty for an unknown or unconnected server.
    ///
    /// The listing, not `specs` (gh #586): the inspector answers "what does this
    /// server have", so a `hidden` tool appears there marked `hidden` - otherwise
    /// the inspector and `mcp list` disagree about how many tools a server has.
    pub fn server_tools(&self, server: &str) -> Vec<lca_protocol::ToolSpec> {
        self.locked()
            .iter()
            .find(|row| row.entry.name == server)
            .and_then(|row| row.state.live())
            .map(|live| live.listing().to_vec())
            .unwrap_or_default()
    }

    /// Every bridged tool, sorted (the registry's stable order):
    /// server tools plus the resource trio when a connected server
    /// offers resources, at the widest such server's exposure.
    pub fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, lca_protocol::DispatchError> {
        let mut specs = Vec::new();
        for server in self.locked().iter() {
            if let Some(live) = server.state.live() {
                specs.extend(live.specs().iter().cloned());
            }
        }
        let locked = self.locked();
        let exposures = Self::resource_servers(&locked)
            .iter()
            .map(|(_, live)| live.exposure())
            .collect::<Vec<_>>();
        if let Some(exposure) = crate::widest_resource_exposure(&exposures) {
            specs.extend(crate::resource_tool_specs(exposure));
        }
        specs.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(specs)
    }
}

impl Drop for McpBridge {
    /// Stopping a server closes its pipes and kills its tree (pi
    /// closes stdin, then SIGTERM, then SIGKILL; the host's
    /// `process_kill` owns that sequence).
    fn drop(&mut self) {
        // Gh #584: the teardown empties the tool set, so it takes the mutating
        // lock too (a registry that outlives the bridge re-plans to nothing).
        let mut servers = self.locked_mut();
        for server in servers.iter_mut() {
            server.shutdown();
        }
    }
}

impl lca_ext_abi::ExtensionDispatch for McpBridge {
    fn name(&self) -> &str {
        "mcp"
    }

    fn delivery(&self) -> lca_ext_abi::DeliveryMode {
        lca_ext_abi::DeliveryMode::Native
    }

    fn worlds(&self) -> Vec<lca_ext_abi::World> {
        vec![lca_ext_abi::World::ToolCatalog]
    }

    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, lca_protocol::DispatchError> {
        McpBridge::tool_specs(self)
    }

    /// Gh #584: servers land after registration, so the registry re-plans this
    /// handle whenever the row set changed. Every other handle answers the
    /// trait's `None` default.
    fn specs_version(&self) -> Option<u64> {
        Some(McpBridge::specs_version(self))
    }

    fn execute_tool<'a>(
        &'a self,
        call: &'a lca_protocol::ToolCall,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<lca_protocol::ToolResult, lca_protocol::DispatchError>,
    > {
        Box::pin(McpBridge::execute_tool(self, call))
    }

    fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, lca_protocol::DispatchError> {
        Err(lca_protocol::DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "command",
        })
    }

    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<lca_protocol::CommandEffect>, lca_protocol::DispatchError> {
        Err(lca_protocol::DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "command",
        })
    }

    // The bridge observes nothing: it contributes tools, not policy.
    fn on_pre_turn(
        &self,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<(), lca_protocol::DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_pre_tool_use<'a>(
        &'a self,
        _call: &'a lca_protocol::ToolCall,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<lca_protocol::HookAction, lca_protocol::DispatchError>,
    > {
        Box::pin(std::future::ready(Ok(lca_protocol::HookAction::Allow)))
    }

    fn on_post_tool_use<'a>(
        &'a self,
        _observation: &'a lca_protocol::PostToolObservation,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), lca_protocol::DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_post_turn_end(
        &self,
        _status: lca_protocol::TurnStatus,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<(), lca_protocol::DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_attention_required<'a>(
        &'a self,
        _reason: &'a str,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<(), lca_protocol::DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_session_close(
        &self,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<(), lca_protocol::DispatchError>> {
        Box::pin(std::future::ready(Ok(())))
    }
}

#[cfg(test)]
#[path = "native/lifecycle_tests.rs"]
mod lifecycle_tests;
