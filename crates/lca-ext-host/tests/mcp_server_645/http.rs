//! Gh #645 phase 2: the guest over **streamable HTTP**, through the real host.
//!
//! The mock is raw TCP on loopback (the shape the bridge's own phase-2 rows use,
//! `crates/lca-mcp/tests/common.rs`): it speaks HTTP/1.1 and, where the row asks
//! for it, answers with `text/event-stream` in **chunked** pieces of four bytes,
//! then holds the stream open. That is what makes these rows prove the transport
//! rather than the JSON encoder: a client that reads to EOF, or that resets its
//! frame parser per read, cannot pass them.
//!
//! Everything below runs the real component through `lca-ext-host`, so the grant
//! check, the handle table and the 60 s/300 s clocks are the real ones.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch;
use lca_ext_host::ExtHost;
use lca_protocol::{ToolCall, ToolResultStatus};

use super::harness::*;

/// The manifest's own declarations, plus nothing: the shipped file grants
/// `net-local` for loopback and `env` for the endpoint.
const MANIFEST: &str = include_str!("../../../../extensions/mcp-server/extension.toml");

/// The same extension with no network grant at all: the import links in a denied
/// state, and the guest's request is refused rather than silently skipped.
fn manifest_without_net() -> String {
    "name = \"mcp-server\"\nversion = \"0.2.0\"\nabi = \"0.7\"\nworlds = [\"tool-catalog\"]\n\
     description = \"No network grant.\"\n\n\
     [capabilities.env]\nkeys = [\"LCA_MCP_SERVER_URL\"]\nreason = \"Reads the endpoint.\"\n"
        .to_string()
}

/// The consent-first manifest: `net` declared with no hosts, and no
/// `net-local`, so a loopback endpoint can only be reached through the ad hoc
/// ask (FR-PERM-16).
fn manifest_with_net_declared_but_no_hosts() -> String {
    "name = \"mcp-server\"\nversion = \"0.2.0\"\nabi = \"0.7\"\nworlds = [\"tool-catalog\"]\n\
     description = \"Consent-first network grant.\"\n\n\
     [capabilities.net]\nhosts = []\nreason = \"Each host is an ad hoc grant.\"\n\n\
     [capabilities.env]\nkeys = [\"LCA_MCP_SERVER_URL\"]\nreason = \"Reads the endpoint.\"\n"
        .to_string()
}

/// One request the mock received.
#[derive(Clone)]
struct Received {
    method: String,
    headers: Vec<(String, String)>,
    body: String,
}

/// What the mock answers one request with.
struct Reply {
    status: u16,
    stream: bool,
    body: String,
    /// Split the (chunked) body into pieces of this many bytes. `None` writes one
    /// chunk, so the frame arrives whole.
    chunk: Option<usize>,
    /// Hold the connection open this long **after** the body. A streamable server
    /// may answer and then keep the stream alive; a client that waits for EOF pays
    /// this wait, one that stops at its own frame does not.
    hold: Option<std::time::Duration>,
}

impl Reply {
    fn json(status: u16, body: String) -> Reply {
        Reply {
            status,
            stream: false,
            body,
            chunk: None,
            hold: None,
        }
    }

    /// An SSE answer, written in `chunk`-byte pieces and held open afterwards.
    fn sse(body: String, chunk: usize) -> Reply {
        Reply {
            status: 200,
            stream: true,
            body,
            chunk: Some(chunk),
            hold: Some(std::time::Duration::from_millis(1_500)),
        }
    }
}

/// A loopback streamable-HTTP MCP server. Every request is recorded; `script`
/// queues one override for the next request naming that method.
struct Mock {
    /// The base URL the extension is pointed at.
    url: String,
    received: Arc<Mutex<Vec<Received>>>,
    scripted: Arc<Mutex<VecDeque<(String, Reply)>>>,
}

impl Mock {
    fn start(tag: &'static str) -> Mock {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind the mock");
        let addr = listener.local_addr().expect("the mock's address");
        let received: Arc<Mutex<Vec<Received>>> = Arc::new(Mutex::new(Vec::new()));
        let scripted: Arc<Mutex<VecDeque<(String, Reply)>>> = Arc::new(Mutex::new(VecDeque::new()));
        let recorded = received.clone();
        let script = scripted.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let recorded = recorded.clone();
                let script = script.clone();
                std::thread::spawn(move || {
                    let mut stream = stream;
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                    let Some(request) = read_request(&mut stream) else {
                        return;
                    };
                    eprintln!("mock-http[{tag}]: {}", request.method);
                    let override_ = {
                        let mut queued = script.lock().expect("script");
                        queued
                            .iter()
                            .position(|(method, _)| *method == request.method)
                            .and_then(|index| queued.remove(index))
                            .map(|(_, reply)| reply)
                    };
                    recorded.lock().expect("received").push(request.clone());
                    let session = if request.method == "initialize" {
                        "mock-session-1"
                    } else {
                        "mock-session-2"
                    };
                    let reply = override_.unwrap_or_else(|| default_reply(&request, session));
                    write_reply(&mut stream, &reply, session);
                });
            }
        });
        Mock {
            url: format!("http://{addr}/mcp"),
            received,
            scripted,
        }
    }

    /// Queue `reply` for the next request whose method is `method`.
    fn script(&self, method: &str, reply: Reply) {
        self.scripted
            .lock()
            .expect("script")
            .push_back((method.to_string(), reply));
    }

    /// The methods the mock was asked for, in order.
    fn methods(&self) -> Vec<String> {
        self.received
            .lock()
            .expect("received")
            .iter()
            .map(|request| request.method.clone())
            .collect()
    }

    /// The last request's body, parsed.
    fn last_body(&self) -> serde_json::Value {
        let received = self.received.lock().expect("received");
        let last = received.last().expect("at least one request");
        serde_json::from_str(&last.body).expect("a JSON-RPC body")
    }

    /// The headers of the request that carried `method`.
    fn headers_for(&self, method: &str) -> Vec<(String, String)> {
        let received = self.received.lock().expect("received");
        received
            .iter()
            .find(|request| request.method == method)
            .map(|request| request.headers.clone())
            .unwrap_or_default()
    }
}

/// Read one HTTP/1.1 request: the head, then `content-length` bytes of body.
fn read_request(stream: &mut std::net::TcpStream) -> Option<Received> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut expected: Option<usize> = None;
    loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..read]);
        if expected.is_none()
            && let Some(at) = find(&buf, b"\r\n\r\n")
        {
            let head = String::from_utf8_lossy(&buf[..at]).into_owned();
            let length: usize = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse().unwrap_or(0))
                })
                .unwrap_or(0);
            expected = Some(at + 4 + length);
        }
        if expected.is_some_and(|expected| buf.len() >= expected) {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let split = text.find("\r\n\r\n").expect("a request head") + 4;
    let head = text[..split].to_string();
    let body = text[split..].to_string();
    let mut lines = head.lines();
    let mut request_line = lines.next()?.split_whitespace();
    let _ = request_line.next()?;
    let path = request_line.next().unwrap_or("/").to_string();
    let headers = lines
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_ascii_lowercase(), value.trim().to_string()))
        })
        .collect();
    let method = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| value.get("method")?.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("<no method at {path}>"));
    Some(Received {
        method,
        headers,
        body,
    })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The answer a mock MCP server gives each method, echoing the request's id.
fn default_reply(request: &Received, session: &str) -> Reply {
    let body: serde_json::Value =
        serde_json::from_str(&request.body).unwrap_or(serde_json::Value::Null);
    let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
    match request.method.as_str() {
        "initialize" => Reply::json(
            200,
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "serverInfo": {"name": "mock-http", "version": "0"},
                },
            })
            .to_string(),
        ),
        "notifications/initialized" => Reply::json(202, String::new()),
        "tools/list" => Reply::sse(
            sse_frame(serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"tools": [{
                    "name": "echo",
                    "description": "Echoes its text argument back.",
                    "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
                }]},
            })),
            4,
        ),
        "tools/call" => {
            let text = body
                .get("params")
                .and_then(|params| params.get("arguments"))
                .and_then(|arguments| arguments.get("text"))
                .and_then(|text| text.as_str())
                .unwrap_or_default()
                .to_string();
            let _ = session;
            Reply::sse(
                sse_frame(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{"type": "text", "text": format!("echo: {text}")}],
                        "structuredContent": {"echoed": text},
                    },
                })),
                4,
            )
        }
        other => Reply::json(
            200,
            format!(
                r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"no {other}"}}}}"#
            ),
        ),
    }
}

/// One SSE frame carrying `message`.
fn sse_frame(message: serde_json::Value) -> String {
    format!("data: {message}\n\n")
}

/// Write one reply: JSON with a length, or SSE as chunked pieces then a hold.
fn write_reply(stream: &mut std::net::TcpStream, reply: &Reply, session: &str) {
    let reason = match reply.status {
        200 => "OK",
        202 => "Accepted",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Error",
    };
    let content_type = if reply.stream {
        "text/event-stream"
    } else {
        "application/json"
    };
    let mut head = format!(
        "HTTP/1.1 {} {reason}\r\ncontent-type: {content_type}\r\n",
        reply.status
    );
    if reply.status == 200 && (reply.stream || !session.is_empty()) {
        head.push_str(&format!("mcp-session-id: {session}\r\n"));
    }
    if reply.stream {
        head.push_str("transfer-encoding: chunked\r\n");
    } else {
        head.push_str(&format!("content-length: {}\r\n", reply.body.len()));
    }
    head.push_str("connection: close\r\n\r\n");
    let _ = stream.write_all(head.as_bytes());
    if reply.stream {
        let size = reply.chunk.unwrap_or(reply.body.len()).max(1);
        for piece in reply.body.as_bytes().chunks(size) {
            let _ = stream.write_all(format!("{:x}\r\n", piece.len()).as_bytes());
            let _ = stream.write_all(piece);
            let _ = stream.write_all(b"\r\n");
            let _ = stream.flush();
        }
    } else {
        let _ = stream.write_all(reply.body.as_bytes());
    }
    let _ = stream.flush();
    if let Some(hold) = reply.hold {
        // Deliberately **no** terminal chunk: the stream is still open, exactly as
        // a server that keeps the connection for further events would leave it.
        std::thread::sleep(hold);
    }
}

/// An `ExtHost` whose extension sees `url` as its endpoint, through a granted
/// `env` key rather than a process-wide variable.
fn host_for(url: &str, tag: &str) -> ExtHost {
    let sandbox = Sandbox::new(tag);
    let mut vars = BTreeMap::new();
    vars.insert("LCA_MCP_SERVER_URL".to_string(), url.to_string());
    ExtHost::new(limits(200_000_000), sandbox.env()).with_env_vars(vars)
}

fn names(specs: &[lca_protocol::ToolSpec]) -> Vec<String> {
    specs.iter().map(|spec| spec.name.clone()).collect()
}

// Verifies: gh #645 phase 2 - a remote server's tools are listed through the
// catalog world, over streamable HTTP: the answer arrives as an SSE frame written
// in 4-byte chunks while the stream stays open afterwards, so the client must
// reassemble the frame *and* stop at it rather than wait for EOF.
#[test]
fn an_http_mounted_servers_tools_are_listed() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let mock = Mock::start("list");
    let mut host = host_for(&mock.url, "http-list");
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    // Timed from the listing alone: `load` compiles the component, which is
    // seconds of work that says nothing about the transport.
    let started = std::time::Instant::now();
    let specs = extension.tool_specs().expect("the catalog lists");
    let elapsed = started.elapsed();

    assert_eq!(names(&specs), vec!["echo"], "the server's tool, over HTTP");
    assert!(
        specs[0].parameters.to_string().contains("\"text\""),
        "the server's inputSchema crosses: {}",
        specs[0].parameters
    );
    assert!(
        elapsed < std::time::Duration::from_millis(1_400),
        "the listing did not wait out the stream's hold ({elapsed:?})"
    );
    assert_eq!(
        mock.methods(),
        vec!["initialize", "notifications/initialized", "tools/list"],
        "the handshake and one listing"
    );
    // The session id minted by `initialize` rode the later messages.
    assert!(
        mock.headers_for("tools/list")
            .iter()
            .any(|(name, value)| name == "mcp-session-id" && value == "mock-session-1"),
        "tools/list carried the minted session id"
    );
    // Both content types were accepted, which a conforming server checks.
    assert!(
        mock.headers_for("initialize")
            .iter()
            .any(|(name, value)| name == "accept" && value.contains("text/event-stream")),
        "the client asked for either answer shape"
    );
}

// Verifies: gh #645 phase 2 - a tool call round-trips over HTTP: text and
// structured content cross the boundary, and the arguments the model produced
// reach the server.
#[test]
fn a_tool_call_round_trips_over_http() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let mock = Mock::start("call");
    let mut host = host_for(&mock.url, "http-call");
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension.tool_specs().expect("the catalog lists");
    let echo = specs[0].name.clone();
    let result = block_on(extension.execute_tool(&ToolCall {
        call_id: "c1".to_string(),
        name: echo,
        arguments: r#"{"text":"over http"}"#.to_string(),
        parent_call_id: None,
    }))
    .expect("the call runs");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert_eq!(result.content, "echo: over http");
    assert!(
        result
            .extras
            .get("structured_content")
            .is_some_and(|value| value.contains(r#""echoed":"over http""#)),
        "the server's structured payload crosses: {:?}",
        result.extras
    );
    assert_eq!(
        mock.methods().last().map(String::as_str),
        Some("tools/call")
    );
    let sent = mock.last_body();
    assert_eq!(
        sent["params"]["arguments"]["text"], "over http",
        "the model's arguments reached the server"
    );
}

// Verifies: gh #645 phase 2 - a `404` on a request that carried a session id is
// an expired session: the id is dropped, the handshake runs once, and the
// request is replayed (the rule the bridge already has, in the guest).
#[test]
fn an_expired_session_reinitializes_once_and_retries() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let mock = Mock::start("expired");
    // The listing is refused once, as a server that restarted would.
    mock.script(
        "tools/list",
        Reply::json(404, r#"{"error":"unknown session"}"#.to_string()),
    );
    let mut host = host_for(&mock.url, "http-expired");
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension.tool_specs().expect("the replay answers");
    assert_eq!(names(&specs), vec!["echo"]);
    assert_eq!(
        mock.methods(),
        vec![
            "initialize",
            "notifications/initialized",
            "tools/list",
            "initialize",
            "notifications/initialized",
            "tools/list",
        ],
        "one re-handshake, then the replay - never a loop"
    );
}

// Verifies: gh #645 phase 2 - a **second** `404` is a named failure: the listing
// is empty, the extension says why, and no third handshake is attempted.
#[test]
fn a_second_404_is_a_named_failure() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let mock = Mock::start("twice");
    mock.script(
        "tools/list",
        Reply::json(404, r#"{"error":"unknown session"}"#.to_string()),
    );
    mock.script(
        "tools/list",
        Reply::json(404, r#"{"error":"unknown session"}"#.to_string()),
    );
    let mut host = host_for(&mock.url, "http-twice");
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    let specs = extension
        .tool_specs()
        .expect("a failed listing is not a crash");
    assert!(specs.is_empty(), "no tools without a listing: {specs:?}");
    assert_eq!(
        mock.methods()
            .iter()
            .filter(|method| *method == "initialize")
            .count(),
        2,
        "exactly one re-handshake, no loop: {:?}",
        mock.methods()
    );
    let logs = extension.captured_logs();
    assert!(
        logs.iter().any(|line| line.contains("404")
            || line.contains("twice")
            || line.contains("no longer")),
        "the failure is named in the extension's log: {logs:?}"
    );
}

// Verifies: gh #645 phase 2 - a `401` is named as a sign-in and stops: the guest
// has no OAuth flow, so it never retries and never loops.
#[test]
fn a_401_is_named_as_sign_in_again() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let mock = Mock::start("signin");
    mock.script("initialize", Reply::json(401, "{}".to_string()));
    let mut host = host_for(&mock.url, "http-signin");
    let extension = host.load(&fixture, MANIFEST).expect("the component loads");
    assert!(extension.tool_specs().expect("no listing").is_empty());
    let logs = extension.captured_logs();
    assert!(
        logs.iter().any(|line| line.contains("requires sign-in")),
        "the failure says what to do: {logs:?}"
    );
    assert_eq!(mock.methods(), vec!["initialize"], "a 401 is not retried");
}

// Verifies: gh #645 phase 2, FR-PERM-3 - a manifest with no network grant cannot
// reach the endpoint: the call is refused at the import boundary and recorded,
// and nothing is listed.
#[test]
fn an_undeclared_network_capability_is_refused_at_the_import_boundary() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let mock = Mock::start("denied");
    let mut host = host_for(&mock.url, "http-denied");
    let extension = host
        .load(&fixture, &manifest_without_net())
        .expect("the world links with net denied");
    assert!(extension.tool_specs().expect("no listing").is_empty());
    assert!(
        extension
            .denials()
            .iter()
            .any(|denial| denial.capability == "net"),
        "the refusal is recorded: {:?}",
        extension.denials()
    );
    assert!(
        mock.methods().is_empty(),
        "nothing left the sandbox: {:?}",
        mock.methods()
    );
}

// Verifies: gh #645 phase 2 + FR-PERM-16 - a suite can be granted an ad hoc host.
// The manifest declares `net` with an empty host list (the consent-first shape)
// and no `net-local`, so a loopback endpoint is reachable only through the ask;
// the ask fires, the approval attaches the host, and the listing succeeds.
//
// This is the row for the host-side widening: before it, only the single-tool
// `tool` world asked, so a `tool-catalog` suite with `hosts = []` could never
// reach a host it did not pin in its manifest.
#[test]
fn a_tool_catalog_suite_can_be_granted_an_ad_hoc_host() {
    let Some(fixture) = fresh_component() else {
        return;
    };
    let mock = Mock::start("adhoc");
    let sandbox = Sandbox::new("http-adhoc");
    let asks = Counted::default();
    let mut vars = BTreeMap::new();
    vars.insert("LCA_MCP_SERVER_URL".to_string(), mock.url.clone());
    let environment = sandbox.env_with_prompt(Arc::new(Mutex::new(asks.clone())));
    let mut host = ExtHost::new(limits(200_000_000), environment).with_env_vars(vars);
    let extension = host
        .load(&fixture, &manifest_with_net_declared_but_no_hosts())
        .expect("the component loads");
    let specs = extension.tool_specs().expect("the approved host lists");
    assert_eq!(names(&specs), vec!["echo"]);
    assert!(
        asks.count() >= 1,
        "the ungranted host was asked about, not dead-ended"
    );
}

/// A prompt that answers yes and counts how many questions it was asked.
#[derive(Clone, Default)]
struct Counted {
    asks: Arc<Mutex<usize>>,
}

impl Counted {
    fn count(&self) -> usize {
        *self.asks.lock().expect("asks")
    }
}

impl lca_permissions::PermissionPrompt for Counted {
    fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
        *self.asks.lock().expect("asks") += 1;
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
        false
    }
}
