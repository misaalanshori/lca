//! The MCP wire-protocol kit (gh #53 phase 2): the streamable-HTTP envelope,
//! the JSON-RPC response selector, and the framing helper both transports
//! share. Pure functions over plain values - no transport, no I/O - so the
//! stdio session, the HTTP session, and the extension host's guest client
//! decode identically (gh #645 phase 2 moved it here from `lca-mcp`, which a
//! WASM guest cannot link).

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
        "protocolVersion": "2025-11-25",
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

/// Pick our response out of one envelope: the message carrying our
/// id. A JSON-RPC error for our id is the server's answer, not
/// transport noise: it returns as an error.
pub fn select_response(
    messages: &[serde_json::Value],
    id: u64,
) -> Result<serde_json::Value, String> {
    // gh #336: remembered rather than returned, so a reply we can attribute wins
    // over an error we cannot.
    let mut unattributed: Option<String> = None;
    for message in messages {
        match dispatch(message) {
            Dispatch::Notification | Dispatch::Foreign => continue,
            // A null-id error is a *fallback* answer, not a competitor: if our
            // own reply is in the same envelope, that reply is the answer and the
            // unattributable error is somebody else's noise. Scanning for it
            // after the loop (what the first #336 fix did) is what keeps this
            // precedence; taking it inline would let a server's parse-error
            // chatter shadow the result we actually asked for.
            Dispatch::UnattributedError(error) => unattributed = Some(error),
            Dispatch::Answer(got, Reply::Result(result)) if got == id => return Ok(result),
            Dispatch::Answer(got, Reply::Error(error)) if got == id => return Err(error),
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

/// Whether a JSON-RPC message is a server notification (an ordinary
/// `method`-bearing message with no `id`), which every MCP server is
/// free to interleave with replies.
pub fn is_notification(message: &serde_json::Value) -> bool {
    message.get("method").is_some() && message.get("id").is_none()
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
    /// `method`, no `id`: server chatter, belongs to nobody.
    Notification,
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
}
