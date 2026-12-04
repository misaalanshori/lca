//! The MCP subsystem (gh #53, gh #418): external MCP servers over stdio
//! and streamable HTTP, exposed as one tool suite.
//!
//! **This is a first-class internal subsystem, not an extension**
//! (ADR-0047, superseding ADR-0045). It lives in `crates/` with the rest of
//! the agent rather than in `extensions/`, because the extension boundary was
//! fiction in three ways: `lca-cli` carried it as a hard dependency, the host
//! owned its files and its permission prompting, and its WASM twin could not
//! serve the feature set it shipped (the `tool-catalog` world exports no
//! `net`, `oauth`, or `credentials`).
//!
//! What is preserved from the extension-bridge era, deliberately:
//!
//! - The **star topology**: one long-lived child per configured server,
//!   newline-delimited JSON-RPC over its stdio, and a single hop through
//!   streamable HTTP for remote ones.
//! - **Per-spawn permission prompts**. Spawning a server asks exactly as a
//!   model-requested command does, so a declined server never starts and the
//!   denial is recorded. Per-call arguments to an already-approved server do
//!   not re-ask.
//! - The **permission layer on every call**: every invocation runs through
//!   the turn's `tool_call`/`tool_result` hooks like any other tool.
//! - The **`!command` refusal**, which keeps shell syntax out of a tool name.
//!
//! Layout: this module is the protocol core and the domain types; `config` is
//! the `mcp.json` shape plus its file loading and persistence; `manager` is the
//! session lifecycle, grant assembly, `/mcp` action dispatch, and the
//! system-prompt section; `manager_modal` is the `/mcp` modal's row projection;
//! `native` is the `ExtensionDispatch` implementation the
//! host drives; `remote` is the streamable-HTTP and OAuth path; `wire` is the
//! pure wire-protocol kit (SSE envelope, JSON-RPC selector, base64).

pub mod cli;
pub mod config;

/// The crate's error, so a caller can tell a config refusal from a missing
/// server from an auth-required state without substring-matching prose
/// (gh #556).
///
/// **The copy is the contract.** MCP failures reach `/mcp`'s detail screen and
/// `lca mcp list`, so every variant renders *exactly* the sentence the
/// `String`-returning helpers produced: the migration replaced the carrier, not
/// the words. `Result<_, String>` still exists inside the crate for the protocol
/// helpers whose refusal is a raw JSON-RPC payload (a `serde_json` message is a
/// value, not an error class), and those re-enter this type at the public
/// boundary through [`McpError::Protocol`].
///
/// Hand-written rather than `thiserror::Error` because `lca-mcp` does not
/// depend on `thiserror` and this cycle may not add a dependency
/// (`Cargo.toml` is outside the file boundary); `lca-session` and
/// `lca-permissions` do use it, so the shape is the house's, only spelled out.
#[derive(Debug)]
#[non_exhaustive]
pub enum McpError {
    /// The configuration document or a field in it is refused.
    Config(String),
    /// A named server is not configured for the active scope.
    UnknownServer(String),
    /// The server refused the call until the user signs in again.
    AuthRequired(String),
    /// The wire protocol (JSON-RPC shape, SSE envelope) refused something.
    Protocol(String),
    /// The transport (a child's stdio, an HTTP hop) failed.
    Transport(String),
    /// A filesystem operation failed.
    Io(std::io::Error),
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            McpError::Config(message)
            | McpError::AuthRequired(message)
            | McpError::Protocol(message)
            | McpError::Transport(message) => f.write_str(message),
            McpError::UnknownServer(name) => write!(f, "unknown MCP server {name:?}"),
            McpError::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for McpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            McpError::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for McpError {
    fn from(err: std::io::Error) -> Self {
        McpError::Io(err)
    }
}

impl From<String> for McpError {
    /// A refusal that arrived as prose from one of the crate's `String`-returning
    /// helpers. It is classified [`McpError::Protocol`] by default because that is
    /// the class those helpers speak (a JSON-RPC shape or an SSE envelope); a
    /// caller that knows better constructs the specific variant, and the public
    /// entry points below do exactly that for the classes they can tell apart.
    fn from(message: String) -> Self {
        McpError::Protocol(message)
    }
}

/// The crate's result alias, so `?` reaches every variant above.
///
/// Named `McpResult` rather than a bare `Result` (the issue's spelling): a
/// crate-root `Result` shadows `std`'s for every signature in this crate, so the
/// migration would have had to convert all 87 internal `Result<_, String>`
/// helpers in one commit before the crate compiled at all. Those helpers stay on
/// `String` where the refusal *is* the wire payload (see [`McpError`]); the
/// public boundary uses this alias, which is what a caller sees.
pub type McpResult<T> = std::result::Result<T, McpError>;

mod types;
pub use types::{
    HttpServerConfig, OAuthConfig, ServerConfig, StoredToken, is_transient_status,
    is_valid_server_name, merge_scopes, parse_servers, parse_www_authenticate, token_key,
};
pub mod manager;
/// The `/mcp` modal's write-model (gh #555: split from `manager` for the line
/// ceiling). Re-exported at the crate root like the manager's own types, because
/// that is the surface the host already consumes.
#[path = "manager_modal.rs"]
mod manager_modal;
mod manager_signin;
pub mod native;
pub mod oauth;
pub mod remote;
pub mod resources;
mod stdio_tail;
mod tool_call;
pub mod wire;
pub use manager::McpManager;
pub use manager_modal::{ModalServerDetail, ModalServerRow, ModalSnapshot, ModalToolRow};
pub use native::{McpBridge, ServerStateKind, ServerStatus, manifest_grants};
pub use oauth::{refresh, sign_in, via_copy};
pub use remote::TokenStore;
pub use resources::{
    LIST_RESOURCES_TOOL, LIST_TEMPLATES_TOOL, McpResource, McpResourceTemplate, READ_RESOURCE_TOOL,
    ResourceContent, contents_from_read, resource_tool_specs, resources_from_list,
    templates_from_list, widest_resource_exposure,
};

use std::collections::BTreeMap;
use std::sync::Arc;

/// pi's spelling rule: every character outside letters, digits, and
/// `_` becomes `_` (tool names and namespace segments alike).
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// pi's namespace for one server: `mcp__<server>` with `-` folded to
/// `_`. Two server names that normalize to the same namespace would share
/// one tool prefix, so `config` refuses the second at load.
pub fn mcp_namespace(server: &str) -> String {
    format!("mcp__{}", sanitize(server))
}

/// pi's `MAX_TOOL_NAME_LENGTH`.
pub const MAX_TOOL_NAME_LENGTH: usize = 64;

/// pi's tool name: `mcp__<server>__<tool>`.
pub fn tool_name(server: &str, tool: &str) -> String {
    format!("mcp__{}__{}", sanitize(server), sanitize(tool))
}

/// pi's `createMcpToolName`: `mcp__<server>__<tool>`, and when that runs
/// past [`MAX_TOOL_NAME_LENGTH`] or the caller says the name is already
/// claimed, cut it to fit and append `_<sha256(server \0 tool)[..8]>`.
///
/// The suffix is a hash of the *unmodified* pair, so it is
/// order-independent: which of two colliding tools keeps a plain name
/// never depends on the order the server listed them (pi's comment: "like
/// Codex, all tools whose names sanitize to the same name get the hash
/// suffix"). `is_taken` is how the caller reports an earlier claim;
/// `qualify_tools` passes a set membership test.
pub fn create_tool_name(server: &str, tool: &str, is_taken: impl Fn(&str) -> bool) -> String {
    let plain = tool_name(server, tool);
    if plain.len() <= MAX_TOOL_NAME_LENGTH && !is_taken(&plain) {
        return plain;
    }
    let digest = <sha2::Sha256 as sha2::Digest>::digest(format!("{server}\0{tool}").as_bytes());
    let hash: String = digest
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let keep = MAX_TOOL_NAME_LENGTH - hash.len() - 1;
    format!("{}_{hash}", &plain[..plain.len().min(keep)])
}

/// One tool the server listed, before namespacing.
#[derive(Debug, Clone)]
pub struct ServerTool {
    /// The name as the server listed it.
    pub name: String,
    /// The namespaced name the model calls.
    pub qualified: String,
    /// What the model sees.
    pub description: String,
    /// The arguments schema.
    pub parameters: serde_json::Value,
    /// The server's annotations (model-visible, never deciding).
    pub annotations: lca_protocol::ToolAnnotations,
}

/// Qualify one server's tools: pi names, per-tool exposure from the
/// server default plus its `toolExposure` rules, one namespace per
/// server. `hidden` tools are excluded (registered but unreachable). A
/// sanitized collision or an overlong name takes pi's `_<hash8>` suffix
/// (gh #418 Phase C#C2), so both tools stay callable.
pub fn qualify_tools(
    server: &str,
    tools: Vec<ServerTool>,
    default: config::McpExposure,
    rules: &[(String, config::McpExposure)],
) -> Result<Vec<lca_protocol::ToolSpec>, String> {
    Ok(qualified_pairs(server, tools, default, rules)?
        .into_iter()
        .map(|(_, spec)| spec)
        .collect())
}

/// [`qualify_tools`], keeping each spec paired with the **server's own**
/// spelling of the tool.
///
/// The pair is what a caller building call routing needs: the model calls
/// the assigned name (possibly `_<hash8>`-suffixed), and `tools/call` must
/// send the server the name it listed (gh #418 Phase C#C2).
///
/// `hidden` tools are **excluded**: they register nothing and are not callable.
/// [`assigned_pairs`] is the unfiltered view, kept for the surfaces that answer
/// "what did this server list" rather than "what can the model reach" (gh #586).
pub fn qualified_pairs(
    server: &str,
    tools: Vec<ServerTool>,
    default: config::McpExposure,
    rules: &[(String, config::McpExposure)],
) -> Result<Vec<(String, lca_protocol::ToolSpec)>, String> {
    Ok(assigned_pairs(server, tools, default, rules)?
        .into_iter()
        .filter(|(_, spec)| spec.exposure != lca_protocol::ToolExposure::Hidden)
        .collect())
}

/// Every tool the server listed, with the name it was assigned and the
/// exposure it actually has - `hidden` included (gh #586).
///
/// One planner, two views: [`qualified_pairs`] is this result minus the hidden
/// tools, so a `toolExposure` rule, a sanitized collision and the `_<hash8>`
/// suffix all resolve identically whichever surface asks. The distinction
/// matters because "the server listed 3 tools" and "the model can reach 2" are
/// different questions, and reporting one as the other made a `hidden` server
/// read as `connected, 0 tools`.
pub fn assigned_pairs(
    server: &str,
    tools: Vec<ServerTool>,
    default: config::McpExposure,
    rules: &[(String, config::McpExposure)],
) -> Result<Vec<(String, lca_protocol::ToolSpec)>, String> {
    // gh #418 Phase C#C2: two passes, because whether a name needs the
    // hash suffix depends on the whole set. Pass one counts the plain
    // names so a duplicated one makes *every* claimant suffixed (pi's
    // order-independent rule); pass two assigns.
    let mut plain_counts: BTreeMap<String, usize> = BTreeMap::new();
    for tool in &tools {
        *plain_counts
            .entry(tool_name(server, &tool.name))
            .or_default() += 1;
    }
    let mut taken: BTreeMap<String, String> = BTreeMap::new();
    let mut names: Vec<String> = Vec::with_capacity(tools.len());
    for tool in &tools {
        let duplicated = plain_counts
            .get(&tool_name(server, &tool.name))
            .is_some_and(|count| *count > 1);
        let name = create_tool_name(server, &tool.name, |candidate| {
            duplicated || taken.contains_key(candidate)
        });
        taken.insert(name.clone(), tool.name.clone());
        names.push(name);
    }
    let mut specs: Vec<(String, lca_protocol::ToolSpec)> = Vec::with_capacity(tools.len());
    for (tool, name) in tools.into_iter().zip(names) {
        let exposure = config::exposure_for(default, rules, &tool.name);
        let spec = lca_protocol::ToolSpec {
            name: name.clone(),
            description: tool.description,
            parameters: tool.parameters,
            output_schema: None,
            exposure: exposure.as_tool_exposure(),
            namespace: Some(lca_protocol::ToolNamespace {
                name: mcp_namespace(server),
                description: format!("Tools from MCP server `{server}`."),
                instructions: None,
            }),
            annotations: Some(tool.annotations),
            extras: BTreeMap::new(),
        };
        specs.push((tool.name, spec));
    }
    specs.sort_by(|a, b| a.1.name.cmp(&b.1.name));
    Ok(specs)
}

/// What a `tools/call` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    /// The server set `isError`.
    pub error: bool,
    /// The concatenated text items.
    pub text: String,
}

/// The byte pipe both adapters speak: blocking writes, blocking reads
/// of whatever is available (`None` at EOF).
pub trait Stdio: Send + Sync {
    /// Write every byte (flush included).
    fn write_all(&self, bytes: &[u8]) -> Result<(), String>;
    /// Read up to `max` bytes; `None` at EOF.
    fn read_some(&self, max: usize) -> Result<Option<Vec<u8>>, String>;
}

/// Read one `\n`-terminated line, accumulating into `buf`. Bounded: a
/// server that never terminates a line refuses the call instead of
/// hanging the turn.
pub fn read_line(io: &dyn Stdio, buf: &mut Vec<u8>) -> Result<String, String> {
    loop {
        if let Some(end) = buf.iter().position(|byte| *byte == b'\n') {
            let line = buf.drain(..=end).collect::<Vec<u8>>();
            return String::from_utf8(line)
                .map_err(|_| "MCP server answered non-UTF-8".to_string());
        }
        if buf.len() > 1024 * 1024 {
            return Err("MCP server answered over 1 MiB without a newline".to_string());
        }
        match io.read_some(64 * 1024) {
            Ok(Some(chunk)) => buf.extend_from_slice(&chunk),
            Ok(None) => return Err("MCP server closed its stdout".to_string()),
            Err(err) => return Err(err),
        }
    }
}

/// The default time one request may wait for its reply. The HTTP side's
/// `HttpServerConfig::timeout()` default is the same number, so a slow server
/// fails at the same moment on either transport.
pub const DEFAULT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// What the reader thread and the requesters share: the replies somebody is
/// waiting for, and the stream's terminal error once it has stopped (gh #632).
///
/// **One lock, no lock across I/O.** A requester inserts its sender and writes
/// its line under `send` (below), then waits on its own receiver with no lock
/// held. The reader takes a sender out and answers it. A waiter that gave up
/// removes its own entry, so a late reply finds nobody - which is what makes a
/// timed-out or cancelled call cost nothing but itself.
#[derive(Default)]
struct Waiting {
    replies: BTreeMap<u64, std::sync::mpsc::Sender<crate::wire::Reply>>,
    /// `Some` once the reader stopped: a request that arrives afterwards fails
    /// at once instead of waiting out its timeout for a reply nobody will read.
    terminal: Option<String>,
}

impl Waiting {
    /// The terminal error, when the stream is already gone.
    fn terminal(&self) -> Option<String> {
        self.terminal.clone()
    }

    /// Stop the stream: every waiter's sender is dropped, so each one wakes
    /// with `Disconnected` and reads this text.
    fn fail(&mut self, error: String) {
        if self.terminal.is_none() {
            self.terminal = Some(error);
        }
        self.replies.clear();
    }
}

/// Lock the shared table, recovering a poisoned guard (a panicking waiter must
/// not make every later call a different kind of failure).
fn lock_waiting(
    waiting: &std::sync::Mutex<Waiting>,
) -> std::sync::MutexGuard<'_, Waiting> {
    waiting
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The reader thread: one thread per stdio server, owning the read side for the
/// session's whole life (gh #632).
///
/// It routes by id and nothing else. A notification belongs to nobody and is
/// dropped; a reply with an id nobody awaits is a stray (the answer to a call
/// that timed out) and is dropped; a reply with our id goes to *that* waiter.
/// A server's banner line on stdout is not JSON-RPC, so it is skipped rather
/// than failing the stream; a stream that cannot be framed (>1 MiB without a
/// newline, or a read error) fails every waiter and stops.
fn spawn_reader<T: Stdio + 'static>(io: Arc<T>, waiting: Arc<std::sync::Mutex<Waiting>>) {
    let shared = Arc::clone(&waiting);
    let spawned = std::thread::Builder::new()
        .name("mcp-stdio-reader".to_string())
        .spawn(move || {
            let mut buf = Vec::new();
            loop {
                let line = match read_line(&*io, &mut buf) {
                    Ok(line) => line,
                    Err(error) => {
                        lock_waiting(&shared).fail(error);
                        return;
                    }
                };
                let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                match crate::wire::dispatch(&message) {
                    crate::wire::Dispatch::Notification | crate::wire::Dispatch::Foreign => {}
                    crate::wire::Dispatch::Answer(id, reply) => {
                        // `None` is the stray answer to a call that already
                        // gave up: dropping it is the whole point of the table.
                        if let Some(sender) = lock_waiting(&shared).replies.remove(&id) {
                            let _ = sender.send(reply);
                        }
                    }
                    crate::wire::Dispatch::UnattributedError(error) => {
                        // A null-id error names no request. With exactly one
                        // request in flight it can only belong to that one, so
                        // the server's diagnosis reaches it (gh #336); with more
                        // than one, guessing would be the wrong-answer bug this
                        // slice exists to remove, so it is dropped.
                        let sole = {
                            let table = lock_waiting(&shared);
                            if table.replies.len() == 1 {
                                table.replies.keys().next().copied()
                            } else {
                                None
                            }
                        };
                        if let Some(id) = sole
                            && let Some(sender) = lock_waiting(&shared).replies.remove(&id)
                        {
                            let _ = sender.send(crate::wire::Reply::Error(error));
                        }
                    }
                }
            }
        });
    if spawned.is_err() {
        // No reader means no reply can ever arrive: the session is born dead,
        // and every request says why instead of waiting out its timeout.
        lock_waiting(&waiting).fail(
            "cannot start the MCP reader thread; the server cannot be used".to_string(),
        );
    }
}

/// The live side of one spawned server: `initialize`, the
/// `notifications/initialized` handshake, `tools/list`, `tools/call`.
///
/// Shared through an `Arc` and called from any thread: the pipe write is
/// serialized, the reply is awaited without a lock, and the ids are minted
/// atomically. There is no `&mut` method on purpose - a `&mut` session is a
/// session only one caller can hold, which is the shape that wedged it.
pub struct Session<T: Stdio> {
    io: Arc<T>,
    waiting: Arc<std::sync::Mutex<Waiting>>,
    /// Shared, not copied: two handles on one session must mint distinct ids
    /// (a copied counter would hand the same id to two waiters, which is the
    /// wrong-answer bug this table exists to remove).
    next_id: Arc<std::sync::atomic::AtomicU64>,
    /// Serializes "register this id, then write its line" against every other
    /// request, so a reply cannot be read for an id that is not yet in the
    /// table. It covers a pipe write (bounded by the pipe buffer), never a
    /// read.
    send: Arc<std::sync::Mutex<()>>,
    /// How long one request may wait for its reply.
    timeout: std::time::Duration,
}

/// A second handle on the same session: same pipe, same pending table, same id
/// counter. Not derived, because `T` itself is shared and need not be `Clone`
/// (the transport is behind its own `Arc`).
impl<T: Stdio> Clone for Session<T> {
    fn clone(&self) -> Session<T> {
        Session {
            io: Arc::clone(&self.io),
            waiting: Arc::clone(&self.waiting),
            next_id: Arc::clone(&self.next_id),
            send: Arc::clone(&self.send),
            timeout: self.timeout,
        }
    }
}

impl<T: Stdio + 'static> Session<T> {
    /// Wrap a spawned server's pipe and start its reader.
    pub fn new(io: T) -> Session<T> {
        Session::with_timeout(io, DEFAULT_REQUEST_TIMEOUT)
    }

    /// Same, with an explicit per-request wait (tests use a short one; the
    /// default is [`DEFAULT_REQUEST_TIMEOUT`]).
    pub fn with_timeout(io: T, timeout: std::time::Duration) -> Session<T> {
        let io = Arc::new(io);
        let waiting = Arc::new(std::sync::Mutex::new(Waiting::default()));
        spawn_reader(Arc::clone(&io), Arc::clone(&waiting));
        Session {
            io,
            waiting,
            next_id: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            send: Arc::new(std::sync::Mutex::new(())),
            timeout,
        }
    }

    /// Write one framed message, with the id registered first so its reply is
    /// never read before somebody can receive it.
    fn send_line(&self, id: Option<u64>, line: &str) -> Result<(), String> {
        let _gate = self
            .send
            .lock()
            .map_err(|_| "MCP session write lock is poisoned".to_string())?;
        {
            let table = lock_waiting(&self.waiting);
            if let Some(error) = table.terminal() {
                return Err(error);
            }
        }
        if let Err(error) = self.io.write_all(line.as_bytes()) {
            // The request never fully left, and the stream is not trustworthy
            // afterwards: fail this id and stop the session rather than let the
            // next caller wait 60 s for a reply to a half-written line.
            let mut table = lock_waiting(&self.waiting);
            if let Some(id) = id {
                table.replies.remove(&id);
            }
            table.fail(error.clone());
            return Err(error);
        }
        Ok(())
    }

    /// One JSON-RPC request: mint an id, register, write, wait for *that* id's
    /// reply. No lock is held while waiting.
    fn request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<crate::wire::Reply, String> {
        let id = self.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let request = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut line = serde_json::to_string(&request)
            .map_err(|err| format!("cannot encode MCP request: {err}"))?;
        line.push('\n');
        let (sender, receiver) = std::sync::mpsc::channel();
        {
            let _gate = self
                .send
                .lock()
                .map_err(|_| "MCP session write lock is poisoned".to_string())?;
            {
                let mut table = lock_waiting(&self.waiting);
                if let Some(error) = table.terminal() {
                    return Err(error);
                }
                table.replies.insert(id, sender);
            }
            if let Err(error) = self.io.write_all(line.as_bytes()) {
                let mut table = lock_waiting(&self.waiting);
                table.replies.remove(&id);
                table.fail(error.clone());
                return Err(error);
            }
        }
        match receiver.recv_timeout(self.timeout) {
            Ok(reply) => Ok(reply),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // Give up only this call: the late reply will find no waiter,
                // and the session is as usable as it was before it.
                lock_waiting(&self.waiting).replies.remove(&id);
                Err(format!(
                    "MCP {method} timed out after {:?} (id {id})",
                    self.timeout
                ))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(lock_waiting(&self.waiting)
                .terminal()
                .unwrap_or_else(|| crate::wire::EOF_WITHOUT_REPLY.to_string())),
        }
    }

    /// One request whose answer is the `result` member.
    fn rpc(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        match self.request(method, params)? {
            crate::wire::Reply::Result(result) => Ok(result),
            crate::wire::Reply::Error(error) => Err(error),
        }
    }

    /// Send a notification (no id, no answer expected).
    fn notify(&self, method: &str) -> Result<(), String> {
        let line = format!(
            "{}\n",
            serde_json::json!({"jsonrpc": "2.0", "method": method})
        );
        self.send_line(None, &line)
    }

    /// The MCP opening handshake: `initialize`, then the client must
    /// send `notifications/initialized` before any other call.
    /// Returns whether the server offers resources.
    pub fn initialize(&self) -> Result<bool, String> {
        let result = self.rpc(
            "initialize",
            serde_json::json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "lca", "version": "0.6.0"},
            }),
        )?;
        if result.get("protocolVersion").is_none() {
            return Err("MCP server omitted its protocol version".to_string());
        }
        let offers = result
            .get("capabilities")
            .and_then(|capabilities| capabilities.get("resources"))
            .is_some();
        self.notify("notifications/initialized")?;
        Ok(offers)
    }

    /// List one page of resources plus the next cursor.
    pub fn resource_list(
        &self,
        cursor: Option<&str>,
    ) -> Result<(Vec<McpResource>, Option<String>), String> {
        let mut params = serde_json::json!({});
        if let Some(cursor) = cursor {
            params["cursor"] = cursor.into();
        }
        let result = self.rpc("resources/list", params)?;
        Ok(resources_from_list(&result))
    }

    /// List the URI templates (an unimplemented method reads as no
    /// templates, never an error).
    pub fn resource_templates(&self) -> Result<Vec<McpResourceTemplate>, String> {
        // gh #291: a JSON-RPC error for our id means the method is
        // unimplemented, which reads as "no templates", while a transport
        // failure (bad JSON, EOF, a timeout) propagates - a corrupt stream must
        // never masquerade as an empty listing.
        match self.request("resources/templates/list", serde_json::json!({}))? {
            crate::wire::Reply::Result(result) => Ok(templates_from_list(&result)),
            crate::wire::Reply::Error(_) => Ok(Vec::new()),
        }
    }

    /// Read one resource by URI.
    pub fn resource_read(&self, uri: &str) -> Result<Vec<ResourceContent>, String> {
        let result = self.rpc("resources/read", serde_json::json!({"uri": uri}))?;
        contents_from_read(&result)
    }

    /// List the server's tools, qualified for `server`.
    pub fn tools(&self, server: &str) -> Result<Vec<ServerTool>, String> {
        let result = self.rpc("tools/list", serde_json::json!({}))?;
        tools_from_list(server, &result)
    }
}

impl<T: Stdio + 'static> Session<T> {
    /// Call one server tool by its server-side name (split impl: the
    /// listing mapper above is shared with the HTTP transport).
    pub fn call(
        &self,
        name: &str,
        arguments: &serde_json::Value,
    ) -> Result<ToolOutcome, String> {
        let result = self.rpc(
            "tools/call",
            serde_json::json!({"name": name, "arguments": arguments}),
        )?;
        Ok(outcome_from_result(&result))
    }
}

/// Map one `tools/list` result to qualified tools (both transports share
/// this, so stdio and HTTP name tools identically).
pub fn tools_from_list(
    server: &str,
    result: &serde_json::Value,
) -> Result<Vec<ServerTool>, String> {
    let empty = Vec::new();
    let listed = result
        .get("tools")
        .and_then(|tools| tools.as_array())
        .unwrap_or(&empty);
    let mut tools = Vec::with_capacity(listed.len());
    for entry in listed {
        let name = entry
            .get("name")
            .and_then(|name| name.as_str())
            .ok_or_else(|| "MCP server listed an unnamed tool".to_string())?;
        let annotations = entry.get("annotations");
        tools.push(ServerTool {
            qualified: tool_name(server, name),
            name: name.to_string(),
            description: entry
                .get("description")
                .and_then(|d| d.as_str())
                .unwrap_or_default()
                .to_string(),
            parameters: entry
                .get("inputSchema")
                .cloned()
                .unwrap_or(serde_json::json!({"type": "object"})),
            annotations: lca_protocol::ToolAnnotations {
                read_only_hint: annotations
                    .and_then(|a| a.get("readOnlyHint"))
                    .and_then(|hint| hint.as_bool()),
                destructive_hint: annotations
                    .and_then(|a| a.get("destructiveHint"))
                    .and_then(|hint| hint.as_bool()),
                idempotent_hint: annotations
                    .and_then(|a| a.get("idempotentHint"))
                    .and_then(|hint| hint.as_bool()),
                open_world_hint: annotations
                    .and_then(|a| a.get("openWorldHint"))
                    .and_then(|hint| hint.as_bool()),
            },
        });
    }
    Ok(tools)
}

/// Map one `tools/call` result to text (both transports share this).
pub fn outcome_from_result(result: &serde_json::Value) -> ToolOutcome {
    let empty: Vec<serde_json::Value> = Vec::new();
    let content = result
        .get("content")
        .and_then(|content| content.as_array())
        .unwrap_or(&empty);
    let mut text = String::new();
    for item in content {
        let is_text = item.get("type").and_then(|kind| kind.as_str()) == Some("text");
        if let Some(part) = is_text
            .then(|| item.get("text"))
            .flatten()
            .and_then(|part| part.as_str())
        {
            text.push_str(part);
        } else {
            text.push_str("[non-text content omitted]");
        }
    }
    ToolOutcome {
        error: result
            .get("isError")
            .and_then(|flag| flag.as_bool())
            .unwrap_or(false),
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #53 - the name rule and the server-name rule hold at
    // the unit level (the bridge test pins them through a live server).
    #[test]
    fn names_follow_pi() {
        assert_eq!(tool_name("echo", "echo"), "mcp__echo__echo");
        assert!(is_valid_server_name("my-server_2"));
        assert!(!is_valid_server_name("has space"));
        assert!(!is_valid_server_name(""));
        assert!(parse_servers(r#"[{"name":"bad name","command":"x"}]"#).is_err());
    }

    // Verifies: gh #53 - the phase-2 envelope shapes hold at the unit
    // level (the remote tests pin them through the mock).
    #[test]
    fn config_shapes_hold() {
        assert!(is_transient_status(503));
        assert!(is_transient_status(429));
        assert!(!is_transient_status(501));
        assert!(!is_transient_status(400));
        assert_eq!(
            merge_scopes(&[Some("base"), Some("extra base"), None]),
            Some("base extra".to_string())
        );
        let challenge = parse_www_authenticate(
            r#"Bearer resource_metadata="https://x.invalid/m", scope="extra""#,
        );
        assert_eq!(challenge.get("scope").map(String::as_str), Some("extra"));
        let server = HttpServerConfig {
            name: "r".to_string(),
            url: "http://127.0.0.1:1/mcp".to_string(),
            headers: [("Authorization".to_string(), "Bearer x".to_string())]
                .into_iter()
                .collect(),
            timeout_secs: 0,
            oauth: None,
        };
        assert!(server.has_static_auth());
        assert_eq!(server.timeout(), std::time::Duration::from_secs(60));
    }

    // Verifies: gh #290 - RFC 7235 auth-param names are case-insensitive, so a
    // server sending `Resource_Metadata` is within the grammar. Normalising at
    // the parser is what lets every reader ask for the canonical spelling
    // without each one re-deciding how to compare; before this, a challenge
    // spelled that way lost the pointer and the RFC 9728 branch stayed dead for
    // a server that was merely exercising its freedom.
    #[test]
    fn a_challenge_member_is_matched_regardless_of_case() {
        let challenge = parse_www_authenticate(
            r#"Bearer Resource_Metadata="https://x.invalid/m", SCOPE="extra""#,
        );
        assert_eq!(
            challenge.get("resource_metadata").map(String::as_str),
            Some("https://x.invalid/m"),
            "the canonical spelling reaches the reader: {challenge:?}"
        );
        assert_eq!(challenge.get("scope").map(String::as_str), Some("extra"));
        assert!(
            !challenge
                .keys()
                .any(|key| key.chars().any(char::is_uppercase)),
            "no member keeps its original case: {challenge:?}"
        );
    }

    // Verifies: gh #418 Phase C#C2 - pi's `createMcpToolName` shape: a
    // name that sanitizes to the same string as another, or that runs past
    // 64 characters, gets the deterministic 8-char `_<sha256(server\0tool)>`
    // suffix, and **both** colliding tools stay callable under distinct
    // registered names. The suffix is order-independent (pi's comment: which
    // one keeps the plain name must not depend on the listing order).
    #[test]
    fn colliding_and_overlong_tool_names_get_a_deterministic_suffix() {
        let tool = |name: &str| ServerTool {
            name: name.to_string(),
            qualified: tool_name("s", name),
            description: String::new(),
            parameters: serde_json::json!({}),
            annotations: lca_protocol::ToolAnnotations::default(),
        };
        let collision = |order: [&str; 2]| {
            let listed: Vec<ServerTool> = order.into_iter().map(tool).collect();
            let specs = qualify_tools("s", listed, crate::config::McpExposure::Direct, &[])
                .expect("both stay callable");
            let mut names: Vec<String> = specs.into_iter().map(|spec| spec.name).collect();
            names.sort();
            names
        };
        // `do.thing` and `do_thing` both sanitize to `mcp__s__do_thing`.
        let forwards = collision(["do.thing", "do_thing"]);
        let backwards = collision(["do_thing", "do.thing"]);
        assert_eq!(forwards.len(), 2, "both tools stay callable: {forwards:?}");
        assert_eq!(forwards, backwards, "the suffix is order-independent");
        assert_ne!(forwards[0], forwards[1]);
        for name in &forwards {
            assert!(name.starts_with("mcp__s__do_thing"), "{name}");
            let suffix = name.strip_prefix("mcp__s__do_thing_").expect("suffixed");
            assert_eq!(suffix.len(), 8, "8-char hash suffix: {name}");
            assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
        }

        // Over 64 characters gets the same treatment, cut to fit the cap.
        let specs = qualify_tools(
            "s",
            vec![
                tool(&"x".repeat(100)),
                tool(&format!("{}y", "x".repeat(100))),
            ],
            crate::config::McpExposure::Direct,
            &[],
        )
        .expect("overlong names stay callable");
        let names: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(names.len(), 2);
        for name in &names {
            assert!(
                name.len() <= 64,
                "tool names cap at 64: {name} ({} bytes)",
                name.len()
            );
            assert!(name.starts_with("mcp__s__x"), "{name}");
        }
        assert_ne!(names[0], names[1], "two overlong names stay distinct");

        // A name that needs neither is untouched.
        let plain = qualify_tools(
            "s",
            vec![tool("echo")],
            crate::config::McpExposure::Direct,
            &[],
        )
        .expect("plain");
        assert_eq!(plain[0].name, "mcp__s__echo");
    }

    // Verifies: gh #418 Phase C#C2 - the routing map keys by the *assigned*
    // name and carries the server's own spelling, so a suffixed tool still
    // calls the right server tool. This is the "both stay callable" half of
    // pi's rule (the naming half is the row above).
    #[test]
    fn a_suffixed_tool_still_routes_to_the_server_spelling() {
        let tool = |name: &str| ServerTool {
            name: name.to_string(),
            qualified: tool_name("s", name),
            description: String::new(),
            parameters: serde_json::json!({}),
            annotations: lca_protocol::ToolAnnotations::default(),
        };
        let pairs = qualified_pairs(
            "s",
            vec![tool("do.thing"), tool("do_thing"), tool("echo")],
            crate::config::McpExposure::Direct,
            &[],
        )
        .expect("both callable");
        let routing: BTreeMap<String, String> = pairs
            .iter()
            .map(|(original, spec)| (spec.name.clone(), original.clone()))
            .collect();
        assert_eq!(routing.len(), 3);
        assert_eq!(routing.get("mcp__s__echo"), Some(&"echo".to_string()));
        let originals: Vec<&String> = routing.values().collect();
        assert!(
            originals.contains(&&"do.thing".to_string())
                && originals.contains(&&"do_thing".to_string()),
            "each suffixed name routes to a distinct server spelling: {routing:?}"
        );
        for name in routing
            .keys()
            .filter(|name| name.starts_with("mcp__s__do_thing"))
        {
            assert_ne!(name, "mcp__s__do_thing", "the plain form was claimed twice");
        }
    }

    // Verifies: gh #418 Phase C#C2 - two server names that collide under the
    // `-` -> `_` namespace normalization are refused at config load with a
    // message naming both, because they would share one `mcp__` namespace.
    #[test]
    fn colliding_server_names_are_refused_naming_both() {
        let parsed = crate::config::parse_mcp_json(
            r#"{"mcpServers": {
                "my-server": {"command": "true"},
                "my_server": {"command": "true"},
                "my_server_2": {"command": "true"}
            }}"#,
            crate::config::ServerSource::User,
        );
        let refused: Vec<&String> = parsed
            .warnings
            .iter()
            .filter(|warning| warning.contains("conflicts with"))
            .collect();
        assert_eq!(refused.len(), 1, "{:?}", parsed.warnings);
        let warning = refused[0];
        assert!(
            warning.contains("my-server") && warning.contains("my_server"),
            "the warning names both entries: {warning}"
        );
        // The distinct one still loads: a collision skips only the loser.
        assert!(
            parsed.servers.iter().any(|s| s.name == "my_server_2"),
            "{:?}",
            parsed.servers.iter().map(|s| &s.name).collect::<Vec<_>>()
        );
    }
}

#[cfg(test)]
mod stdio_session_tests {
    //! gh #291 + gh #632: the stdio session's id rule, its pending table, and
    //! the wedge a timed-out call used to cause.
    //!
    //! MCP servers interleave notifications with replies, answer out of order,
    //! and sometimes never answer at all. The session used to hold one lock
    //! across the write *and* the read, so a call that never got its reply left
    //! the lock held by an abandoned thread and every later call waited 60 s for
    //! a turn that had already ended. These rows drive the real [`Session`] over
    //! a transport the row controls: it blocks reads until the row supplies a
    //! chunk, so "two requests in flight" and "a reply arrives while nobody is
    //! waiting" are both reachable without a wall-clock guess.

    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    /// A [`Stdio`] the row drives: reads block until it queues a chunk,
    /// writes are recorded, and `close` is EOF.
    #[derive(Default)]
    struct DrivenIo {
        written: Mutex<Vec<String>>,
        to_read: Mutex<std::collections::VecDeque<Vec<u8>>>,
        wake: Condvar,
        closed: AtomicBool,
    }

    impl DrivenIo {
        fn queue(&self, line: &str) {
            let mut chunks = self.to_read.lock().expect("queue");
            let mut bytes = line.as_bytes().to_vec();
            bytes.push(b'\n');
            chunks.push_back(bytes);
            drop(chunks);
            self.wake.notify_all();
        }

        /// Queue a chunk exactly as given (a split frame, or an over-long line).
        fn queue_raw(&self, bytes: &[u8]) {
            let mut chunks = self.to_read.lock().expect("queue");
            chunks.push_back(bytes.to_vec());
            drop(chunks);
            self.wake.notify_all();
        }

        fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
            self.wake.notify_all();
        }

        fn written(&self) -> Vec<String> {
            self.written.lock().expect("written").clone()
        }

        /// Wait until `count` lines have been written (the row's handshake with
        /// the session's own threads).
        fn wait_written(&self, count: usize, what: &str) -> Vec<String> {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let written = self.written();
                if written.len() >= count {
                    return written;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{what}: only {} line(s) written: {written:?}",
                    written.len()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    impl Stdio for DrivenIo {
        fn write_all(&self, bytes: &[u8]) -> Result<(), String> {
            self.written
                .lock()
                .expect("written")
                .push(String::from_utf8_lossy(bytes).into_owned());
            Ok(())
        }

        fn read_some(&self, _max: usize) -> Result<Option<Vec<u8>>, String> {
            let mut chunks = self.to_read.lock().expect("queue");
            loop {
                if let Some(chunk) = chunks.pop_front() {
                    return Ok(Some(chunk));
                }
                if self.closed.load(Ordering::SeqCst) {
                    return Ok(None);
                }
                chunks = self.wake.wait(chunks).expect("queue");
            }
        }
    }

    fn reply(id: u64, result: serde_json::Value) -> String {
        serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
    }

    fn notification(method: &str) -> String {
        // Notifications carry `method` and NO `id`: that is the shape
        // the reader must discard.
        serde_json::json!({"jsonrpc": "2.0", "method": method}).to_string()
    }

    /// The id a written request carried, found by the method it names. A row
    /// answers what the session actually sent, which is what a server does.
    fn id_of(written: &[String], method: &str) -> u64 {
        written
            .iter()
            .find(|line| line.contains(method))
            .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .and_then(|request| request.get("id").and_then(|id| id.as_u64()))
            .unwrap_or_else(|| panic!("no {method} request in {written:?}"))
    }

    /// A session over a driven transport, with a short wait so a never-answered
    /// row costs its budget and not 60 s.
    fn session() -> (Arc<DrivenIo>, Session<DrivenProxy>) {
        let io = Arc::new(DrivenIo::default());
        let session = Session::with_timeout(DrivenProxy(io.clone()), Duration::from_millis(300));
        (io, session)
    }

    /// `Session<T>` needs a `T`, and the row needs the same `Arc` back: this is
    /// the handle both share.
    struct DrivenProxy(Arc<DrivenIo>);

    impl Stdio for DrivenProxy {
        fn write_all(&self, bytes: &[u8]) -> Result<(), String> {
            self.0.write_all(bytes)
        }
        fn read_some(&self, max: usize) -> Result<Option<Vec<u8>>, String> {
            self.0.read_some(max)
        }
    }

    // Verifies: gh #291 - a notification arriving before the reply is
    // discarded and the reply still answers the call.
    #[test]
    fn a_notification_before_the_reply_is_skipped() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the request reached the pipe");
        io.queue(&notification("notifications/message"));
        io.queue(&reply(id_of(&written, "tools/call"), serde_json::json!({"ok": true})));
        let answer = caller.join().expect("caller").expect("the reply is found past the notification");
        assert_eq!(answer, serde_json::json!({"ok": true}));
    }

    // Verifies: gh #291 - several kinds of notification, interleaved with the
    // reply, are all discarded.
    #[test]
    fn every_notification_kind_is_skipped() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/list", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the request reached the pipe");
        io.queue(&notification("notifications/message"));
        io.queue(&notification("notifications/progress"));
        io.queue(&notification("notifications/tools/list_changed"));
        io.queue(&reply(id_of(&written, "tools/list"), serde_json::json!({"tools": []})));
        let answer = caller.join().expect("caller").expect("every notification is skipped");
        assert_eq!(answer, serde_json::json!({"tools": []}));
    }

    // Verifies: gh #632's first row - a notification arriving while a request is
    // outstanding is dispatched (dropped) without disturbing the wait, and the
    // reply still lands. This is the old wedge's *ordinary* case, pinned on the
    // path that used to hold the lock.
    #[test]
    fn a_notification_during_a_request_does_not_wedge_the_session() {
        let (io, session) = session();
        let caller = std::thread::spawn(move || session.rpc("tools/call", serde_json::json!({})));
        io.wait_written(1, "the request reached the pipe");
        io.queue(&notification("notifications/progress"));
        io.queue(&reply(1, serde_json::json!({"served": "first"})));
        let answer = caller.join().expect("caller").expect("answered");
        assert_eq!(answer, serde_json::json!({"served": "first"}));
    }

    // Verifies: gh #632 - a request that is never answered times out, and the
    // session is still usable afterwards: the timed-out entry is removed, so the
    // late reply finds nobody and the next request gets its own answer. This is
    // the wedge's real cost, not the timeout itself.
    #[test]
    fn a_request_that_is_never_answered_times_out_without_poisoning_the_session() {
        let (io, session) = session();
        let error = session
            .rpc("tools/call", serde_json::json!({}))
            .expect_err("nobody answers");
        assert!(error.contains("timed out"), "{error}");
        assert!(error.contains("tools/call"), "the method is named: {error}");
        assert!(error.contains("id 1"), "the id is named: {error}");

        // The answer to the abandoned call arrives late: it must be dropped, not
        // handed to the next caller.
        io.queue(&reply(1, serde_json::json!({"stale": true})));
        let second = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/list", serde_json::json!({}))
        });
        let written = io.wait_written(2, "the second request reached the pipe");
        io.queue(&reply(
            id_of(&written, "tools/list"),
            serde_json::json!({"stale": false}),
        ));
        let answer = second.join().expect("caller").expect("second answers");
        assert_eq!(
            answer,
            serde_json::json!({"stale": false}),
            "the second call must not read the first call's late answer"
        );
    }

    // Verifies: gh #632 - replies are matched by id only: two requests in flight
    // with their answers delivered in the opposite order each receive their own
    // payload. The pre-fix single-slot handoff handed out whatever arrived.
    #[test]
    fn a_reply_is_matched_to_its_own_id() {
        let (io, session) = session();
        let first = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/first", serde_json::json!({}))
        });
        let second = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/second", serde_json::json!({}))
        });
        let written = io.wait_written(2, "both requests reached the pipe");
        // Backwards on purpose: the later request's id is answered first.
        let mut ids = [
            (id_of(&written, "tools/first"), "first"),
            (id_of(&written, "tools/second"), "second"),
        ];
        ids.sort_by_key(|(id, _)| std::cmp::Reverse(*id));
        for (id, which) in ids {
            io.queue(&reply(id, serde_json::json!({"which": which})));
        }
        assert_eq!(
            first.join().expect("first").expect("first answers"),
            serde_json::json!({"which": "first"})
        );
        assert_eq!(
            second.join().expect("second").expect("second answers"),
            serde_json::json!({"which": "second"})
        );
    }

    // Verifies: gh #632 - a reply with an id nobody awaits is a stray, dropped
    // and not delivered to whatever happens to be waiting; the session stays
    // usable. Servers do send these (a cancelled request's answer).
    #[test]
    fn an_unknown_reply_id_is_dropped_not_delivered() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the request reached the pipe");
        io.queue(&reply(999, serde_json::json!({"stray": true})));
        io.queue(&reply(
            id_of(&written, "tools/call"),
            serde_json::json!({"ours": true}),
        ));
        let answer = caller.join().expect("caller").expect("our reply lands");
        assert_eq!(
            answer,
            serde_json::json!({"ours": true}),
            "the stray reply was thrown away"
        );
    }

    // Verifies: gh #632 - a line that is not JSON-RPC at all (a server printing a
    // banner on stdout) is skipped, not treated as corruption of the stream.
    #[test]
    fn a_banner_line_on_stdout_is_ignored() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the request reached the pipe");
        io.queue("mcp-echo-server v1.2.3 starting");
        io.queue(&reply(id_of(&written, "tools/call"), serde_json::json!({"ok": true})));
        let answer = caller.join().expect("caller").expect("the banner is not the stream's death");
        assert_eq!(answer, serde_json::json!({"ok": true}));
    }

    // Verifies: gh #291 - an error for OUR id is the server's answer and keeps
    // today's error shape.
    #[test]
    fn an_error_for_our_id_returns_the_error_payload() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the request reached the pipe");
        let id = id_of(&written, "tools/call");
        io.queue(&notification("notifications/message"));
        io.queue(
            &serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "unknown method"},
            })
            .to_string(),
        );
        let error = caller.join().expect("caller").expect_err("the error is the answer");
        assert!(error.contains("unknown method"), "{error}");
    }

    // Verifies: gh #291 - notification-only traffic never reports success: the
    // stream closes, every waiter is woken with the terminal error, and a later
    // request fails at once instead of waiting out its timeout.
    #[test]
    fn a_closed_stream_fails_the_wait_and_every_later_request() {
        let (io, session) = session();
        io.queue(&notification("notifications/message"));
        io.close();
        let error = session
            .rpc("tools/call", serde_json::json!({}))
            .expect_err("no reply means no success");
        assert!(error.contains("closed its stdout"), "{error}");
        let again = session
            .rpc("tools/call", serde_json::json!({}))
            .expect_err("the session stays dead");
        assert!(again.contains("closed its stdout"), "{again}");
    }

    // Verifies: gh #632 - a stream that cannot be framed (over 1 MiB with no
    // newline) fails the wait with that reason instead of spinning.
    #[test]
    fn an_unframable_stream_fails_the_wait() {
        let (io, session) = session();
        io.queue_raw(&vec![b'x'; 1024 * 1024 + 16]);
        let error = session
            .rpc("tools/call", serde_json::json!({}))
            .expect_err("an unframable stream is not a reply");
        assert!(error.contains("1 MiB"), "{error}");
    }

    // Verifies: gh #291 - `resource_templates` tolerates notifications the same
    // way instead of reporting "answered another call", and an unimplemented
    // method reads as no templates.
    #[test]
    fn resource_templates_skip_notifications() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.resource_templates()
        });
        let written = io.wait_written(1, "the request reached the pipe");
        io.queue(&notification("notifications/tools/list_changed"));
        io.queue(&reply(
            id_of(&written, "resources/templates/list"),
            serde_json::json!({"resourceTemplates": []}),
        ));
        let templates = caller
            .join()
            .expect("caller")
            .expect("a notification does not break the listing");
        assert!(templates.is_empty());
    }

    // Verifies: gh #291 - two sequential calls, each preceded by a notification:
    // call 2 must get its own reply, never call 1's.
    #[test]
    fn two_sequential_calls_stay_in_sync_across_notifications() {
        let (io, session) = session();

        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the first request reached the pipe");
        io.queue(&notification("notifications/message"));
        io.queue(&reply(
            id_of(&written, "tools/call"),
            serde_json::json!({"call": "first"}),
        ));
        let first = caller.join().expect("caller").expect("first call answers");
        assert_eq!(first, serde_json::json!({"call": "first"}));

        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(2, "the second request reached the pipe");
        io.queue(&notification("notifications/progress"));
        io.queue(&reply(
            id_of(&written, "tools/call") + 1,
            serde_json::json!({"call": "second"}),
        ));
        let second = caller.join().expect("caller").expect("second call answers");
        assert_eq!(
            second,
            serde_json::json!({"call": "second"}),
            "the second call must not read the first call's reply"
        );
    }
}
