//! Gh #633 §3: **one SSE parser, every provider** - the behavioural half.
//!
//! The structural half (`tests/regressions/633-one-sse-parser.rs`) proves no
//! provider owns a `data:`-splitting loop. This target proves the thing that
//! matters to a user: each provider's stream, fed the **same canonical framing**
//! - CRLF line endings, a keep-alive comment, an `event:`-tagged chunk, a JSON
//!   payload split across two `data:` lines, and a body delivered in 3-byte
//!   reads (so a 2-byte and a 4-byte codepoint both straddle a chunk boundary) -
//!   assembles exactly the same text as a single read would.
//!
//! One row per provider, driven through the provider's real
//! `run_provider_stream` (the same entry point the host calls), not through a
//! decoder in isolation: a row that went through `SseDecoder` alone would keep
//! passing if a provider stopped using it.
//!
//! Verifies: gh #633 §3; the anthropic row additionally quotes the defect it
//! closes (the last completion dropped on a CRLF stream).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use lca_protocol::{CapabilityError, CompletionRequest, ProviderCap, StreamEvent, StreamFailure};

/// The text every row must assemble, chosen for its byte width: `é` is two
/// bytes and `🌍` is four, so a 3-byte read boundary splits both.
const TEXT: &str = "héllo 🌍";

/// A capability fake that serves one body in small reads and nothing else.
struct ServeCap {
    /// The bytes still to hand out.
    remaining: Mutex<Vec<u8>>,
    /// How many bytes each `net_read_body` returns: 3 forces codepoint splits.
    chunk: usize,
    credentials: Mutex<HashMap<String, String>>,
}

impl ServeCap {
    fn seeded(body: Vec<u8>, pairs: &[(&str, &str)]) -> Self {
        let drawer = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        ServeCap {
            remaining: Mutex::new(body),
            chunk: 3,
            credentials: Mutex::new(drawer),
        }
    }
}

impl ProviderCap for ServeCap {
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

/// The signature every provider's stream entry point shares (`openai-compatible`
/// takes its `Settings` too, so it is called from a closure instead).
type StreamFn = fn(
    &dyn ProviderCap,
    &CompletionRequest,
    &mut dyn FnMut(StreamEvent) -> bool,
) -> Result<(), StreamFailure>;

/// How a provider spells a text delta on the wire.
#[derive(Clone, Copy)]
enum Encoding {
    /// `chat/completions`: the OpenAI-shaped delta.
    Chat,
    /// The Responses API: a typed `output_text.delta` event.
    Responses,
    /// Anthropic Messages: a `content_block_delta` with a `text_delta`.
    Messages,
    /// Gemini's `streamGenerateContent`: candidate parts.
    Gemini,
}

/// One `data:` payload carrying `text`.
fn payload(encoding: Encoding, text: &str) -> String {
    match encoding {
        Encoding::Chat => format!(r#"{{"choices":[{{"delta":{{"content":"{text}"}}}}]}}"#),
        Encoding::Responses => {
            format!(r#"{{"type":"response.output_text.delta","delta":"{text}"}}"#)
        }
        Encoding::Messages => format!(
            r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"{text}"}}}}"#
        ),
        Encoding::Gemini => {
            format!(r#"{{"candidates":[{{"content":{{"parts":[{{"text":"{text}"}}]}}}}]}}"#)
        }
    }
}

/// The canonical body: every framing stress in one stream, in CRLF.
///
/// * a comment line and a blank line (`:keep-alive`) - skipped, never payload;
/// * an `event:`-tagged chunk - the name is not part of the payload;
/// * a frame whose JSON is split across two `data:` lines - joined with `\n`,
///   which is valid JSON between tokens and unparseable if the lines are read
///   one at a time;
/// * a trailing `[DONE]` that must not become text.
fn canonical_body(encoding: Encoding) -> Vec<u8> {
    let first = payload(encoding, "héllo ");
    let last = payload(encoding, "🌍");
    // Split the last payload after its opening ASCII: the join is what makes
    // this one value instead of two malformed fragments.
    let at = last.find("héllo").unwrap_or(1).max(1);
    let (head, tail) = last.split_at(at);
    format!(
        ":keep-alive\r\n\r\n\
         event: ping\r\n\r\n\
         data: {first}\r\n\r\n\
         data: {head}\r\n\
         data: {tail}\r\n\r\n\
         data: [DONE]\r\n\r\n"
    )
    .into_bytes()
}

fn request(model: &str) -> CompletionRequest {
    CompletionRequest {
        model: model.to_string(),
        ..CompletionRequest::default()
    }
}

/// Drive one provider and return the assembled text.
fn drive(cap: &dyn ProviderCap, model: &str, run: StreamFn) -> String {
    let request = request(model);
    let mut text = String::new();
    run(cap, &request, &mut |event| {
        if let StreamEvent::TextDelta { delta } = event {
            text.push_str(&delta);
        }
        true
    })
    .unwrap_or_else(|err| panic!("the stream must parse: {err}"));
    text
}

/// One row: the provider, the credentials it needs to reach a request, its
/// model id, and how it spells a delta.
struct Row {
    provider: &'static str,
    seed: &'static [(&'static str, &'static str)],
    model: &'static str,
    encoding: Encoding,
    run: StreamFn,
}

/// A far-future expiry, so no row refreshes before its stream.
const FAR: &str = "99999999999";

fn rows() -> Vec<Row> {
    vec![
        Row {
            provider: "codex",
            seed: &[
                ("access", "live-access"),
                ("account_id", "acct"),
                ("expires", FAR),
            ],
            model: "gpt-5.4-mini",
            encoding: Encoding::Responses,
            run: codex::run_provider_stream,
        },
        Row {
            provider: "grok",
            seed: &[
                ("access", "live-access"),
                ("account_id", "acct"),
                ("expires", FAR),
            ],
            model: "grok-4",
            encoding: Encoding::Responses,
            run: grok::run_provider_stream,
        },
        Row {
            provider: "anthropic",
            seed: &[("api_key", "sk-ant-test")],
            model: "claude-sonnet-5-6",
            encoding: Encoding::Messages,
            run: anthropic::run_provider_stream,
        },
        Row {
            provider: "antigravity",
            seed: &[
                ("access", "live-access"),
                ("expires", FAR),
                ("project", "p"),
            ],
            model: "gemini-3.8-flash-low",
            encoding: Encoding::Gemini,
            run: antigravity::run_provider_stream,
        },
        Row {
            provider: "kimi-coding",
            seed: &[
                ("access", "live-access"),
                ("refresh", "live-refresh"),
                ("expires", FAR),
            ],
            model: "kimi-k2-coding",
            encoding: Encoding::Chat,
            run: kimi_coding::run_provider_stream,
        },
        Row {
            provider: "github-copilot",
            seed: &[("access", "live-access"), ("expires", FAR)],
            model: "gpt-4o",
            encoding: Encoding::Chat,
            run: github_copilot::run_provider_stream,
        },
        Row {
            provider: "llama",
            seed: &[("base_url", "http://127.0.0.1:9")],
            model: "llama-3",
            encoding: Encoding::Chat,
            run: llama::run_provider_stream,
        },
        Row {
            provider: "meta",
            seed: &[("access", "live-access"), ("expires", FAR)],
            model: "muse-1",
            encoding: Encoding::Chat,
            run: meta::run_provider_stream,
        },
        Row {
            provider: "openrouter",
            // OpenRouter stores its provisioned key in the `access` slot.
            seed: &[("access", "live-key")],
            model: "openai/gpt-4o",
            encoding: Encoding::Chat,
            run: openrouter::run_provider_stream,
        },
    ]
}

// Verifies: gh #633 §3 - every provider's stream parses the canonical fixture,
// and this is the table: one row per provider, each driven through its own
// `run_provider_stream` over the same CRLF / multi-line / split-codepoint
// framing. A provider that keeps its own parser cannot pass this and the
// structural scan row together.
#[test]
fn every_provider_stream_parses_the_canonical_fixture() {
    for row in rows() {
        let body = canonical_body(row.encoding);
        let cap = ServeCap::seeded(body, row.seed);
        let text = drive(&cap, row.model, row.run);
        assert_eq!(
            text, TEXT,
            "`{}` must assemble the canonical text through the shared parser",
            row.provider
        );
    }
}

// Verifies: gh #633 §3 - `openai-compatible` is the tenth provider and reaches
// the same decoder through its own entry point, which takes `Settings`.
#[test]
fn openai_compatible_stream_parses_the_canonical_fixture() {
    let cap = ServeCap::seeded(canonical_body(Encoding::Chat), &[]);
    let settings = openai_compatible::Settings {
        base_url: "https://api.example.test/v1".to_string(),
        api_key: Some("live-key".to_string()),
        model: "gpt-4o".to_string(),
        ..Default::default()
    };
    let request = request("gpt-4o");
    let mut text = String::new();
    openai_compatible::run_provider_stream(&cap, &settings, &request, &mut |event| {
        if let StreamEvent::TextDelta { delta } = event {
            text.push_str(&delta);
        }
        true
    })
    .expect("the stream must parse");
    assert_eq!(text, TEXT);
}

// Verifies: gh #633 §3 - the fixture is only meaningful if its framing is
// actually the hard case: CRLF, a comment, an `event:` name, and a `data:`
// payload split across two lines all have to be present.
#[test]
fn the_canonical_fixture_carries_every_framing_case() {
    let body = String::from_utf8(canonical_body(Encoding::Chat)).expect("utf-8");
    assert!(body.contains("\r\n"), "CRLF line endings");
    assert!(body.contains(":keep-alive"), "a comment line");
    assert!(body.contains("event: ping"), "an event-tagged chunk");
    assert!(
        body.contains("data: {\r\ndata: "),
        "a payload genuinely split across two `data:` lines: {body}"
    );
    // The emoji's four bytes must not all arrive in one read, or the row would
    // not exercise the split-codepoint case it claims to.
    assert!(TEXT.contains('🌍') && TEXT.contains('é'));
}

// ---------------------------------------------------------------------------
// Gh #633 slice 3: the one adapter, per provider
// ---------------------------------------------------------------------------

/// One provider's stream, pulled rather than pushed: the shape the guest resource
/// uses, over the same `open_stream` the guest calls.
///
/// The four driver families are different types, so the row boxes them behind this
/// trait - which is the only place in the tree that knows there are four.
trait Pull {
    fn next_event(&mut self) -> Option<Result<StreamEvent, StreamFailure>>;
}

impl Pull for lca_subscription::ChatDriver<'_> {
    fn next_event(&mut self) -> Option<Result<StreamEvent, StreamFailure>> {
        lca_subscription::ChatDriver::next_event(self)
    }
}

impl Pull for anthropic::MessagesDriver<'_> {
    fn next_event(&mut self) -> Option<Result<StreamEvent, StreamFailure>> {
        anthropic::MessagesDriver::next_event(self)
    }
}

impl Pull for antigravity::StreamDriver<'_> {
    fn next_event(&mut self) -> Option<Result<StreamEvent, StreamFailure>> {
        antigravity::StreamDriver::next_event(self)
    }
}

impl<'a> Pull for openai_compatible::StreamDriver<'a, dyn ProviderCap + 'a> {
    fn next_event(&mut self) -> Option<Result<StreamEvent, StreamFailure>> {
        openai_compatible::StreamDriver::next_event(self)
    }
}

impl Pull for lca_wire_openai::ResponseStreamDriver<'_> {
    fn next_event(&mut self) -> Option<Result<StreamEvent, StreamFailure>> {
        lca_wire_openai::ResponseStreamDriver::next_event(self)
    }
}

/// One provider's opener: **the function its WASM guest declares**
/// (`open_stream`), so this table and the component cross the same seam.
///
/// A higher-ranked fn pointer rather than a closure: the boxed driver borrows the
/// capability for as long as the stream lives, and a closure cannot be generic over
/// that lifetime.
type OpenFn = for<'a> fn(
    &'a dyn ProviderCap,
    &CompletionRequest,
) -> Result<Box<dyn Pull + 'a>, StreamFailure>;

macro_rules! opener {
    ($name:ident, $call:expr) => {
        fn $name<'a>(
            cap: &'a dyn ProviderCap,
            request: &CompletionRequest,
        ) -> Result<Box<dyn Pull + 'a>, StreamFailure> {
            let driver = $call(cap, request)?;
            Ok(Box::new(driver))
        }
    };
}

opener!(open_codex, codex::open_stream);
opener!(open_grok, grok::open_stream);
opener!(open_anthropic, anthropic::open_stream);
opener!(open_antigravity, antigravity::open_stream);
opener!(open_kimi_coding, kimi_coding::open_stream);
opener!(open_github_copilot, github_copilot::open_stream);
opener!(open_llama, llama::open_stream);
opener!(open_meta, meta::open_stream);
opener!(open_openrouter, openrouter::open_stream);

/// `openai-compatible`'s opener takes its `Settings` too, so it is its own function.
fn open_openai_compatible<'a>(
    cap: &'a dyn ProviderCap,
    request: &CompletionRequest,
) -> Result<Box<dyn Pull + 'a>, StreamFailure> {
    let settings = openai_compatible::Settings {
        base_url: "https://api.example.test/v1".to_string(),
        api_key: Some("live-key".to_string()),
        model: "gpt-4o".to_string(),
        ..Default::default()
    };
    Ok(Box::new(openai_compatible::open_stream(
        cap, &settings, request,
    )?))
}

/// Every provider's opener, by name.
fn openers() -> Vec<(&'static str, OpenFn)> {
    vec![
        ("codex", open_codex),
        ("grok", open_grok),
        ("anthropic", open_anthropic),
        ("antigravity", open_antigravity),
        ("kimi-coding", open_kimi_coding),
        ("github-copilot", open_github_copilot),
        ("llama", open_llama),
        ("meta", open_meta),
        ("openrouter", open_openrouter),
        ("openai-compatible", open_openai_compatible),
    ]
}

/// Pull a provider's stream to the end, returning the text it assembled.
fn pull(cap: &dyn ProviderCap, model: &str, open: OpenFn) -> String {
    let request = request(model);
    let mut driver = open(cap, &request).unwrap_or_else(|err| panic!("open: {err}"));
    let mut text = String::new();
    while let Some(event) = driver.next_event() {
        if let StreamEvent::TextDelta { delta } =
            event.unwrap_or_else(|err| panic!("stream: {err}"))
        {
            text.push_str(&delta);
        }
    }
    text
}

/// The model each opener needs (the same ids the table above uses).
fn model_for(provider: &str) -> &'static str {
    rows()
        .into_iter()
        .find(|row| row.provider == provider)
        .map(|row| row.model)
        .unwrap_or("gpt-4o")
}

/// The credentials each opener needs - the same seed the pushed table uses, plus
/// openai-compatible's settings (which its opener supplies itself).
fn seed_for(provider: &str) -> &'static [(&'static str, &'static str)] {
    rows()
        .into_iter()
        .find(|row| row.provider == provider)
        .map(|row| row.seed)
        .unwrap_or(&[])
}

/// The `data:` payload that says "the answer was cut" in each provider's spelling.
fn truncated_body(encoding: Encoding) -> Vec<u8> {
    let payload = match encoding {
        Encoding::Chat => r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
        Encoding::Responses => r#"{"type":"response.incomplete","response":{}}"#,
        Encoding::Messages => r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"}}"#,
        Encoding::Gemini => r#"{"candidates":[{"finishReason":"MAX_TOKENS"}]}"#,
    };
    format!("data: {payload}\r\n\r\n").into_bytes()
}

/// The encoding the provider speaks, from the pushed table.
fn encoding_for(provider: &str) -> Encoding {
    rows()
        .into_iter()
        .find(|row| row.provider == provider)
        .map(|row| row.encoding)
        .unwrap_or(Encoding::Chat)
}

// Verifies: gh #633 slice 3 - **every provider streams through the one adapter.**
// Each row opens its provider through the very function its WASM guest declares
// (`open_stream`), pulls the stream the way the guest resource does, and assembles
// the same canonical text. A provider that kept a private path cannot pass this and
// the scan row together.
#[test]
fn every_provider_streams_through_one_adapter() {
    for (provider, open) in openers() {
        let body = canonical_body(encoding_for(provider));
        let cap = ServeCap::seeded(body, seed_for(provider));
        let text = pull(&cap, model_for(provider), open);
        assert_eq!(
            text, TEXT,
            "`{provider}` must assemble the canonical text through `open_stream`"
        );
    }
}

// Verifies: gh #633 §3 - **a cut is a cut for every provider.** The same fact has
// four spellings on the wire (`length`, `response.incomplete`, `max_tokens`,
// `MAX_TOKENS`), and the mapping from each to the ABI's `truncated` event is the one
// most likely to have drifted per provider - it had, in `antigravity`, whose driver
// never read `finishReason` at all, so a truncated answer ended as a clean one and
// the turn could not report `Length`.
#[test]
fn a_truncated_stream_is_a_truncation_for_every_provider() {
    for (provider, open) in openers() {
        let cap = ServeCap::seeded(truncated_body(encoding_for(provider)), seed_for(provider));
        let request = request(model_for(provider));
        let mut driver = open(&cap, &request).unwrap_or_else(|err| panic!("{provider}: {err}"));
        let mut truncated = false;
        while let Some(event) = driver.next_event() {
            if matches!(
                event.unwrap_or_else(|err| panic!("{provider}: {err}")),
                StreamEvent::Truncated
            ) {
                truncated = true;
            }
        }
        assert!(
            truncated,
            "`{provider}` must report the cut as `StreamEvent::Truncated` (gh #390/#581)"
        );
    }
}

// Verifies: gh #750 - **a throttle's delay reaches the failure for every
// provider.** All ten share one guard that reads `retry-after` before closing
// the answer, so Codex, Grok and Antigravity reach it too.
#[test]
fn a_throttled_failure_carries_the_servers_delay_for_every_provider() {
    for (provider, open) in openers() {
        let cap = ThrottleCap::seeded(Some("5"), seed_for(provider));
        let request = request(model_for(provider));
        let err = match open(&cap, &request) {
            Err(err) => err,
            Ok(_) => panic!("`{provider}`: the 429 must surface"),
        };
        assert!(
            err.message.contains("retry-after: 5"),
            "`{provider}` dropped the server's delay: {}",
            err.message
        );
        assert!(err.retryable, "`{provider}`: a 429 stays retryable");
    }
}

/// A capability that answers `429` with (or without) `retry-after`, and models the
/// handle lifecycle: a header read after the close is `NotFound`.
struct ThrottleCap {
    retry_after: Option<&'static str>,
    /// The credential namespace this provider needs to reach a request at all.
    credentials: Mutex<HashMap<String, String>>,
    /// Whether the error envelope has been served (one bounded read, then EOF).
    served: Mutex<bool>,
    /// Whether the response was closed; headers after that are `NotFound`.
    closed: AtomicBool,
}

impl ThrottleCap {
    fn seeded(retry_after: Option<&'static str>, pairs: &[(&str, &str)]) -> ThrottleCap {
        ThrottleCap {
            retry_after,
            credentials: Mutex::new(
                pairs
                    .iter()
                    .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                    .collect(),
            ),
            served: Mutex::new(false),
            closed: AtomicBool::new(false),
        }
    }
}

impl ProviderCap for ThrottleCap {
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
        Ok(429)
    }
    fn net_read_body(&self, handle: u32, _max: usize) -> Result<Option<Vec<u8>>, CapabilityError> {
        // One bounded read of the error envelope, then EOF (a second read would mean
        // the driver kept going).
        let mut served = self
            .served
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if *served {
            return Ok(None);
        }
        *served = true;
        let _ = handle;
        Ok(Some(
            br#"{"error":{"message":"rate limited","code":429}}"#.to_vec(),
        ))
    }
    fn net_close_response(&self, handle: u32) -> Result<(), CapabilityError> {
        let _ = handle;
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn net_response_headers(&self, _handle: u32) -> Result<Vec<(String, String)>, CapabilityError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(CapabilityError::NotFound("response is closed".to_string()));
        }
        Ok(self
            .retry_after
            .map(|value| vec![("retry-after".to_string(), value.to_string())])
            .unwrap_or_default())
    }
    fn credentials_get(&self, key: &str) -> Option<String> {
        self.credentials
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(key)
            .cloned()
    }
    fn credentials_set(&self, key: &str, value: &str) -> Result<(), CapabilityError> {
        self.credentials
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(key.to_string(), value.to_string());
        Ok(())
    }
    fn credentials_delete(&self, key: &str) -> Result<(), CapabilityError> {
        self.credentials
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(key);
        Ok(())
    }
}
