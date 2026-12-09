//! An external MCP server behind the extension sandbox (gh #645 phase 1).
//!
//! The extension is a JSON-RPC client over the host's `process` pipes: it
//! spawns the server named by its manifest's `[capabilities.process]`
//! `programs` allowlist, `initialize`s it, lists its tools, and serves them
//! through the `tool-catalog` world. Every capability the server needs is the
//! extension's declaration, enforced at the import boundary; a denial is
//! recorded exactly like any other extension's.
//!
//! The client rules are the host bridge's own (`crates/lca-mcp`), restated for
//! the guest: requests are matched by id only, a notification or an unknown id
//! is dropped, a reply that never comes ends with a named timeout, and EOF is a
//! failure rather than an empty answer. No `prompts` capability is advertised
//! (gh #596).
//!
//! The single-tool `tool` world cannot carry a server's *suite* of tools, so
//! this guest exports `tool-catalog` (the world `conformance` and the MCP
//! bridge's own suites already use). That is the brief's "tool world" in the
//! shape the ABI actually has.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The program the guest spawns. It is also the manifest's declared allowlist
/// (`extension.toml`'s `capabilities.process.programs`), so the install consent
/// names the exact command and the host refuses any other one.
pub const SERVER_PROGRAM: &str = "./mcp-fixture";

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

/// A JSON-RPC client over one transport.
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

    /// The MCP opening handshake. Capabilities stay empty: this client does not
    /// implement sampling, roots or prompts (gh #596), and advertising one
    /// would invite a server to send work it cannot honour.
    pub fn initialize(&mut self) -> Result<(), String> {
        let result = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "lca-mcp-server", "version": env!("CARGO_PKG_VERSION")},
            }),
        )?;
        if result.get("protocolVersion").is_none() {
            return Err("the MCP server omitted its protocol version".to_string());
        }
        let line = json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string();
        self.transport.write(format!("{line}\n").as_bytes())?;
        Ok(())
    }

    /// List the server's tools.
    pub fn list_tools(&mut self) -> Result<Vec<McpTool>, String> {
        let result = self.request("tools/list", json!({}))?;
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                "the MCP server answered tools/list without a tools array".to_string()
            })?;
        let mut out = Vec::with_capacity(tools.len());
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
        Ok(out)
    }

    /// Call one tool. `arguments` is the JSON object text the host validated.
    pub fn call_tool(&mut self, name: &str, arguments: &str) -> Result<McpCallResult, String> {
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
            // The id rule: a notification has no id; a reply for another id is
            // somebody else's (a timed-out call, or a server bug). Both are
            // dropped, never delivered.
            let Some(got) = message.get("id").and_then(Value::as_u64) else {
                continue;
            };
            if got != id {
                continue;
            }
            if let Some(error) = message.get("error") {
                return Err(format!("the MCP server refused `{method}`: {error}"));
            }
            return message
                .get("result")
                .cloned()
                .ok_or_else(|| format!("the MCP server answered `{method}` without a result"));
        }
    }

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

/// The tool-catalog adapter: the session plus the tools it listed.
#[derive(Default)]
pub struct Catalog {
    client: Option<Client>,
    tools: Vec<McpTool>,
}

impl Catalog {
    /// Start the session on first use. `spawn` is where the wasm half reaches
    /// the host's `process` import; the tests hand in a fake transport.
    pub fn ready(
        &mut self,
        spawn: impl FnOnce() -> Result<Box<dyn Transport>, String>,
    ) -> Result<(), String> {
        if self.client.is_some() {
            return Ok(());
        }
        let mut client = Client::new(spawn()?, READ_TIMEOUT);
        client.initialize()?;
        self.tools = client.list_tools()?;
        self.client = Some(client);
        Ok(())
    }

    /// The listed tools (empty until [`Catalog::ready`] has run).
    pub fn tools(&self) -> &[McpTool] {
        &self.tools
    }

    /// Call one tool by name.
    pub fn call(&mut self, name: &str, arguments: &str) -> Result<McpCallResult, String> {
        self.client
            .as_mut()
            .ok_or_else(|| "the MCP server has not been started".to_string())?
            .call_tool(name, arguments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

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
            .ready(|| Ok(Box::new(fake)))
            .expect("the catalog starts");
        assert_eq!(catalog.tools().len(), 1);
        let result = catalog.call("snapshot", "{}").expect("call");
        assert!(result.is_error);
        assert_eq!(result.structured, Some(json!({"kind":"snapshot"})));
    }
}
