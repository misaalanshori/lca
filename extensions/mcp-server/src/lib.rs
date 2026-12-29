//! An external MCP server behind the extension sandbox (gh #645).
//!
//! The extension is a JSON-RPC client for one server, mounted over either
//! transport the server speaks:
//!
//! * **stdio** (phase 1) - it spawns the program its manifest's
//!   `[capabilities.process] programs` allowlist names and speaks
//!   newline-delimited JSON-RPC over the host's `process` pipes;
//! * **streamable HTTP** (phase 2, [`http`]) - it POSTs to the endpoint the
//!   user named in its declared environment, through `lca:host/net`, and reads
//!   an SSE answer incrementally.
//!
//! Either way it `initialize`s the server, lists its tools, and serves them
//! through the `tool-catalog` world. Every capability the server needs is the
//! extension's declaration, enforced at the import boundary; a denial is
//! recorded exactly like any other extension's.
//!
//! The client rules are the host bridge's own (`crates/lca-mcp`), and the ones
//! that are pure framing are **shared** rather than restated: `lca_protocol::mcp`
//! is the id rule and the envelope selector both sides read, and
//! `lca_protocol::sse` is the framing. Requests are matched by id only, a
//! notification or an unknown id is dropped, a reply that never comes ends with
//! a named timeout, and EOF is a failure rather than an empty answer. No
//! `prompts` capability is advertised (gh #596).
//!
//! The single-tool `tool` world cannot carry a server's *suite* of tools, so
//! this guest exports `tool-catalog` (the world `conformance` and the MCP
//! bridge's own suites already use). That is the brief's "tool world" in the
//! shape the ABI actually has.
//!
//! **OAuth is deliberately out of scope** (`docs/adr/0058-...`, addendum): a
//! `401` is named as a sign-in and stops. The flow's refusals - wildcard
//! authorization servers, loopback for a non-local server, the eight-host cap,
//! step-up merges, the cross-process refresh lock - live once in `lca-mcp`, and
//! re-deriving them in a guest would be a second, weaker policy.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The program the guest spawns. It is also the manifest's declared allowlist
/// (`extension.toml`'s `capabilities.process.programs`), so the install consent
/// names the exact command and the host refuses any other one.
pub const SERVER_PROGRAM: &str = "./mcp-fixture";

/// The streamable-HTTP transport (gh #645 phase 2).
pub mod http;
#[cfg(target_arch = "wasm32")]
mod wasm;

/// How long one request waits for its reply. The wasm transport passes this to
/// the host's bounded read; the native tests pass their own.
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// The transport a transport-agnostic client needs. The wasm half is the
/// host's `process` pipes; the tests are scripted fakes.
pub trait Transport: Send {
    /// Write one framed request (the caller adds the newline).
    fn write(&mut self, bytes: &[u8]) -> Result<(), String>;
    /// Read up to `max` bytes, waiting at most `timeout`; `None` is EOF.
    fn read(&mut self, max: usize, timeout: Duration) -> Result<Option<Vec<u8>>, String>;
}

/// One tool a server listed.
#[derive(Debug, Clone, PartialEq)]
pub struct McpTool {
    /// The server's tool name.
    pub name: String,
    /// Its description.
    pub description: String,
    /// Its `inputSchema`, as JSON text for the ABI.
    pub parameters: String,
}

/// One call's answer, mapped to the parts the ABI can carry.
#[derive(Debug, Clone, PartialEq)]
pub struct McpCallResult {
    /// Text content, one block per line.
    pub text: String,
    /// MCP `structuredContent`, when the server sent it.
    pub structured: Option<Value>,
    /// The server's `isError` flag.
    pub is_error: bool,
}

/// One conversation with a server, whichever transport carries it.
///
/// The handshake, the tool listing and the call are **defaults**: they are the
/// same three exchanges over either transport, and writing them twice is how a
/// shared rule drifts. A transport supplies [`request`](Session::request) (one
/// message, its reply, the id rule) and [`notify`](Session::notify) (one
/// message, nothing back).
pub trait Session: Send {
    /// Send one request and return its `result` member, or the server's error.
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String>;
    /// Send one notification (no id, no reply).
    fn notify(&mut self, method: &str) -> Result<(), String>;
    /// Remember the version negotiated by `initialize` (gh #734).
    fn set_protocol_version(&mut self, _version: &str) {}
    /// Forget the previous version before a fresh `initialize` (gh #734).
    fn clear_protocol_version(&mut self) {}

    /// The MCP opening handshake. Capabilities stay empty: this client does not
    /// implement sampling, roots or prompts (gh #596), and advertising one
    /// would invite a server to send work it cannot honour.
    fn initialize(&mut self) -> Result<(), String> {
        self.clear_protocol_version();
        let result = self.request(
            "initialize",
            json!({
                "protocolVersion": lca_protocol::mcp::OFFERED_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "lca-mcp-server", "version": env!("CARGO_PKG_VERSION")},
            }),
        )?;
        let version = lca_protocol::mcp::negotiated_version(&result)
            .ok_or_else(|| "the MCP server omitted its protocol version".to_string())?;
        self.set_protocol_version(&version);
        self.notify("notifications/initialized")
    }

    /// List the server's tools, reading every page (gh #734).
    fn list_tools(&mut self) -> Result<Vec<McpTool>, String> {
        let pages = lca_protocol::mcp::read_pages(true, |cursor| {
            let mut params = json!({});
            if let Some(cursor) = cursor {
                params["cursor"] = cursor.into();
            }
            self.request("tools/list", params)
        })?;
        if let Some(cut) = &pages.cut {
            log_warning(&format!("tools list cut short: {cut}"));
        }
        let mut out = Vec::new();
        for result in &pages.pages {
            let Some(tools) = result.get("tools").and_then(Value::as_array) else {
                return Err("the MCP server answered tools/list without a tools array".to_string());
            };
            for tool in tools {
                let name = tool
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "an MCP tool has no name".to_string())?
                    .to_string();
                let description = tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let parameters = tool
                    .get("inputSchema")
                    .map(Value::to_string)
                    .unwrap_or_else(|| "{}".to_string());
                out.push(McpTool {
                    name,
                    description,
                    parameters,
                });
            }
        }
        Ok(out)
    }

    /// Call one tool. `arguments` is the JSON object text the host validated.
    fn call_tool(&mut self, name: &str, arguments: &str) -> Result<McpCallResult, String> {
        let arguments: Value = serde_json::from_str(arguments)
            .map_err(|err| format!("the tool arguments are not JSON: {err}"))?;
        let result = self.request("tools/call", json!({"name": name, "arguments": arguments}))?;
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut lines = Vec::new();
        for block in result
            .get("content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => lines.push(
                    block
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                ),
                // The catalog result has no image field; name the attachment so
                // the model knows something was there rather than dropping it.
                Some("image") => lines.push(format!(
                    "[image: {}]",
                    block
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                )),
                Some(other) => lines.push(format!("[{other} content]")),
                None => {}
            }
        }
        Ok(McpCallResult {
            text: lines.join("\n"),
            structured: result.get("structuredContent").cloned(),
            is_error,
        })
    }
}

/// Write one warning to the extension's log when running as a component.
fn log_warning(message: &str) {
    #[cfg(target_arch = "wasm32")]
    crate::wasm::log_warning(message);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = message;
}

/// A JSON-RPC client over the host's `process` pipes: newline-delimited
/// messages, one reader, and the id rule from `lca_protocol::mcp`.
pub struct Client {
    transport: Box<dyn Transport>,
    buffer: Vec<u8>,
    next_id: u64,
    timeout: Duration,
}

impl Client {
    /// A client with the given request timeout.
    pub fn new(transport: Box<dyn Transport>, timeout: Duration) -> Client {
        Client {
            transport,
            buffer: Vec::new(),
            next_id: 0,
            timeout,
        }
    }

    /// Read one line, waiting no longer than the deadline. A blank line is
    /// skipped; EOF before a reply is a named failure, never an empty answer.
    fn read_line(&mut self, deadline: Instant, method: &str) -> Result<String, String> {
        loop {
            if let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line = String::from_utf8_lossy(&self.buffer[..end]).to_string();
                self.buffer.drain(..=end);
                if line.trim().is_empty() {
                    continue;
                }
                return Ok(line);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "the MCP server did not answer `{method}` within {} ms",
                    self.timeout.as_millis()
                ));
            }
            match self.transport.read(64 * 1024, remaining)? {
                Some(bytes) => self.buffer.extend_from_slice(&bytes),
                None => {
                    return Err(format!(
                        "the MCP server closed its output before answering `{method}`"
                    ));
                }
            }
        }
    }
}

impl Session for Client {
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let line = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();
        self.transport.write(format!("{line}\n").as_bytes())?;
        let deadline = Instant::now() + self.timeout;
        loop {
            let line = self.read_line(deadline, method)?;
            let message: Value = serde_json::from_str(&line)
                .map_err(|err| format!("the MCP server sent invalid JSON: {err}"))?;
            // The shared id rule (`lca_protocol::mcp`), not a second copy of it: a
            // notification has no id; a reply for another id is somebody else's (a
            // timed-out call, or a server bug); both are dropped, never delivered.
            // A null-id error is the server's answer to *us* (gh #336).
            use lca_protocol::mcp::{Dispatch, Reply, dispatch};
            match dispatch(&message) {
                Dispatch::Notification | Dispatch::Foreign => continue,
                Dispatch::Request {
                    id: request_id,
                    method,
                } => {
                    let reply = lca_protocol::mcp::server_reply(&request_id, &method);
                    self.transport.write(format!("{reply}\n").as_bytes())?;
                    continue;
                }
                Dispatch::Answer(got, reply) if got == id => {
                    return match reply {
                        Reply::Result(result) => Ok(result),
                        Reply::Error(error) => Err(error),
                    };
                }
                Dispatch::Answer(..) => continue,
                Dispatch::UnattributedError(error) => return Err(error),
            }
        }
    }

    fn notify(&mut self, method: &str) -> Result<(), String> {
        let line = json!({"jsonrpc": "2.0", "method": method}).to_string();
        self.transport.write(format!("{line}\n").as_bytes())
    }
}

/// Where the server is (gh #645 phase 2): the program the manifest allows, or
/// the endpoint the user named.
///
/// The user's knob is the extension's **declared** environment, which is the
/// only user-settable value a guest can read (`[capabilities.env]`): the install
/// consent names the variables, and an unset one is absent rather than empty, so
/// the stdio default is what you get until you set a URL.
pub enum Endpoint {
    /// Phase 1's path: the manifest's `programs` entry, over `process` pipes.
    Stdio,
    /// Phase 2's: a streamable-HTTP endpoint, over `net`.
    Http {
        /// The endpoint URL.
        url: String,
        /// Extra headers (the bearer, when one was named).
        headers: Vec<(String, String)>,
    },
}

/// The variable that names the server's endpoint. Present means HTTP; absent
/// means stdio, so an installation that sets nothing behaves exactly as phase 1.
pub const URL_VAR: &str = "LCA_MCP_SERVER_URL";
/// An optional static credential, sent as `Authorization: Bearer <value>`.
///
/// A token is a granted disclosure (`env` is the same capability a provider's
/// key arrives through); the OAuth *flow* is the part this mount does not run,
/// and `docs/mcp.md` says so.
pub const TOKEN_VAR: &str = "LCA_MCP_SERVER_TOKEN";

impl Endpoint {
    /// Read the endpoint out of the declared environment.
    ///
    /// The names are spelled as **literals** here, not through the constants
    /// above: `tests/regressions/484-every-env-read-is-declared.rs` scans for
    /// `env::var("NAME")` textually to prove the manifest declares what the guest
    /// reads, and every other extension in the tree follows that shape.
    pub fn from_env() -> Result<Endpoint, String> {
        let Ok(url) = std::env::var("LCA_MCP_SERVER_URL") else {
            return Ok(Endpoint::Stdio);
        };
        let url = url.trim().to_string();
        if url.is_empty() {
            return Ok(Endpoint::Stdio);
        }
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err(format!(
                "{URL_VAR} must be an http:// or https:// URL; it is {url:?}"
            ));
        }
        let mut headers = Vec::new();
        if let Ok(token) = std::env::var("LCA_MCP_SERVER_TOKEN")
            && !token.trim().is_empty()
        {
            headers.push((
                "Authorization".to_string(),
                format!("Bearer {}", token.trim()),
            ));
        }
        Ok(Endpoint::Http { url, headers })
    }
}

/// The tool-catalog adapter: the session plus the tools it listed.
#[derive(Default)]
pub struct Catalog {
    session: Option<Box<dyn Session>>,
    tools: Vec<McpTool>,
}

impl Catalog {
    /// Start the session on first use. `connect` is where the wasm half picks a
    /// transport and reaches the host's `process` or `net` import; the tests hand
    /// in a scripted session.
    pub fn ready(
        &mut self,
        connect: impl FnOnce() -> Result<Box<dyn Session>, String>,
    ) -> Result<(), String> {
        if self.session.is_some() {
            return Ok(());
        }
        let mut session = connect()?;
        session.initialize()?;
        self.tools = session.list_tools()?;
        self.session = Some(session);
        Ok(())
    }

    /// The listed tools (empty until [`Catalog::ready`] has run).
    pub fn tools(&self) -> &[McpTool] {
        &self.tools
    }

    /// Call one tool by name.
    pub fn call(&mut self, name: &str, arguments: &str) -> Result<McpCallResult, String> {
        self.session
            .as_mut()
            .ok_or_else(|| "the MCP server has not been started".to_string())?
            .call_tool(name, arguments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    /// A scripted transport: one chunk per `read`; `hang` makes every read
    /// return the timeout error the host's bounded read produces.
    #[derive(Default)]
    struct Fake {
        chunks: VecDeque<Vec<u8>>,
        hang: bool,
        written: Vec<String>,
    }

    impl Transport for Fake {
        fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
            self.written
                .push(String::from_utf8_lossy(bytes).trim().to_string());
            Ok(())
        }
        fn read(&mut self, _max: usize, timeout: Duration) -> Result<Option<Vec<u8>>, String> {
            if self.hang {
                return Err(format!(
                    "the process wrote nothing to stdout within {} ms",
                    timeout.as_millis()
                ));
            }
            Ok(self.chunks.pop_front())
        }
    }

    fn client(fake: Fake) -> Client {
        Client::new(Box::new(fake), Duration::from_millis(50))
    }

    fn reply(id: u64, result: Value) -> Vec<u8> {
        format!("{}\n", json!({"jsonrpc":"2.0","id":id,"result":result})).into_bytes()
    }

    // Verifies: gh #645 - initialize sends empty capabilities and the
    // initialized notification, and list/call parse the server's answers.
    #[test]
    fn the_client_initializes_lists_and_calls() {
        let mut fake = Fake::default();
        fake.chunks
            .push_back(reply(1, json!({"protocolVersion":"2025-11-25"})));
        fake.chunks.push_back(reply(
            2,
            json!({"tools":[{"name":"echo","description":"Echoes.","inputSchema":{"type":"object"}}]}),
        ));
        fake.chunks.push_back(reply(
            3,
            json!({"content":[{"type":"text","text":"echo: hi"}],"structuredContent":{"n":1}}),
        ));
        let mut client = client(fake);
        client.initialize().expect("initialize");
        let tools = client.list_tools().expect("list");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo");
        let result = client.call_tool("echo", r#"{"text":"hi"}"#).expect("call");
        assert_eq!(result.text, "echo: hi");
        assert_eq!(result.structured, Some(json!({"n": 1})));
        assert!(!result.is_error);
    }

    // Verifies: gh #645 - a reply for an id we did not ask for is dropped; the
    // reply for our id is the answer, and it does not have to be the first line.
    #[test]
    fn a_reply_for_an_unknown_id_is_dropped() {
        let mut fake = Fake::default();
        fake.chunks.push_back({
            let mut bytes = format!(
                "{}\n",
                json!({"jsonrpc":"2.0","id":9999,"result":{"noise":true}})
            )
            .into_bytes();
            bytes.extend_from_slice(&reply(1, json!({"protocolVersion":"2025-11-25"})));
            bytes
        });
        let mut client = client(fake);
        client
            .initialize()
            .expect("the unknown id did not answer initialize");
    }

    // Verifies: gh #596's rule in the guest - a notification (method, no id) is
    // skipped on the way to the reply.
    #[test]
    fn a_notification_is_skipped() {
        let mut fake = Fake::default();
        fake.chunks.push_back({
            let mut bytes = format!(
                "{}\n",
                json!({"jsonrpc":"2.0","method":"notifications/message","params":{}})
            )
            .into_bytes();
            bytes.extend_from_slice(&reply(1, json!({"protocolVersion":"2025-11-25"})));
            bytes
        });
        let mut client = client(fake);
        client.initialize().expect("the notification was skipped");
    }

    // Verifies: gh #645 - a server that never answers ends with the named
    // timeout, not a hang and not an empty success.
    #[test]
    fn a_server_that_never_answers_times_out_with_a_named_error() {
        let fake = Fake {
            hang: true,
            ..Fake::default()
        };
        let mut client = client(fake);
        let error = client.initialize().expect_err("the hang is an error");
        assert!(
            error.contains("within") && error.contains("ms"),
            "the timeout is named: {error}"
        );
    }

    // Verifies: gh #645 - EOF before the reply is a named failure, never an
    // empty result.
    #[test]
    fn a_closed_server_is_named() {
        let mut client = client(Fake::default());
        let error = client.initialize().expect_err("EOF is an error");
        assert!(error.contains("closed its output"), "{error}");
    }

    // Verifies: gh #645 - the catalog maps MCP content and structured content,
    // and `isError` reaches the result (the host does not guess).
    #[test]
    fn the_catalog_maps_a_call_result() {
        let mut fake = Fake::default();
        fake.chunks
            .push_back(reply(1, json!({"protocolVersion":"2025-11-25"})));
        fake.chunks.push_back(reply(
            2,
            json!({"tools":[{"name":"snapshot","description":"A snapshot.","inputSchema":{}}]}),
        ));
        fake.chunks.push_back(reply(
            3,
            json!({
                "content":[{"type":"text","text":"one"}],
                "structuredContent":{"kind":"snapshot"},
                "isError":true,
            }),
        ));
        let mut catalog = Catalog::default();
        catalog
            .ready(|| {
                Ok(
                    Box::new(Client::new(Box::new(fake), Duration::from_millis(50)))
                        as Box<dyn Session>,
                )
            })
            .expect("the catalog starts");
        assert_eq!(catalog.tools().len(), 1);
        let result = catalog.call("snapshot", "{}").expect("call");
        assert!(result.is_error);
        assert_eq!(result.structured, Some(json!({"kind":"snapshot"})));
    }

    // Verifies: gh #734 - a ping from the server over stdio is answered while
    // the call still waits for its own result.
    #[test]
    fn a_stdio_ping_from_the_server_is_answered() {
        let written = Arc::new(Mutex::new(Vec::new()));
        struct Recording(Arc<Mutex<Vec<String>>>, VecDeque<Vec<u8>>);
        impl Transport for Recording {
            fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
                self.0
                    .lock()
                    .expect("written")
                    .push(String::from_utf8_lossy(bytes).trim().to_string());
                Ok(())
            }
            fn read(&mut self, _max: usize, _timeout: Duration) -> Result<Option<Vec<u8>>, String> {
                Ok(self.1.pop_front())
            }
        }
        let mut chunks = VecDeque::new();
        chunks.push_back(
            format!(
                "{}\n{}\n",
                json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
                json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}})
            )
            .into_bytes(),
        );
        let mut client = Client::new(
            Box::new(Recording(written.clone(), chunks)),
            Duration::from_millis(50),
        );
        client.initialize().expect("initialize succeeds");
        let written = written.lock().expect("written");
        assert!(written.iter().any(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .is_some_and(|value| value["id"] == 1 && value["result"] == json!({}))
        }));
    }
}
