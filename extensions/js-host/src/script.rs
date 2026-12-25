//! Pure script protocol helpers (gh #192 P1): source/options parsing, model
//! output framing, and the `max_output_tokens` head+tail truncation. Kept free
//! of QuickJS so the native build and tests can exercise the rules.

/// Largest accepted source text, in bytes (256 KiB, ADR-0060).
pub const MAX_SOURCE_BYTES: usize = 256 * 1024;
/// Most characters of `text()`/`console`/return output a script may produce.
pub const MAX_OUTPUT_CHARS: usize = 16 * 1024 * 1024;
/// Most `text()`/`console` output items a script may produce.
pub const MAX_OUTPUT_ITEMS: usize = 100_000;
/// Default model-facing text budget in tokens (pi's default).
pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 10_000;
/// Characters per token when budgeting model-facing text (pi's estimate).
pub const CHARS_PER_TOKEN: u64 = 4;
/// Default script deadline in milliseconds (300 s, ADR-0060).
pub const DEFAULT_TIMEOUT_MS: u64 = 300_000;
/// Largest accepted `timeout_ms` (pi's `setTimeout` ceiling).
pub const MAX_TIMEOUT_MS: u64 = 2_147_483_647;
/// Largest integer JSON can represent exactly (pi's safe-integer bound).
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
/// The options-line prefix, which must be the first line when present.
pub const OPTIONS_PREFIX: &str = "// @options:";
/// Most nested tool calls one script may make (gh #192 P2, ADR-0060).
pub const MAX_NESTED_CALLS: u32 = 64;
/// Most JSON characters one `store()` value may hold (256 KiB).
pub const MAX_STORE_VALUE_CHARS: usize = 256 * 1024;
/// Most JSON characters all `store()` values together may hold (1 MiB).
pub const MAX_STORE_TOTAL_CHARS: usize = 1024 * 1024;

/// One nested tool call in a script's bounded summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedCallSummary {
    /// The tool name the script called.
    pub name: String,
    /// Whether the call failed.
    pub is_error: bool,
    /// The host-assigned `<parent>/<n>` call id, when the call reached the host.
    pub call_id: String,
}

/// One image a script emitted or received, as decoded bytes and media type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptImage {
    /// IANA media type from the sniffed bytes (PNG, JPEG, GIF, or WebP).
    pub media_type: String,
    /// The raw image bytes.
    pub bytes: Vec<u8>,
}

/// The `state` bag key a session's `store`/`load` document lives under.
///
/// The session id is validated by the host, but a host with no session (or a
/// longer/unusual id) still gets a deterministic safe key; the prefix keeps
/// the key off the state bag's leading-dot restriction.
#[must_use]
pub fn store_state_key(session_id: Option<&str>) -> String {
    let safe = |id: &str| {
        !id.is_empty()
            && id.len() <= 180
            && !id.starts_with('.')
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    };
    match session_id {
        Some(id) if safe(id) => format!("codemode-store-{id}"),
        Some(id) if !id.is_empty() => format!("codemode-store-{:016x}", fnv1a64(id.as_bytes())),
        _ => "codemode-store".to_string(),
    }
}

/// FNV-1a over bytes, for a deterministic fallback state key.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Read the session's stored JSON document from the host `state` bytes.
///
/// Missing, non-UTF-8, non-object, or non-string-valued documents read as an
/// empty map: state is a cache of small values and must not trap a script.
#[must_use]
pub fn decode_store_document(bytes: Option<Vec<u8>>) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    let Some(bytes) = bytes else {
        return map;
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return map;
    };
    let Ok(serde_json::Value::Object(parsed)) = serde_json::from_str(&text) else {
        return map;
    };
    for (key, value) in parsed {
        if value.is_string() {
            map.insert(key, value);
        }
    }
    map
}

/// The snapshot object the prelude receives: key -> JSON text.
#[must_use]
pub fn store_snapshot_json(document: &serde_json::Map<String, serde_json::Value>) -> String {
    let mut snapshot = serde_json::Map::new();
    for (key, value) in document {
        if let Some(text) = value.as_str() {
            snapshot.insert(key.clone(), serde_json::Value::String(text.to_string()));
        }
    }
    serde_json::to_string(&serde_json::Value::Object(snapshot)).unwrap_or_else(|_| "{}".to_string())
}

/// Apply the script's successful writes to the stored document in memory.
pub fn apply_store_writes(
    document: &mut serde_json::Map<String, serde_json::Value>,
    writes: &[(String, Option<String>)],
) {
    for (key, value) in writes {
        match value {
            Some(json) => {
                document.insert(key.clone(), serde_json::Value::String(json.clone()));
            }
            None => {
                document.remove(key);
            }
        }
    }
}

/// Validate one base64 image payload and decode it against the allowlist.
///
/// # Errors
///
/// Returns a user-facing sentence when the base64 is malformed or the bytes
/// are not a PNG, JPEG, GIF, or WebP image.
pub fn decode_image_base64(data: &str) -> Result<ScriptImage, String> {
    let bytes = lca_protocol::mcp::base64_decode(data).map_err(|err| {
        format!("invalid image output. The image data is not valid base64 (truncated or corrupted?): {err}")
    })?;
    let Some(media_type) = lca_protocol::sniff_image_media_type(&bytes) else {
        return Err(
            "invalid image output. The image data is not a PNG, JPEG, GIF, or WebP image"
                .to_string(),
        );
    };
    Ok(ScriptImage {
        media_type: media_type.to_string(),
        bytes,
    })
}

/// Effective script limits after parsing the optional `@options` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptOptions {
    /// Model-facing text budget in tokens (default [`DEFAULT_MAX_OUTPUT_TOKENS`]).
    pub max_output_tokens: u64,
    /// Wall-clock deadline in milliseconds (default [`DEFAULT_TIMEOUT_MS`]).
    pub timeout_ms: u64,
}

impl Default for ScriptOptions {
    fn default() -> Self {
        Self {
            max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }
}

/// A source string split into the code passed to QuickJS and its options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedScript<'a> {
    /// The script body (the options line, when present, is left as a leading
    /// newline so line numbers stay unchanged).
    pub code: &'a str,
    /// Parsed options or the documented defaults.
    pub options: ScriptOptions,
}

/// Parse an optional first-line `// @options:` JSON directive and enforce the
/// source cap. Refusals name the rule they broke and never panic.
///
/// Supported keys are `max_output_tokens` and `timeout_ms` only; unknown keys,
/// a non-object, invalid JSON, a misplaced directive, an empty script, and a
/// directive with no code after it are refused by name.
pub fn parse_script_source(input: &str) -> Result<ParsedScript<'_>, String> {
    if input.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "script source is {} bytes; the maximum is {MAX_SOURCE_BYTES} bytes (256 KiB)",
            input.len()
        ));
    }
    if input.trim().is_empty() {
        return Err(
            "script source is empty; expected JavaScript source text (optionally with a first line `// @options: {\"max_output_tokens\": 1000}`)"
                .to_string(),
        );
    }
    let lines: Vec<&str> = input.split('\n').collect();
    if let Some(index) = lines
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(i, line)| line.trim_start().starts_with(OPTIONS_PREFIX).then_some(i))
    {
        return Err(format!(
            "the {OPTIONS_PREFIX} line must be the first line of the script; found one on line {}",
            index + 1
        ));
    }

    let first_line = lines[0].strip_suffix('\r').unwrap_or(lines[0]);
    let trimmed = first_line.trim_start();
    if !trimmed.starts_with(OPTIONS_PREFIX) {
        return Ok(ParsedScript {
            code: input,
            options: ScriptOptions::default(),
        });
    }

    let directive = trimmed[OPTIONS_PREFIX.len()..].trim();
    if directive.is_empty() {
        return Err(
            "@options must be a JSON object with supported fields `max_output_tokens` and `timeout_ms`"
                .to_string(),
        );
    }
    let value: serde_json::Value = serde_json::from_str(directive).map_err(|err| {
        format!(
            "@options must be valid JSON with supported fields `max_output_tokens` and `timeout_ms`: {err}"
        )
    })?;
    let Some(object) = value.as_object() else {
        return Err(
            "@options must be a JSON object with supported fields `max_output_tokens` and `timeout_ms`"
                .to_string(),
        );
    };
    for key in object.keys() {
        if key != "max_output_tokens" && key != "timeout_ms" {
            return Err(format!(
                "@options only supports `max_output_tokens` and `timeout_ms`; got `{key}`"
            ));
        }
    }
    let mut options = ScriptOptions::default();
    if let Some(raw) = object.get("max_output_tokens") {
        let Some(number) = raw.as_u64() else {
            return Err(
                "@options field `max_output_tokens` must be a non-negative safe integer"
                    .to_string(),
            );
        };
        if number > MAX_SAFE_INTEGER {
            return Err(
                "@options field `max_output_tokens` must be a non-negative safe integer"
                    .to_string(),
            );
        }
        options.max_output_tokens = number;
    }
    if let Some(raw) = object.get("timeout_ms") {
        let Some(number) = raw.as_u64() else {
            return Err(format!(
                "@options field `timeout_ms` must be a positive integer up to {MAX_TIMEOUT_MS}"
            ));
        };
        if number == 0 || number > MAX_TIMEOUT_MS {
            return Err(format!(
                "@options field `timeout_ms` must be a positive integer up to {MAX_TIMEOUT_MS}"
            ));
        }
        options.timeout_ms = number;
    }
    let Some(newline) = input.find('\n') else {
        return Err(
            "the // @options: line must be followed by JavaScript source on subsequent lines"
                .to_string(),
        );
    };
    let code = &input[newline..];
    if code.trim().is_empty() {
        return Err(
            "the // @options: line must be followed by JavaScript source on subsequent lines"
                .to_string(),
        );
    }
    Ok(ParsedScript { code, options })
}

/// Lay out script output the way pi does: numbered text items when there is
/// more than one, then one `<console_output>` block, then the bounded
/// `<nested_calls>` summary when tools ran, then any `Script error:`
/// section. The result is truncated head+tail to `max_output_tokens*4` chars.
pub fn frame_script_output(
    ok: bool,
    wall_ms: u64,
    texts: &[String],
    consoles: &[String],
    nested: &[NestedCallSummary],
    error: Option<&str>,
    max_output_tokens: u64,
) -> String {
    let mut items: Vec<String> = Vec::with_capacity(texts.len() + 3);
    let total = texts.len();
    for (index, text) in texts.iter().enumerate() {
        if total > 1 {
            items.push(format!("==> text {}/{} <==\n{}", index + 1, total, text));
        } else {
            items.push(text.clone());
        }
    }
    if !consoles.is_empty() {
        items.push(format!(
            "<console_output>\n{}\n</console_output>",
            consoles.join("\n")
        ));
    }
    if !nested.is_empty() {
        let mut summary = String::from("<nested_calls>\n");
        for (index, call) in nested.iter().enumerate() {
            summary.push_str(&format!(
                "[{}] {} {}",
                index + 1,
                call.name,
                if call.is_error { "error" } else { "ok" }
            ));
            if !call.call_id.is_empty() {
                summary.push_str(&format!(" ({})", call.call_id));
            }
            summary.push('\n');
        }
        summary.push_str("</nested_calls>");
        items.push(summary);
    }
    if let Some(message) = error {
        items.push(format!("Script error:\n{message}"));
    }
    let mut body = String::new();
    for item in &items {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(item);
    }
    let body = truncate_output(&body, max_output_tokens);
    let header = format!(
        "Script {}\nWall time {:.1} seconds\nOutput:\n",
        if ok { "completed" } else { "failed" },
        wall_ms as f64 / 1000.0
    );
    format!("{header}{body}")
}

/// Truncate model-facing output head+tail to `max_tokens * 4` characters,
/// keeping the start and end and naming the original and removed token counts.
/// No temp spill: the guest has no filesystem capability.
pub fn truncate_output(text: &str, max_tokens: u64) -> String {
    let budget = usize::try_from(max_tokens.saturating_mul(CHARS_PER_TOKEN)).unwrap_or(usize::MAX);
    let total_chars = text.chars().count();
    if total_chars <= budget {
        return text.to_string();
    }
    let head_chars = budget / 2;
    let tail_chars = budget - head_chars;
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = {
        let mut chars: Vec<char> = text.chars().rev().take(tail_chars).collect();
        chars.reverse();
        chars.into_iter().collect()
    };
    let removed = total_chars.saturating_sub(head_chars + tail_chars);
    let original_tokens = total_chars.div_ceil(CHARS_PER_TOKEN as usize);
    let removed_tokens = removed.div_ceil(CHARS_PER_TOKEN as usize);
    let lines = text.split('\n').count();
    format!(
        "Warning: truncated output (original token count: {original_tokens})\nTotal output lines: {lines}\n\n{head}…{removed_tokens} tokens truncated…{tail}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_script_source_defaults_and_options() {
        let default = parse_script_source("return 1;").expect("plain source");
        assert_eq!(default.code, "return 1;");
        assert_eq!(default.options, ScriptOptions::default());

        let with_options = parse_script_source(
            "// @options: {\"max_output_tokens\": 2000, \"timeout_ms\": 60000}\nreturn 2;",
        )
        .expect("valid options");
        assert_eq!(with_options.options.max_output_tokens, 2000);
        assert_eq!(with_options.options.timeout_ms, 60_000);
        assert!(with_options.code.starts_with('\n'));
    }

    #[test]
    fn parse_script_source_refuses_bad_options_and_caps_by_name() {
        for (source, needle) in [
            ("// @options: {bad\nreturn 1;", "valid JSON"),
            ("// @options: []\nreturn 1;", "JSON object"),
            ("// @options: {\"other\": 1}\nreturn 1;", "only supports"),
            ("// @options: {\"timeout_ms\": 0}\nreturn 1;", "timeout_ms"),
            (
                "// @options: {\"timeout_ms\": 2147483648}\nreturn 1;",
                "timeout_ms",
            ),
            (
                "// @options: {\"max_output_tokens\": -1}\nreturn 1;",
                "max_output_tokens",
            ),
            ("return 1;\n// @options: {\"timeout_ms\": 10}", "first line"),
            (
                "// @options: {\"timeout_ms\": 10}",
                "followed by JavaScript source",
            ),
        ] {
            let err = parse_script_source(source).expect_err(source);
            assert!(err.contains(needle), "{source:?} -> {err}");
        }
        let over = "x".repeat(MAX_SOURCE_BYTES + 1);
        let err = parse_script_source(&over).expect_err("over cap");
        assert!(err.contains("maximum is 262144 bytes"), "{err}");
    }

    #[test]
    fn frame_script_output_numbers_multiple_texts_and_puts_console_last() {
        let framed = frame_script_output(
            true,
            1200,
            &["a".to_string(), "c".to_string()],
            &["b".to_string()],
            &[],
            None,
            10_000,
        );
        assert!(framed.starts_with("Script completed\nWall time 1.2 seconds\nOutput:\n"));
        assert!(framed.contains("==> text 1/2 <==\na"));
        assert!(framed.contains("==> text 2/2 <==\nc"));
        assert!(framed.ends_with("<console_output>\nb\n</console_output>"));
    }

    #[test]
    fn truncate_output_keeps_head_and_tail_and_names_counts() {
        let text = format!("HEAD{}TAIL", "x".repeat(200));
        let cut = truncate_output(&text, 10); // 40 chars budget -> 20 head + 20 tail
        assert!(cut.starts_with("Warning: truncated output (original token count: "));
        assert!(cut.contains("tokens truncated"));
        assert!(cut.contains("HEAD"));
        assert!(cut.contains("TAIL"));
        assert!(cut.contains("Total output lines: 1"));
    }

    #[test]
    fn frame_script_output_carries_the_nested_call_summary_and_store_helpers() {
        let framed = frame_script_output(
            true,
            5,
            &["done".to_string()],
            &[],
            &[
                NestedCallSummary {
                    name: "read".to_string(),
                    is_error: false,
                    call_id: "c1/1".to_string(),
                },
                NestedCallSummary {
                    name: "write".to_string(),
                    is_error: true,
                    call_id: "c1/2".to_string(),
                },
            ],
            None,
            10_000,
        );
        assert!(
            framed.contains(
                "<nested_calls>\n[1] read ok (c1/1)\n[2] write error (c1/2)\n</nested_calls>"
            ),
            "{framed}"
        );
        assert_eq!(store_state_key(None), "codemode-store");
        assert_eq!(
            store_state_key(Some("session-a")),
            "codemode-store-session-a"
        );
        assert!(store_state_key(Some(&"x".repeat(181))).starts_with("codemode-store-"));
        let mut doc = decode_store_document(Some(br#"{"a":"1","b":2}"#.to_vec()));
        assert_eq!(doc.get("a").and_then(|v| v.as_str()), Some("1"));
        assert!(doc.get("b").is_none());
        apply_store_writes(
            &mut doc,
            &[
                ("a".to_string(), None),
                ("c".to_string(), Some("3".to_string())),
            ],
        );
        assert!(doc.get("a").is_none());
        assert_eq!(doc.get("c").and_then(|v| v.as_str()), Some("3"));
        assert!(decode_image_base64("aGVsbG8=").is_err());
    }
}
