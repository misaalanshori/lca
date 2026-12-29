//! The MCP wire-protocol kit (gh #53 phase 2): the streamable-HTTP envelope,
//! the JSON-RPC response selector, and the framing helper both transports
//! share. Pure functions over plain values - no transport, no I/O - so the
//! stdio session, the HTTP session, and the extension host's guest client
//! decode identically (gh #645 phase 2 moved it here from `lca-mcp`, which a
//! WASM guest cannot link).

/// The revision LCA offers in `initialize` (gh #734).
pub const OFFERED_VERSION: &str = "2025-11-25";
/// The revisions LCA has been written against (gh #734).
pub const KNOWN_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The version in an `initialize` result. `None` when it is missing, not text,
/// empty, longer than 32 characters, or has a character outside visible ASCII:
/// it goes into a header.
pub fn negotiated_version(result: &serde_json::Value) -> Option<String> {
    let version = result.get("protocolVersion")?.as_str()?;
    if version.is_empty() || version.len() > 32 || !version.chars().all(|ch| ch.is_ascii_graphic())
    {
        return None;
    }
    Some(version.to_string())
}

/// The answer to a request from the server (gh #734): a ping gets an empty
/// result, and every other method is refused as method not found.
pub fn server_reply(id: &serde_json::Value, method: &str) -> serde_json::Value {
    if method == "ping" {
        return serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {},
        });
    }
    let shown: String = method.chars().take(100).collect();
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32601,
            "message": format!("Method not found: {shown}"),
        },
    })
}

/// The most list pages one client reads before saying the list was cut (gh #734).
pub const MAX_LIST_PAGES: usize = 50;

/// A paged list read to its end or its stop (gh #734).
#[derive(Debug, Clone, PartialEq)]
pub struct Pages {
    /// Every page that was read, in order.
    pub pages: Vec<serde_json::Value>,
    /// Why the list stopped early, when it did.
    pub cut: Option<String>,
}

/// Read a paged list (gh #734). `page` gets the cursor to send; `None` is the
/// first page. An error on the first page is the error of the whole list; an
/// error on a later page keeps what was read and names the page in `cut`.
pub fn read_pages(
    empty_ends: bool,
    mut page: impl FnMut(Option<&str>) -> Result<serde_json::Value, String>,
) -> Result<Pages, String> {
    let mut pages = Vec::new();
    let mut used = std::collections::BTreeSet::new();
    let mut cursor: Option<String> = None;
    loop {
        let result = match page(cursor.as_deref()) {
            Ok(result) => result,
            Err(err) if pages.is_empty() => return Err(err),
            Err(err) => {
                let page_number = pages.len() + 1;
                let detail: String = err.chars().take(200).collect();
                return Ok(Pages {
                    pages,
                    cut: Some(format!("page {page_number} failed: {detail}")),
                });
            }
        };
        let next = result
            .get("nextCursor")
            .and_then(|cursor| cursor.as_str())
            .filter(|cursor| !empty_ends || !cursor.is_empty())
            .map(str::to_string);
        pages.push(result);
        let Some(next) = next else {
            return Ok(Pages { pages, cut: None });
        };
        if used.contains(&next) {
            return Ok(Pages {
                pages,
                cut: Some("the server repeated a page marker".to_string()),
            });
        }
        if pages.len() >= MAX_LIST_PAGES {
            return Ok(Pages {
                pages,
                cut: Some("stopped after 50 pages".to_string()),
            });
        }
        used.insert(next.clone());
        cursor = Some(next);
    }
}

/// The `initialize` params both transports send (gh #596).
///
/// One function, because a capability declared by one transport and not the
/// other is a drift no single row can see. The capabilities map is
/// deliberately empty: LCA does not implement `sampling`, `roots` or
/// `prompts`, and advertising one would invite a server to send work the
/// client never honours. `prompts` is a deliberate omission (`docs/mcp.md`);
/// `tests/regressions/596-mcp-prompts-not-surfaced.rs` pins its absence.
pub fn initialize_params() -> serde_json::Value {
    serde_json::json!({
        "protocolVersion": OFFERED_VERSION,
        "capabilities": {},
        "clientInfo": {"name": "lca", "version": env!("CARGO_PKG_VERSION")},
    })
}

/// Split one SSE body into its JSON messages: `data:` lines form one
/// message per blank-separated event, `:` comments never do.
pub fn parse_sse_messages(body: &str) -> Vec<serde_json::Value> {
    // Gh #624 §2: the same parser the provider kits use, so an MCP server's
    // CRLF or multi-line frame decodes exactly like a completion's.
    let mut parser = crate::sse::SseParser::new();
    let mut frames = Vec::new();
    parser.feed(body.as_bytes(), &mut |frame| frames.push(frame));
    if let crate::sse::Tail::Frame(frame) = parser.finish() {
        frames.push(frame);
    }
    frames
        .into_iter()
        .filter_map(|frame| serde_json::from_str(&frame.data).ok())
        .collect()
}

/// Our reply out of one envelope. `Err` is a transport problem; an error the server
/// sent for our id is `Ok(Reply::Error(…))`.
pub fn select_reply(messages: &[serde_json::Value], id: u64) -> Result<Reply, String> {
    // gh #336: remembered rather than returned, so a reply we can attribute wins
    // over an error we cannot.
    let mut unattributed: Option<String> = None;
    for message in messages {
        match dispatch(message) {
            Dispatch::Notification | Dispatch::Foreign | Dispatch::Request { .. } => continue,
            // A null-id error is a *fallback* answer, not a competitor: if our
            // own reply is in the same envelope, that reply is the answer and the
            // unattributable error is somebody else's noise. Scanning for it
            // after the loop (what the first #336 fix did) is what keeps this
            // precedence; taking it inline would let a server's parse-error
            // chatter shadow the result we actually asked for.
            Dispatch::UnattributedError(error) => unattributed = Some(error),
            Dispatch::Answer(got, Reply::Result(result)) if got == id => {
                return Ok(Reply::Result(result));
            }
            Dispatch::Answer(got, Reply::Error(error)) if got == id => {
                return Ok(Reply::Error(error));
            }
            // gh #291: in a batch, another id is just another conversation on
            // the same envelope; the stdio demultiplexer is where it is
            // dropped (gh #632).
            Dispatch::Answer(..) => continue,
        }
    }
    // gh #336: a null-id error *is* the answer when nothing attributable is in
    // the envelope. It is the server telling us why it refused, and "answered
    // without our response" would be a guess where the server had spoken.
    if let Some(error) = unattributed {
        return Err(error);
    }
    Err(format!(
        "MCP server answered without our response (id {id})"
    ))
}

/// Pick our response out of one envelope: a result is `Ok`, a JSON-RPC error is `Err`.
pub fn select_response(
    messages: &[serde_json::Value],
    id: u64,
) -> Result<serde_json::Value, String> {
    match select_reply(messages, id)? {
        Reply::Result(result) => Ok(result),
        Reply::Error(error) => Err(error),
    }
}

/// Whether a JSON-RPC message is a server notification (an ordinary
/// `method`-bearing message with no `id`, or a null one, gh #734), which every
/// MCP server is free to interleave with replies.
pub fn is_notification(message: &serde_json::Value) -> bool {
    message.get("method").is_some() && message.get("id").is_none_or(serde_json::Value::is_null)
}

/// A reply for our id: either the result, or the JSON-RPC error the
/// server answered with.
///
/// The two are distinct on purpose (gh #291). A JSON-RPC error for our
/// id is a *legitimate answer* — `resources/templates/list` being
/// unimplemented arrives this way and means "no templates", not a
/// failure. A transport problem (bad JSON, EOF, a desynced id) is a
/// `Err` and must never be read as an empty success. Collapsing them
/// would let a desynchronized stream look like an empty listing.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// The `result` member.
    Result(serde_json::Value),
    /// The `error` member, already formatted the way the host reports it.
    Error(String),
}

/// Who one received message belongs to, decided without knowing who is
/// waiting (gh #632).
///
/// This is the whole id rule, in one function, because both transports read it:
/// the stdio reader uses it to route a line to a [`Dispatch::Answer`]'s waiter,
/// and the HTTP envelope selector uses the same arms over a batch. A rule that
/// lived twice would be a rule that could drift.
#[derive(Debug, Clone, PartialEq)]
pub enum Dispatch {
    /// `method`, with no id or a null id: server chatter, belongs to nobody.
    Notification,
    /// A request FROM the server (`method` and a non-null id, gh #734): the ids
    /// are separate in each direction, so this is never one of our answers.
    Request {
        /// The id the server chose, of whatever JSON type it sent.
        id: serde_json::Value,
        /// The method the server asked for.
        method: String,
    },
    /// A reply for this id, carrying either the result or the server's error.
    Answer(u64, Reply),
    /// A JSON-RPC error carrying `"id": null`: the server's answer to a request
    /// it could not identify (gh #336). Attributable to nobody, which is why it
    /// is its own arm rather than folded into [`Dispatch::Foreign`].
    UnattributedError(String),
    /// An id that answers nobody: absent, null without an error, or not a
    /// number.
    Foreign,
}

/// Classify one message. See [`Dispatch`].
pub fn dispatch(message: &serde_json::Value) -> Dispatch {
    if is_notification(message) {
        return Dispatch::Notification;
    }
    if let Some(method) = message.get("method") {
        return Dispatch::Request {
            id: message
                .get("id")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
            method: method.as_str().unwrap_or_default().to_string(),
        };
    }
    // gh #336: a JSON-RPC error the server could not attach to an id.
    //
    // Per JSON-RPC 2.0 a server that cannot parse the request id - or any
    // transport-level failure (parse error, internal error, overloaded) -
    // answers with `"id": null`. That is a *protocol-level answer to our
    // request*, not a missing reply and not somebody else's: the server is
    // telling us why it refused, and dropping it leaves the caller with LCA's
    // guess instead of the server's diagnosis.
    if message.get("id").is_some_and(serde_json::Value::is_null)
        && let Some(error) = message.get("error")
    {
        return Dispatch::UnattributedError(format!("MCP server errored: {error}"));
    }
    let Some(id) = message.get("id").and_then(|found| found.as_u64()) else {
        // A message with a `method` and no `id` returned above as a
        // notification, so this arm only sees interstitial messages.
        return Dispatch::Foreign;
    };
    Dispatch::Answer(id, reply_from(message))
}

/// The reply one message carries: its `error` member, its `result` member, or a
/// named refusal (our id with neither member is not a legitimately empty
/// answer).
fn reply_from(message: &serde_json::Value) -> Reply {
    if let Some(error) = message.get("error") {
        return Reply::Error(format!("MCP server errored: {error}"));
    }
    match message.get("result").cloned() {
        Some(result) => Reply::Result(result),
        None => Reply::Error(format!("MCP server answered without a result: {message}")),
    }
}

/// The EOF message a transport reports when a server closes its output before
/// answering. Shared so the stdio reader and the HTTP exchange name it
/// identically.
pub const EOF_WITHOUT_REPLY: &str = "MCP server closed its stdout";

/// Decode standard base64 (MCP `blob` content). Whitespace refused;
/// padding required in the last quantum, like every strict decoder.
pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut values = Vec::with_capacity(text.len());
    for byte in text.bytes() {
        if byte == b'=' {
            values.push(64);
            continue;
        }
        let Some(value) = ALPHABET.iter().position(|digit| *digit == byte) else {
            return Err("bad base64 character".to_string());
        };
        values.push(value);
    }
    if values.len() % 4 != 0 {
        return Err("bad base64 length".to_string());
    }
    let mut out = Vec::with_capacity(values.len() / 4 * 3);
    for quantum in values.chunks(4) {
        let pad = quantum
            .iter()
            .rev()
            .take_while(|digit| **digit == 64)
            .count();
        if pad > 2 {
            return Err("bad base64 padding".to_string());
        }
        let digits: Vec<usize> = quantum
            .iter()
            .map(|digit| if *digit == 64 { 0 } else { *digit })
            .collect();
        let triple = (digits[0] << 18) | (digits[1] << 12) | (digits[2] << 6) | digits[3];
        out.push((triple >> 16) as u8);
        if pad < 2 {
            out.push((triple >> 8) as u8);
        }
        if pad < 1 {
            out.push(triple as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    //! gh #336 + gh #632: how one received message is classified.
    //!
    //! The classification is the whole id rule, and both transports read it, so
    //! these rows are over `dispatch` (one message) and `select_response` (one
    //! batch). The gh #632 change: a foreign id is *another conversation*, not a
    //! desync - the stdio reader drops it (pinned in `stdio_session_tests`), and
    //! the envelope selector ignores it, so a stray reply can no longer be handed
    //! to whichever waiter happens to be waiting.

    use super::*;

    fn parse(line: &str) -> serde_json::Value {
        serde_json::from_str(line).expect("test json")
    }

    fn null_error() -> &'static str {
        r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}"#
    }

    // Verifies: gh #336 - the stdio path surfaces the server's own error instead
    // of inventing a desync. This is the row that would have caught the gap the
    // first fix left.
    #[test]
    fn the_stdio_path_surfaces_a_null_id_error_verbatim() {
        match dispatch(&parse(null_error())) {
            Dispatch::UnattributedError(error) => {
                assert!(
                    error.contains("Parse error"),
                    "the server's message crosses intact: {error}"
                );
                assert!(error.contains("-32700"), "and so does its code: {error}");
                assert!(
                    !error.contains("without an id"),
                    "the desync text must not be used for a server that answered: {error}"
                );
            }
            other => panic!("a null-id error is unattributable, got {other:?}"),
        }
    }

    // Verifies: gh #336 design point 4 - the payload is verbatim, not
    // reinterpreted (#159's precedent). A long, odd message and an unusual code
    // both survive byte-for-byte inside LCA's context.
    #[test]
    fn the_error_payload_crosses_verbatim() {
        let long = "a".repeat(600);
        let script = format!(
            r#"{{"jsonrpc":"2.0","id":null,"error":{{"code":-32099,"message":"{}"}}}}"#,
            long
        );
        let Dispatch::UnattributedError(error) = dispatch(&parse(&script)) else {
            panic!("a null-id error is unattributable");
        };
        assert!(error.contains(&long), "a 600-byte message is not truncated");
        assert!(error.contains("-32099"), "an unusual code is preserved");
        // The server's JSON is not re-encoded or re-worded: the object arrives as
        // it was sent.
        assert!(
            error.contains(r#""code":-32099"#) && error.contains(r#""message":"aaa"#),
            "the payload is the server's own JSON, not a re-serialization: {error}"
        );
    }

    // Verifies: gh #291 - a notification belongs to nobody: it is its own arm,
    // never an answer.
    #[test]
    fn a_notification_belongs_to_nobody() {
        assert_eq!(
            dispatch(&parse(
                r#"{"jsonrpc":"2.0","method":"notifications/message","params":{}}"#
            )),
            Dispatch::Notification
        );
    }

    // Verifies: gh #632 - a numeric id that is not ours is a message for somebody
    // else, classified as such: the stdio reader drops it and the envelope
    // selector continues. The old "desynchronized" verdict claimed a broken
    // stream for a server that was merely answering another call.
    #[test]
    fn a_foreign_id_belongs_to_another_conversation() {
        assert_eq!(
            dispatch(&parse(r#"{"jsonrpc":"2.0","id":99,"result":{}}"#)),
            Dispatch::Answer(99, Reply::Result(serde_json::json!({})))
        );
        // `select_response` ignores it and finds ours elsewhere in the batch.
        let envelope = vec![
            parse(r#"{"jsonrpc":"2.0","id":99,"result":{"other":true}}"#),
            parse(r#"{"jsonrpc":"2.0","id":3,"result":{"v":1}}"#),
        ];
        assert_eq!(
            select_response(&envelope, 3).expect("our reply"),
            serde_json::json!({"v": 1})
        );
    }

    // Verifies: gh #336 - a null-id error does not consume a *later* good reply,
    // and our own reply in the same envelope still wins on the SSE selector.
    //
    // This is the precedence the first fix got right and my first attempt at the
    // shared variant broke: taking the unattributed error inline let it shadow a
    // result in the same envelope.
    #[test]
    fn our_own_reply_wins_over_a_null_id_error() {
        let envelope = parse_sse_messages(
            "data: {\"id\":null,\"error\":{\"code\":-32603,\"message\":\"Internal error\"}}\n\n\
             data: {\"id\":5,\"result\":{\"ok\":true}}\n\n",
        );
        assert_eq!(
            select_response(&envelope, 5).expect("our result wins"),
            serde_json::json!({"ok": true})
        );
    }

    // Verifies: gh #336 - the normal success path is untouched.
    #[test]
    fn the_success_path_is_unchanged() {
        assert_eq!(
            dispatch(&parse(r#"{"jsonrpc":"2.0","id":3,"result":{"v":1}}"#)),
            Dispatch::Answer(3, Reply::Result(serde_json::json!({"v": 1})))
        );
        let envelope = parse_sse_messages("data: {\"id\":3,\"result\":{\"v\":1}}\n\n");
        assert_eq!(
            select_response(&envelope, 3).expect("a result"),
            serde_json::json!({"v": 1})
        );
    }

    // Verifies: gh #336 - an *error for our own id* is still its own answer, and
    // is not confused with the unattributable kind. The two carry different text
    // shapes and both must keep working (gh #291 draws this line).
    #[test]
    fn an_error_for_our_id_is_still_attributed() {
        let Dispatch::Answer(id, Reply::Error(text)) = dispatch(&parse(
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"no such method"}}"#,
        )) else {
            panic!("our error is an attributed answer");
        };
        assert_eq!(id, 2);
        assert!(text.contains("no such method"), "{text}");
        assert!(text.contains("-32601"), "{text}");
    }

    // Verifies: gh #632 - an id that is null without an error, or not a number,
    // answers nobody. It must not be attributed to a waiter by position.
    #[test]
    fn an_unusable_id_answers_nobody() {
        assert_eq!(
            dispatch(&parse(r#"{"jsonrpc":"2.0","id":null,"result":{}}"#)),
            Dispatch::Foreign
        );
        assert_eq!(
            dispatch(&parse(r#"{"jsonrpc":"2.0","id":"7","result":{}}"#)),
            Dispatch::Foreign
        );
    }

    // Verifies: gh #734 - a message carrying a method is a server request or
    // notification, never an answer, whatever JSON type its id has.
    #[test]
    fn a_message_with_a_method_is_never_an_answer() {
        for (raw, id) in [
            (
                r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#,
                serde_json::json!(3),
            ),
            (
                r#"{"jsonrpc":"2.0","id":"3","method":"ping"}"#,
                serde_json::json!("3"),
            ),
        ] {
            match dispatch(&parse(raw)) {
                Dispatch::Request { id: got, method } => {
                    assert_eq!(got, id);
                    assert_eq!(method, "ping");
                }
                other => panic!("expected a server request, got {other:?}"),
            }
        }
        assert_eq!(
            dispatch(&parse(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#)),
            Dispatch::Notification
        );
        let envelope = parse_sse_messages(
            "data: {\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"ping\"}\n\n\
             data: {\"jsonrpc\":\"2.0\",\"id\":5,\"result\":{\"ok\":true}}\n\n",
        );
        assert_eq!(
            select_response(&envelope, 5).expect("the real answer wins"),
            serde_json::json!({"ok": true})
        );
    }

    // Verifies: gh #734 - a ping from the server gets an empty result with the
    // same id, whether the id is numeric or text.
    #[test]
    fn a_ping_gets_an_empty_result() {
        for id in [serde_json::json!(3), serde_json::json!("abc")] {
            assert_eq!(
                server_reply(&id, "ping"),
                serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {}})
            );
        }
    }

    // Verifies: gh #734 - any other server request is refused with method not
    // found, and the method name is cut at 100 characters.
    #[test]
    fn an_unknown_request_is_method_not_found() {
        let reply = server_reply(&serde_json::json!(7), "sampling/createMessage");
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["error"]["code"], -32601);
        assert_eq!(
            reply["error"]["message"],
            "Method not found: sampling/createMessage"
        );
        let long = "x".repeat(150);
        let reply = server_reply(&serde_json::json!("id"), &long);
        let message = reply["error"]["message"].as_str().expect("message");
        assert_eq!(message, format!("Method not found: {}", "x".repeat(100)));
    }

    // Verifies: gh #734 - a negotiated version must be usable in a header.
    #[test]
    fn a_version_that_cannot_be_a_header_is_refused() {
        for bad in [
            serde_json::json!({}),
            serde_json::json!({"protocolVersion": 5}),
            serde_json::json!({"protocolVersion": ""}),
            serde_json::json!({"protocolVersion": "x".repeat(33)}),
            serde_json::json!({"protocolVersion": "2025 11 25"}),
            serde_json::json!({"protocolVersion": "2025-11-25\n"}),
            serde_json::json!({"protocolVersion": "2025-11-25-\u{e9}"}),
        ] {
            assert_eq!(negotiated_version(&bad), None, "{bad}");
        }
        assert_eq!(
            negotiated_version(&serde_json::json!({"protocolVersion": "2025-03-26"})),
            Some("2025-03-26".to_string())
        );
        assert_eq!(
            negotiated_version(&serde_json::json!({"protocolVersion": "x".repeat(32)})),
            Some("x".repeat(32))
        );
    }

    // Verifies: gh #734 - a failed later page keeps the pages already read and
    // names the page and error, truncated at 200 characters.
    #[test]
    fn a_failed_later_page_keeps_the_earlier_ones() {
        let long = "e".repeat(400);
        let pages = read_pages(true, |cursor| match cursor {
            None => Ok(serde_json::json!({"items": [1], "nextCursor": "next"})),
            Some("next") => Err(long.clone()),
            Some(_) => panic!("only one next page should be asked for"),
        })
        .expect("a later-page failure is a cut, not a list error");
        assert_eq!(
            pages.pages,
            vec![serde_json::json!({"items": [1], "nextCursor": "next"})]
        );
        let cut = pages.cut.expect("cut reason");
        assert!(cut.starts_with("page 2 failed: "), "{cut}");
        let detail = cut.trim_start_matches("page 2 failed: ");
        assert_eq!(detail.chars().count(), 200, "{cut}");
        let first = read_pages(true, |_| Err("first failed".to_string())).expect_err("first error");
        assert_eq!(first, "first failed");
    }

    // Verifies: gh #734 - reading stops at 50 pages and at a repeated cursor.
    #[test]
    fn fifty_pages_are_the_limit() {
        let mut calls = 0usize;
        let pages = read_pages(true, |_cursor| {
            calls += 1;
            Ok(serde_json::json!({
                "items": [calls],
                "nextCursor": format!("c{calls}"),
            }))
        })
        .expect("many pages are a cut, not an error");
        assert_eq!(pages.pages.len(), 50);
        assert_eq!(calls, 50, "page 51 is never requested");
        assert_eq!(pages.cut.as_deref(), Some("stopped after 50 pages"));

        let repeated = read_pages(true, |_| {
            Ok(serde_json::json!({"items": [], "nextCursor": "same"}))
        })
        .expect("a repeating cursor is a cut");
        assert_eq!(repeated.pages.len(), 2);
        assert_eq!(
            repeated.cut.as_deref(),
            Some("the server repeated a page marker")
        );
    }
    // Verifies: gh #755 - an error for our id is a reply, not a transport problem.
    #[test]
    fn an_error_for_our_id_is_a_reply_not_a_transport_problem() {
        let envelope = vec![parse(
            r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32601,"message":"no such method"}}"#,
        )];
        match select_reply(&envelope, 7).expect("an answered error is not transport") {
            Reply::Error(text) => assert!(text.contains("-32601"), "{text}"),
            other => panic!("expected Reply::Error, got {other:?}"),
        }
        let missing = select_reply(&envelope, 8).expect_err("no reply for our id");
        assert!(missing.contains("without our response"), "{missing}");
    }
}
