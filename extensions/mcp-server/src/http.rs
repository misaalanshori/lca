//! The streamable-HTTP transport (gh #645 phase 2): one POST per message, the
//! session id, and the SSE body decoded **incrementally**.
//!
//! The rules are the host bridge's own (`crates/lca-mcp/src/remote/mod.rs`), restated
//! where the guest needs them and shared where it can be: the JSON-RPC id rule
//! and the SSE framing come from `lca_protocol::mcp` and `lca_protocol::sse`,
//! the same code the bridge reads. So a guest and the bridge cannot disagree
//! about which message is the answer.
//!
//! What this file decides, because it is transport and not envelope:
//!
//! * a `401` is **not** retried and **not** OAuth: the guest names it as a
//!   sign-in and stops (see [`SIGN_IN`](crate::http::SIGN_IN)). Phase 2's
//!   honest limit - the OAuth
//!   flow's refusals (wildcard authorization servers, loopback for a non-local
//!   server, the eight-host cap, step-up merges) live once in `lca-mcp`, and a
//!   second derivation in a guest would be a second, weaker policy;
//! * a `404` on a request that carried a session id means the server forgot the
//!   session: drop the id, re-`initialize` **once**, replay; a second `404` is a
//!   named failure;
//! * the body is read until *our* reply's frame arrives, not until EOF: a
//!   compliant server may answer in one SSE frame and hold the stream open.
//!
//! This is `lca:host/net`'s pull model, so it is `Net` here rather than a
//! socket: the capability decides what may be reached and the guest only asks.

use serde_json::Value;

use crate::Session;
use lca_protocol::mcp::{Dispatch, dispatch, select_response};
use lca_protocol::sse::{SseParser, Tail};

/// The failure a `401` becomes. It says what to *do*, because the two fixes are
/// things the user can act on and "unauthorized" is not.
pub const SIGN_IN: &str = "the MCP server requires sign-in (401); \
     this mount does not run OAuth - set LCA_MCP_SERVER_TOKEN for a static \
     credential, or configure the server in mcp.json so /mcp can sign in";

/// How much of an event stream is read while waiting for one answer. Same bound
/// as the bridge's: a server that streams forever without answering is a bug on
/// its side, and the failure is named rather than left to a timeout.
const MAX_EVENT_STREAM_MIB: usize = 4;
const MAX_EVENT_STREAM_BYTES: usize = MAX_EVENT_STREAM_MIB * 1024 * 1024;

/// One body read's size. The capability returns what is available, so this is
/// an upper bound, never a wait.
const READ_CHUNK: u64 = 64 * 1024;

/// The `net` import, as this client needs it.
///
/// A trait so the client's rules (session id, `404`, `401`, SSE selection) are
/// testable natively against a scripted script of responses; the wasm half is a
/// four-line passthrough to `lca:host/net` in `wasm.rs`.
pub trait Net: Send {
    /// Start a request; returns the response handle.
    fn request(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<u32, String>;
    /// The response's status.
    fn status(&mut self, handle: u32) -> Result<u16, String>;
    /// The response's headers, in receive order.
    fn headers(&mut self, handle: u32) -> Result<Vec<(String, String)>, String>;
    /// Read up to `max` body bytes; `None` is EOF.
    fn read_body(&mut self, handle: u32, max: u64) -> Result<Option<Vec<u8>>, String>;
    /// Release the response (and its body).
    fn close(&mut self, handle: u32) -> Result<(), String>;
}

/// One answered exchange: the status, the headers, and whatever body was read.
struct Envelope {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// Set when the stream carried our reply and the read stopped there. Without
    /// it the caller selects from `body`.
    answered: Option<Result<Value, String>>,
}

/// A client over one configured endpoint.
pub struct HttpClient {
    net: Box<dyn Net>,
    url: String,
    /// Headers the endpoint needs beyond the protocol's own (the bearer).
    headers: Vec<(String, String)>,
    /// Minted by `initialize`'s response; sent on every later message.
    session_id: Option<String>,
    /// Negotiated by `initialize`; sent on every later message (gh #734).
    protocol: Option<String>,
    next_id: u64,
}

impl HttpClient {
    /// Wrap one endpoint. No I/O until [`Session::initialize`].
    pub fn new(net: Box<dyn Net>, url: String, headers: Vec<(String, String)>) -> HttpClient {
        HttpClient {
            net,
            url,
            headers,
            session_id: None,
            protocol: None,
            next_id: 1,
        }
    }

    /// The headers every message carries: the protocol's, the configured ones,
    /// and the session id once there is one.
    ///
    /// `Accept` lists **both** types: a server may answer a request as JSON or as
    /// an event stream, and a client that asked for only one would be told 406 by
    /// a conforming server.
    fn message_headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
        ];
        headers.extend(self.headers.iter().cloned());
        if let Some(session) = &self.session_id {
            headers.push(("Mcp-Session-Id".to_string(), session.clone()));
        }
        if let Some(protocol) = &self.protocol
            && !self
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("mcp-protocol-version"))
        {
            headers.push(("MCP-Protocol-Version".to_string(), protocol.clone()));
        }
        headers
    }

    /// Answer one request from the server with a POST and close that reply's
    /// response at once (gh #734).
    fn answer_server_request(&mut self, id: &Value, method: &str) {
        let Ok(body) = serde_json::to_vec(&lca_protocol::mcp::server_reply(id, method)) else {
            return;
        };
        let headers = self.message_headers();
        if let Ok(handle) = self.net.request("POST", &self.url, &headers, Some(&body)) {
            let _ = self.net.close(handle);
        }
    }

    /// POST one envelope and read the answer.
    ///
    /// `expected_id` is the id the caller will select from the envelope. With it,
    /// an event stream is decoded as it arrives and the read stops at our frame;
    /// without it (a notification) the body is drained and nobody waits.
    fn post(&mut self, body: &[u8], expected_id: Option<u64>) -> Result<Envelope, String> {
        let headers = self.message_headers();
        let handle = self.net.request("POST", &self.url, &headers, Some(body))?;
        // Every exit from here on closes the handle: the capability's table is
        // per extension, and a leaked response is a handle nobody can read.
        let read = self.read_envelope(handle, expected_id);
        let closed = self.net.close(handle);
        let envelope = read?;
        closed?;
        Ok(envelope)
    }

    /// Read one response's status, headers, and body.
    fn read_envelope(&mut self, handle: u32, expected_id: Option<u64>) -> Result<Envelope, String> {
        let status = self.net.status(handle)?;
        let headers = self.net.headers(handle)?;
        let streamed = headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type") && value.contains("text/event-stream")
        });
        // One decision, used by both halves below: a response is being *selected*
        // from only when it is a stream and somebody is waiting for an id. Two
        // copies of this test let one half drift (a mutation that flipped only
        // one was invisible to every row).
        let selecting = streamed && expected_id.is_some();
        let mut body = Vec::new();
        let mut frames: Vec<Value> = Vec::new();
        let mut answered = None;
        // One parser across reads, so a frame split by the transport is
        // reassembled - `lca_protocol::sse` owns the framing, this only decides
        // when to stop.
        let mut parser = SseParser::new();
        let mut replies_sent = 0usize;
        while let Some(chunk) = self.net.read_body(handle, READ_CHUNK)? {
            body.extend_from_slice(&chunk);
            if !streamed {
                continue;
            }
            let mut requests: Vec<(Value, String)> = Vec::new();
            parser.feed(&chunk, &mut |frame| {
                if let Ok(message) = serde_json::from_str::<Value>(&frame.data) {
                    if let Dispatch::Request { id, method } = dispatch(&message) {
                        requests.push((id, method));
                    }
                    frames.push(message);
                }
            });
            for (id, method) in requests {
                if replies_sent < 64 {
                    self.answer_server_request(&id, &method);
                    replies_sent += 1;
                }
            }
            if let Some(id) = expected_id {
                // `select_response` owns the precedence (a null-id error is a
                // fallback, our own reply wins), so the loop asks it rather than
                // re-deciding what an answer is.
                if frames.iter().any(
                    |message| matches!(dispatch(message), Dispatch::Answer(got, _) if got == id),
                ) {
                    answered = Some(select_response(&frames, id));
                    break;
                }
                if body.len() > MAX_EVENT_STREAM_BYTES {
                    return Err(format!(
                        "the MCP server streamed more than {MAX_EVENT_STREAM_MIB} MiB \
                         without answering; the call was abandoned"
                    ));
                }
            }
        }
        if selecting && answered.is_none() {
            // A frame that lost its blank line before the stream ended still
            // arrived in full; the parser's own rule says so, so it is selected
            // like any other.
            if let Tail::Frame(frame) = parser.finish()
                && let Ok(message) = serde_json::from_str::<Value>(&frame.data)
            {
                frames.push(message);
            }
            if let Some(id) = expected_id {
                answered = Some(select_response(&frames, id));
            }
        }
        Ok(Envelope {
            status,
            headers,
            body,
            answered,
        })
    }

    /// Keep the session id the server minted, if this response carried one.
    fn capture_session(&mut self, headers: &[(String, String)]) {
        if let Some((_, value)) = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("mcp-session-id"))
        {
            self.session_id = Some(value.clone());
        }
    }

    /// Turn one answered envelope into a result, or name what went wrong.
    ///
    /// `id` is the request's id, so the selector can find our reply in a batch.
    fn decode(&self, envelope: &Envelope, id: u64) -> Result<Value, String> {
        if let Some(answered) = &envelope.answered {
            return answered.clone();
        }
        let text = std::str::from_utf8(&envelope.body)
            .map_err(|_| "the MCP server answered non-UTF-8".to_string())?;
        let streamed = envelope.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type") && value.contains("text/event-stream")
        });
        if streamed {
            return select_response(&lca_protocol::mcp::parse_sse_messages(text), id);
        }
        let message: Value = serde_json::from_str(text)
            .map_err(|err| format!("the MCP server answered bad JSON: {err}"))?;
        select_response(std::slice::from_ref(&message), id)
    }
}

impl Session for HttpClient {
    fn set_protocol_version(&mut self, version: &str) {
        self.protocol = Some(version.to_string());
    }

    fn clear_protocol_version(&mut self) {
        self.protocol = None;
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        // One re-initialization per call, never a loop: a server that answers
        // `404` to a request carrying a session id has forgotten the session,
        // and the request is replayed against a fresh one exactly once.
        let mut reinitialized = false;
        loop {
            let id = self.next_id;
            self.next_id += 1;
            let body = serde_json::to_vec(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params,
            }))
            .map_err(|err| format!("cannot encode the MCP request: {err}"))?;
            let envelope = self.post(&body, Some(id))?;
            if envelope.status == 401 {
                return Err(SIGN_IN.to_string());
            }
            if envelope.status == 404
                && self.session_id.is_some()
                && !reinitialized
                && method != "initialize"
            {
                self.session_id = None;
                reinitialized = true;
                self.initialize()?;
                continue;
            }
            if envelope.status == 404 && self.session_id.is_some() {
                return Err(format!(
                    "the MCP server answered 404 to `{method}` twice; it no longer \
                     recognizes the session and a second handshake did not fix it"
                ));
            }
            if envelope.status == 202 {
                return Err(format!(
                    "the MCP server accepted `{method}` without answering it"
                ));
            }
            if envelope.status != 200 {
                return Err(format!(
                    "the MCP server answered {} to `{method}`: {}",
                    envelope.status,
                    String::from_utf8_lossy(&envelope.body)
                ));
            }
            self.capture_session(&envelope.headers);
            return self.decode(&envelope, id);
        }
    }

    fn notify(&mut self, method: &str) -> Result<(), String> {
        let body = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
        }))
        .map_err(|err| format!("cannot encode the MCP request: {err}"))?;
        let envelope = self.post(&body, None)?;
        match envelope.status {
            // A notification is answered with 202 (accepted) or 200 when the
            // server had event-stream events ready; neither carries a reply.
            200 | 202 => Ok(()),
            401 => Err(SIGN_IN.to_string()),
            404 if self.session_id.is_some() => {
                // The session is gone. Drop the id so nothing is ever stamped
                // with it again, and say the notification did not land - it is
                // never replayed into a session the server has forgotten.
                self.session_id = None;
                Err(
                    "the MCP server no longer recognizes the session (notification not delivered)"
                        .to_string(),
                )
            }
            status => Err(format!(
                "the MCP server answered the notification with {status}"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    /// One scripted response: status, headers, and body chunks (more than one
    /// chunk is what makes a frame split across reads, as a 4-byte-writing
    /// server does).
    struct Scripted {
        status: u16,
        headers: Vec<(String, String)>,
        chunks: VecDeque<Vec<u8>>,
    }

    fn json(status: u16, payload: &str) -> Scripted {
        Scripted {
            status,
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            chunks: VecDeque::from(vec![payload.as_bytes().to_vec()]),
        }
    }

    fn sse(status: u16, chunks: Vec<String>) -> Scripted {
        Scripted {
            status,
            headers: vec![("content-type".to_string(), "text/event-stream".to_string())],
            chunks: chunks.into_iter().map(|chunk| chunk.into_bytes()).collect(),
        }
    }

    /// What one request looked like, as the client sent it.
    type Sent = (String, Vec<(String, String)>, String);

    /// The scripted transport: one response per request, and every request
    /// recorded where the row can read it.
    struct Fake {
        responses: VecDeque<Scripted>,
        sent: Arc<Mutex<Vec<Sent>>>,
        /// Every `read_body`'s `max`, so the row can assert the read size.
        reads: Arc<Mutex<Vec<u64>>>,
        handle: u32,
    }

    impl Net for Fake {
        fn request(
            &mut self,
            method: &str,
            _url: &str,
            headers: &[(String, String)],
            body: Option<&[u8]>,
        ) -> Result<u32, String> {
            self.sent.lock().expect("sent").push((
                method.to_string(),
                headers.to_vec(),
                String::from_utf8_lossy(body.unwrap_or_default()).into_owned(),
            ));
            self.handle += 1;
            Ok(self.handle)
        }
        fn status(&mut self, _handle: u32) -> Result<u16, String> {
            Ok(self.responses.front().map(|r| r.status).unwrap_or(500))
        }
        fn headers(&mut self, _handle: u32) -> Result<Vec<(String, String)>, String> {
            Ok(self
                .responses
                .front()
                .map(|r| r.headers.clone())
                .unwrap_or_default())
        }
        fn read_body(&mut self, _handle: u32, max: u64) -> Result<Option<Vec<u8>>, String> {
            self.reads.lock().expect("reads").push(max);
            match self.responses.front_mut() {
                Some(response) => Ok(response.chunks.pop_front()),
                None => Ok(None),
            }
        }
        fn close(&mut self, _handle: u32) -> Result<(), String> {
            // The response is done once its body has been read (or abandoned).
            let finished = self
                .responses
                .front()
                .map(|r| r.chunks.is_empty())
                .unwrap_or(true);
            if finished {
                self.responses.pop_front();
            }
            Ok(())
        }
    }

    /// The client, what it sent, and every `read_body`'s `max`.
    type Script = (HttpClient, Arc<Mutex<Vec<Sent>>>, Arc<Mutex<Vec<u64>>>);

    fn script(responses: Vec<Scripted>) -> Script {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let reads = Arc::new(Mutex::new(Vec::new()));
        let fake = Fake {
            responses: VecDeque::from(responses),
            sent: sent.clone(),
            reads: reads.clone(),
            handle: 0,
        };
        (
            HttpClient::new(
                Box::new(fake),
                "https://mcp.test/mcp".to_string(),
                Vec::new(),
            ),
            sent,
            reads,
        )
    }

    /// The common case: the client and what it sent.
    fn client(responses: Vec<Scripted>) -> (HttpClient, Arc<Mutex<Vec<Sent>>>) {
        let (client, sent, _reads) = script(responses);
        (client, sent)
    }

    fn method_of(body: &str) -> String {
        let value: serde_json::Value = serde_json::from_str(body).expect("a request body");
        value
            .get("method")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string()
    }

    // Verifies: gh #645 - the session id minted by `initialize` rides every
    // message after the handshake's reply, and the handshake request itself
    // (the one that mints it) carries none.
    #[test]
    fn the_session_id_is_captured_and_sent_afterwards() {
        let mut minted = json(
            200,
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}"#,
        );
        minted
            .headers
            .push(("Mcp-Session-Id".to_string(), "session-7".to_string()));
        let (mut client, sent) = client(vec![
            minted,
            json(202, ""),
            json(200, r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[]}}"#),
        ]);
        client.initialize().expect("handshake");
        client.list_tools().expect("listing");

        let sent = sent.lock().expect("sent");
        assert_eq!(sent.len(), 3, "initialize, initialized, tools/list");
        let carries = |index: usize| {
            sent[index]
                .1
                .iter()
                .any(|(name, value)| name == "Mcp-Session-Id" && value == "session-7")
        };
        assert!(!carries(0), "initialize is what mints the id");
        assert!(
            carries(1),
            "the initialized notification is already in the session the \
             handshake just minted"
        );
        assert!(carries(2), "tools/list carries the minted id");
    }

    // Verifies: gh #645 - a `401` names the sign-in and the two fixes, and is not
    // retried: the guest has no OAuth flow to run.
    #[test]
    fn a_401_is_named_as_sign_in_again() {
        let (mut client, sent) = client(vec![json(401, r#"{"error":"unauthorized"}"#)]);
        let error = client
            .list_tools()
            .expect_err("a 401 is a sign-in, not a listing");
        assert!(error.contains("requires sign-in"), "{error}");
        assert!(error.contains("LCA_MCP_SERVER_TOKEN"), "{error}");
        assert!(error.contains("mcp.json"), "{error}");
        assert_eq!(sent.lock().expect("sent").len(), 1, "no retry");
    }

    // Verifies: gh #645 - a `404` on a request that carried a session id means
    // the server forgot the session: the id is dropped, the handshake runs once,
    // and the request is replayed.
    #[test]
    fn an_expired_session_reinitializes_once_and_retries() {
        let mut minted = json(
            200,
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}"#,
        );
        minted
            .headers
            .push(("Mcp-Session-Id".to_string(), "old".to_string()));
        let mut reminted = json(
            200,
            r#"{"jsonrpc":"2.0","id":3,"result":{"protocolVersion":"2025-11-25"}}"#,
        );
        reminted
            .headers
            .push(("Mcp-Session-Id".to_string(), "new".to_string()));
        let (mut client, sent) = client(vec![
            minted,
            json(202, ""),
            // tools/list -> the server has forgotten the session.
            json(404, r#"{"error":"unknown session"}"#),
            // The replay's handshake.
            reminted,
            json(202, ""),
            // The replayed tools/list (id 4: 1 initialize, 2 the 404'd
            // request, 3 the second initialize).
            json(
                200,
                r#"{"jsonrpc":"2.0","id":4,"result":{"tools":[{"name":"echo"}]}}"#,
            ),
        ]);
        client.initialize().expect("handshake");
        let tools = client.list_tools().expect("the replay answers");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo");

        let methods: Vec<String> = sent
            .lock()
            .expect("sent")
            .iter()
            .map(|(_, _, body)| method_of(body))
            .collect();
        assert_eq!(
            methods,
            [
                "initialize",
                "notifications/initialized",
                "tools/list",
                "initialize",
                "notifications/initialized",
                "tools/list"
            ],
            "one re-handshake, then the replay"
        );
    }

    // Verifies: gh #645 - a second `404` is a named failure, not a loop: a server
    // that keeps refusing must not spin, and the message says what happened.
    #[test]
    fn a_second_404_is_a_named_failure() {
        let mut minted = json(
            200,
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}"#,
        );
        minted
            .headers
            .push(("Mcp-Session-Id".to_string(), "old".to_string()));
        let mut reminted = json(
            200,
            r#"{"jsonrpc":"2.0","id":3,"result":{"protocolVersion":"2025-11-25"}}"#,
        );
        reminted
            .headers
            .push(("Mcp-Session-Id".to_string(), "new".to_string()));
        let (mut client, sent) = client(vec![
            minted,
            json(202, ""),
            json(404, "{}"),
            reminted,
            json(202, ""),
            json(404, "{}"),
        ]);
        client.initialize().expect("handshake");
        let error = client.list_tools().expect_err("a second 404 stops");
        assert!(error.contains("twice"), "{error}");
        assert!(error.contains("tools/list"), "the method is named: {error}");
        assert_eq!(
            sent.lock().expect("sent").len(),
            6,
            "no third handshake, no loop"
        );
    }

    // Verifies: gh #645 - an event stream that never answers is **bounded and
    // named**, and the bound is a boundary in both directions: a stream that ends
    // exactly on the cap is still selected from, one byte past it is refused with
    // the number. The sizes are spelled out rather than written as the constant,
    // so a mutated constant cannot move the test with it.
    #[test]
    fn an_event_stream_that_never_answers_is_bounded_and_named() {
        const CAP: usize = 4 * 1024 * 1024;
        let frame = "data: {\"id\":1,\"result\":{}}\n\n";
        // A comment line pads the stream to an exact size; the SSE parser skips it.
        let padded_to = |total: usize| {
            let mut text = String::from(": ");
            text.push_str(&"x".repeat(total - 3));
            text.push('\n');
            text
        };

        // Exactly at the cap, with our frame at the end: allowed, and selected from.
        let mut at_cap = padded_to(CAP - frame.len());
        at_cap.push_str(frame);
        assert_eq!(at_cap.len(), CAP);
        let (mut ok, _) = client(vec![sse(200, vec![at_cap])]);
        let listed = ok
            .list_tools()
            .expect_err("the frame carries a result with no tools array");
        assert!(
            listed.contains("without a tools array"),
            "the frame at the cap was read and selected from: {listed}"
        );

        // Exactly at the cap with **no** answer: still inside the bound, so the
        // failure is the missing reply, not the budget.
        let (mut at_cap_silent, _) = client(vec![sse(200, vec![padded_to(CAP)])]);
        let silent = at_cap_silent.list_tools().expect_err("nothing answered");
        assert!(
            silent.contains("without our response"),
            "the cap itself is allowed: {silent}"
        );

        // One byte past it: refused, and the message names the bound.
        let (mut past_limit, _) = client(vec![sse(200, vec![padded_to(CAP + 1)])]);
        let error = past_limit
            .list_tools()
            .expect_err("an unbounded stream is abandoned");
        assert!(
            error.contains("more than 4 MiB"),
            "the failure names the bound: {error}"
        );
    }

    // Verifies: gh #645 - one body read asks for at most 64 KiB. The capability
    // returns what is available (so this is an upper bound, never a wait), and a
    // read size that drifted would tie the guest's liveness to the transport's
    // buffering.
    #[test]
    fn one_body_read_asks_for_at_most_64_kib() {
        let (mut client, _sent, reads) = script(vec![json(
            200,
            r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#,
        )]);
        client.list_tools().expect("listing");
        let reads = reads.lock().expect("reads").clone();
        assert!(!reads.is_empty(), "at least one read happened: {reads:?}");
        assert!(
            reads.iter().all(|max| *max == 65_536),
            "every read asks for the transport's bound, never more: {reads:?}"
        );
    }

    // Verifies: gh #645 - a `404` answering a **notification** is named, and the
    // session id is dropped so nothing is stamped with it again: the same rule the
    // request path has, and the one the bridge's `notify` follows. A notification
    // is never replayed into a session the server has forgotten.
    #[test]
    fn a_notification_answered_404_drops_the_session_and_is_named() {
        let mut minted = json(
            200,
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}"#,
        );
        minted
            .headers
            .push(("Mcp-Session-Id".to_string(), "old".to_string()));
        let (mut forgetting, sent) = client(vec![minted, json(404, "{}")]);
        let error = forgetting
            .initialize()
            .expect_err("the notification did not land");
        assert!(
            error.contains("no longer recognizes the session"),
            "{error}"
        );
        let sent = sent.lock().expect("sent");
        assert_eq!(sent.len(), 2, "no retry: {:?}", method_of(&sent[1].2));

        // With no session at all, a 404 is just an unexpected answer - it must not
        // be dressed up as a forgotten session the client never had.
        let (mut sessionless, _) = client(vec![json(404, "{}")]);
        let error = sessionless
            .notify("notifications/cancelled")
            .expect_err("the server refused the notification");
        assert!(
            error.contains("answered the notification with 404"),
            "a 404 before any session is named as the answer it was: {error}"
        );
        assert!(!error.contains("no longer recognizes"), "{error}");
    }

    // Verifies: gh #645 - an SSE frame split across reads is reassembled, and the
    // answer is taken from the frame carrying our id (a streamable server may
    // answer in one frame and hold the stream open).
    #[test]
    fn an_sse_frame_split_across_reads_is_reassembled() {
        // Four bytes per chunk, exactly like a server writing in 4-byte pieces.
        // This row calls `list_tools` first, so its id is 1.
        let whole = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[]}}\n\n";
        let mut chunks: Vec<String> = Vec::new();
        for piece in whole.as_bytes().chunks(4) {
            chunks.push(String::from_utf8(piece.to_vec()).expect("ascii"));
        }
        let (mut client, _sent) = client(vec![
            sse(200, chunks),
            // A second frame the server sends after ours: it must be ignored,
            // because the read stops at our id's frame.
            sse(
                200,
                vec![
                    "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}\n\n"
                        .to_string(),
                ],
            ),
        ]);
        let tools = client.list_tools().expect("the split frame reassembles");
        assert!(tools.is_empty());
    }

    // Verifies: gh #734 - the guest sends the negotiated protocol version on
    // every message after initialize, never on the initialize request.
    #[test]
    fn the_guest_names_the_protocol_version() {
        let (mut client, sent) = client(vec![
            json(
                200,
                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26"}}"#,
            ),
            json(202, ""),
            json(
                200,
                r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo"}]}}"#,
            ),
        ]);
        client.initialize().expect("handshake");
        assert_eq!(client.list_tools().expect("listing").len(), 1);
        let sent = sent.lock().expect("sent");
        let version = |index: usize| {
            sent[index]
                .1
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("mcp-protocol-version"))
                .map(|(_, value)| value.clone())
        };
        assert_eq!(
            version(0),
            None,
            "initialize does not carry the version yet"
        );
        assert_eq!(version(1).as_deref(), Some("2025-03-26"));
        assert_eq!(version(2).as_deref(), Some("2025-03-26"));
    }

    // Verifies: gh #734 - a ping from the server is answered with an empty
    // result under the same id while the call still returns its own result.
    #[test]
    fn the_guest_answers_a_ping() {
        let ping = "data: {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n\n";
        let result = "data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[]}}\n\n";
        let (mut client, sent) = client(vec![
            json(
                200,
                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}"#,
            ),
            json(202, ""),
            sse(200, vec![ping.to_string(), result.to_string()]),
        ]);
        client.initialize().expect("handshake");
        assert!(client.list_tools().expect("listing").is_empty());
        let sent = sent.lock().expect("sent");
        let answered = sent.iter().any(|(_, _, body)| {
            let Ok(value) = serde_json::from_str::<Value>(body) else {
                return false;
            };
            value.get("id") == Some(&serde_json::json!(2))
                && value.get("result") == Some(&serde_json::json!({}))
                && value.get("method").is_none()
        });
        assert!(answered, "the ping reply was posted: {sent:?}");
    }

    // Verifies: gh #734 - the guest reads every tools/list page.
    #[test]
    fn the_guest_reads_every_page() {
        let (mut client, sent) = client(vec![
            json(
                200,
                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}"#,
            ),
            json(202, ""),
            json(
                200,
                r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"t1"}],"nextCursor":"c2"}}"#,
            ),
            json(
                200,
                r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"t2"}],"nextCursor":"c3"}}"#,
            ),
            json(
                200,
                r#"{"jsonrpc":"2.0","id":4,"result":{"tools":[{"name":"t3"}]}}"#,
            ),
        ]);
        client.initialize().expect("handshake");
        let tools = client.list_tools().expect("all pages");
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, vec!["t1", "t2", "t3"]);
        let sent = sent.lock().expect("sent");
        let cursors: Vec<Option<String>> = sent
            .iter()
            .filter(|(_, _, body)| method_of(body) == "tools/list")
            .map(|(_, _, body)| {
                serde_json::from_str::<Value>(body)
                    .ok()
                    .and_then(|value| value["params"]["cursor"].as_str().map(str::to_string))
            })
            .collect();
        assert_eq!(
            cursors,
            vec![None, Some("c2".to_string()), Some("c3".to_string())]
        );
    }
}
