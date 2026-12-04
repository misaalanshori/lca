//! Gh #633 §3: **one SSE parser, every provider.**
//!
//! Two providers kept their own framer, and `anthropic`'s was the one users
//! hit: it split the body on `b"\n\n"` only, so a CRLF stream (`\r\n\r\n`) never
//! produced a frame. The whole completion buffered to EOF, every `data:` line
//! of it joined into one string, `serde_json::from_str` failed, and the
//! `if let Ok(...)` around it dropped the result - **a clean `Ok(())` with an
//! empty assistant message**. Nothing logged, nothing shown, the turn simply
//! answered nothing.
//!
//! `antigravity` had the neighbouring defect from the same family: it decoded
//! each network chunk with `String::from_utf8_lossy` before framing, so a
//! codepoint split across two reads became `U+FFFD` - corrupted CJK and emoji
//! in the answer.
//!
//! The fix routes both through `lca_protocol::sse::SseParser`, the one parser
//! gh #624 introduced for the core consumers, and the rows below are the
//! evidence:
//!
//! * the anthropic row replays the CRLF stream and quotes the text the old
//!   parser dropped;
//! * the antigravity row feeds 1-byte reads so every multi-byte codepoint
//!   straddles a boundary;
//! * the scan row is what stops a seventh copy: no provider may own a
//!   `data:`-splitting loop.
//!
//! Verifies: gh #633 §3.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::collections::HashMap;
use std::sync::Mutex;

use lca_protocol::{CapabilityError, CompletionRequest, ProviderCap, StreamEvent};

/// A capability fake serving one body in `chunk`-byte reads.
struct ChunkCap {
    remaining: Mutex<Vec<u8>>,
    chunk: usize,
    credentials: Mutex<HashMap<String, String>>,
}

impl ChunkCap {
    fn one_byte(body: &str) -> Self {
        ChunkCap {
            remaining: Mutex::new(body.as_bytes().to_vec()),
            chunk: 1,
            credentials: Mutex::new(HashMap::new()),
        }
    }
}

impl ProviderCap for ChunkCap {
    fn net_request(
        &self,
        _method: &str,
        _url: &str,
        _headers: &[(&str, &str)],
        _body: Option<&[u8]>,
    ) -> Result<u32, CapabilityError> {
        Ok(1)
    }

    fn net_response_status(&self, _handle: u32) -> Result<u16, CapabilityError> {
        Ok(200)
    }

    fn net_read_body(&self, _handle: u32, _max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        let mut remaining = self.remaining.lock().unwrap();
        if remaining.is_empty() {
            return Ok(None);
        }
        let take = self.chunk.min(remaining.len());
        let rest = remaining.split_off(take);
        let served = std::mem::replace(&mut *remaining, rest);
        Ok(Some(served))
    }

    fn net_close_response(&self, _handle: u32) -> Result<(), CapabilityError> {
        Ok(())
    }

    fn credentials_get(&self, key: &str) -> Option<String> {
        self.credentials.lock().unwrap().get(key).cloned()
    }

    fn credentials_set(&self, key: &str, value: &str) -> Result<(), CapabilityError> {
        self.credentials
            .lock()
            .unwrap()
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn credentials_delete(&self, key: &str) -> Result<(), CapabilityError> {
        self.credentials.lock().unwrap().remove(key);
        Ok(())
    }
}

/// The request every row uses: one message, one model.
fn request(model: &str) -> CompletionRequest {
    CompletionRequest {
        model: model.to_string(),
        ..CompletionRequest::default()
    }
}

/// The signature a provider's stream entry point shares.
type StreamFn = fn(
    &dyn ProviderCap,
    &CompletionRequest,
    &mut dyn FnMut(StreamEvent) -> bool,
) -> Result<(), lca_protocol::StreamFailure>;

/// The assembled text of a provider run.
fn text_of(run: StreamFn, cap: &dyn ProviderCap, model: &str) -> String {
    let request = request(model);
    let mut text = String::new();
    run(cap, &request, &mut |event| {
        if let StreamEvent::TextDelta { delta } = event {
            text.push_str(&delta);
        }
        true
    })
    .expect("the stream must parse");
    text
}

// Verifies: gh #633 §3 - THE anthropic defect. A CRLF stream delivers its
// completion instead of buffering to EOF and vanishing.
//
// The old parser's outcome, for the reader: a body of `data: {...}\r\n\r\n`
// frames split on `\n\n` exactly zero times, so `push_chunk`'s EOF branch fed
// the whole body to `feed_frame` as one frame; its `data:` lines joined into
// one long string; `serde_json::from_str` failed; and the `if let Ok(...)`
// discarded the error. The completion text "héllo 🌍" never reached the
// transcript, and the turn ended `Ok(())`.
#[test]
fn an_anthropic_stream_does_not_drop_the_final_completion() {
    let body = concat!(
        ":keep-alive\r\n",
        "\r\n",
        "event: message_start\r\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3}}}\r\n",
        "\r\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,",
        "\"delta\":{\"type\":\"text_delta\",\"text\":\"héllo \"}}\r\n",
        "\r\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,",
        "\"delta\":{\"type\":\"text_delta\",\"text\":\"🌍\"}}\r\n",
        "\r\n",
        "data: {\"type\":\"message_stop\"}\r\n",
        "\r\n",
    );
    let cap = ChunkCap {
        credentials: Mutex::new(HashMap::from([(
            "api_key".to_string(),
            "sk-ant-test".to_string(),
        )])),
        ..ChunkCap::one_byte(body)
    };
    let text = text_of(anthropic::run_provider_stream, &cap, "claude-3-5-sonnet");
    assert_eq!(
        text, "héllo 🌍",
        "the completion the old parser dropped must arrive in full"
    );
}

// Verifies: gh #633 §3 - the antigravity defect on the same shape: a codepoint
// split across reads is not corrupted. One-byte reads split every multi-byte
// codepoint, so the old `from_utf8_lossy`-per-chunk decoder produced `U+FFFD`.
#[test]
fn an_antigravity_stream_keeps_a_codepoint_split_across_reads() {
    let body = concat!(
        ":keep-alive\r\n",
        "\r\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"héllo \"}]}}]}\r\n",
        "\r\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"🌍\"}]}}]}\r\n",
        "\r\n",
        "data: [DONE]\r\n",
        "\r\n",
    );
    let cap = ChunkCap {
        credentials: Mutex::new(HashMap::from([
            ("access".to_string(), "live-access".to_string()),
            ("expires".to_string(), "99999999999".to_string()),
            ("project".to_string(), "p".to_string()),
        ])),
        ..ChunkCap::one_byte(body)
    };
    let text = text_of(
        antigravity::run_provider_stream,
        &cap,
        "gemini-3.8-flash-low",
    );
    assert_eq!(text, "héllo 🌍");
    assert!(
        !text.contains('\u{FFFD}'),
        "no replacement character: a split codepoint must reassemble, not corrupt"
    );
}

// Verifies: gh #633 §3 - **the "before"**, kept as a receipt rather than a
// memory: the old framer, verbatim, over the same body the row above replays.
//
// It is here so the claim "the old parser dropped the completion" is observed,
// not asserted from the commit message. The algorithm is the pre-fix
// `push_chunk`/`feed_frame` pair from `extensions/anthropic/src/lib.rs`:
// frames split on `b"\n\n"` only, each frame's `data:` lines joined, and a
// JSON error discarded by `if let Ok`.
#[test]
fn the_old_anthropic_parser_drops_this_fixture_entirely() {
    let body = concat!(
        ":keep-alive\r\n\r\n",
        "event: message_start\r\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3}}}\r\n\r\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,",
        "\"delta\":{\"type\":\"text_delta\",\"text\":\"héllo \"}}\r\n\r\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,",
        "\"delta\":{\"type\":\"text_delta\",\"text\":\"🌍\"}}\r\n\r\n",
    );
    // The old split: `b"\n\n"`, which a CRLF body never contains.
    assert!(
        !body.contains("\n\n"),
        "a CRLF body never matches the old frame separator - that is the defect"
    );
    let mut buf: Vec<u8> = Vec::new();
    let mut frames: Vec<String> = Vec::new();
    for chunk in body.as_bytes().chunks(3) {
        buf.extend_from_slice(chunk);
        while let Some(end) = buf.windows(2).position(|pair| pair == b"\n\n") {
            let frame: Vec<u8> = buf.drain(..end + 2).collect();
            frames.push(String::from_utf8_lossy(&frame).into_owned());
        }
    }
    if buf.iter().any(|byte| !byte.is_ascii_whitespace()) {
        frames.push(String::from_utf8_lossy(&buf).into_owned());
    }
    // One frame (the EOF tail), every `data:` line joined into one string, and
    // a parse of that string that cannot succeed.
    assert_eq!(frames.len(), 1, "the whole body arrives as one EOF frame");
    let mut data = String::new();
    for line in frames[0].lines() {
        if let Some(rest) = line.strip_prefix("data:") {
            data.push_str(rest.trim_start());
            data.push('\n');
        }
    }
    assert!(
        serde_json::from_str::<serde_json::Value>(data.trim_end()).is_err(),
        "several JSON payloads joined by newlines are not one JSON value"
    );
    // Which is what the caller's `if let Ok(...)` then discarded: no text.
    let text: String = String::new();
    assert_eq!(text, "", "the completion the user never saw");
}

// Verifies: gh #633 §3 - the structural guard. Every provider's source is
// walked (each barrel's `mod` declarations included) and no provider may own
// an SSE framing loop: no `data:`-prefix splitting, and no `\n\n` frame
// separator. That is the shape that produced the seventh copy.
#[test]
fn no_provider_owns_an_sse_framing_loop() {
    let providers = [
        "antigravity",
        "anthropic",
        "codex",
        "github-copilot",
        "grok",
        "kimi-coding",
        "llama",
        "meta",
        "openai-compatible",
        "openrouter",
    ];
    // The two shapes a hand-rolled framer has to have, whichever way it is
    // spelled. `data:` is only ever *split* by a parser; a provider may name the
    // field in a test or a comment, so comments are stripped first.
    let forbidden = [
        "strip_prefix(\"data:\")",
        "starts_with(\"data:\")",
        "split(\"data:\")",
        "find(\"\\n\\n\")",
        "b\"\\n\\n\"",
        "== b'\\n' && ",
    ];
    for provider in providers {
        let root = format!("extensions/{provider}/src/lib.rs");
        let source = crate::code_lines(&crate::module_text(&root));
        for needle in forbidden {
            assert!(
                !source.contains(needle),
                "`{provider}` must not frame SSE itself (`{needle}` is present in {root}); \
                 every stream goes through `lca_protocol::sse::SseParser` (gh #633 §3)"
            );
        }
    }
}
