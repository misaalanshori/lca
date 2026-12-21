//! The deterministic `batch` tool (gh #54 slice 1): one model-visible tool that
//! runs a JSON list of other tool calls in one round and returns only a
//! filtered, budgeted summary.
//!
//! Every nested call goes through `lca:host/tools.execute-tool` (declared by
//! `[capabilities.tools]` with a reason), so the host stamps `<parent>/<n>` call
//! ids, runs the same validation, hooks, and permission checks as a
//! model-issued call, and answers nested failures as `isError` results rather
//! than host errors. The extension itself owns only the list parsing, the
//! per-call filters, and the batch-wide character budget.
//!
//! **Sequential by construction.** A WASM guest is single-threaded, so calls
//! run in input order, one after another; pi's `Promise.allSettled` parallelism
//! is deliberately not faked here. A failing call is reported with its error
//! text and the batch continues.
//!
//! # Input shape
//!
//! `{ "calls": [{ "tool": "<name>", "arguments": <object|JSON object string>,
//! "max_chars": <optional positive integer>, "lines_containing": "<optional
//! non-empty substring>" }, ...], "total_chars": <optional positive integer> }`
//!
//! At most [`MAX_CALLS`] (32) calls. `total_chars` defaults to
//! [`DEFAULT_TOTAL_CHARS`] (16000) and has a named hard cap of
//! [`MAX_TOTAL_CHARS`] (32000). Nested `batch` calls are refused by name at
//! parse time (recursion is not allowed), in addition to the host's eight-level
//! nesting depth cap.
//!
//! # Output and filter order
//!
//! Each call renders as `[<n>] <tool> <ok|error>` (with ` (<call-id>)` when the
//! host supplied one) followed by its body. Per call, `lines_containing` runs
//! first: lines are split on `\n`, only lines containing the literal substring
//! are kept, and a marker reports how many of the total lines were omitted.
//! Then `max_chars` keeps the first N characters of that kept text and appends
//! a marker naming how many characters were cut (the marker itself is additive
//! and does not count against `max_chars`). Finally the whole rendered text is
//! capped at `total_chars`: when it would exceed the budget, the result is a
//! prefix plus a marker naming the omitted characters and how many calls are
//! not fully shown, and the returned text never exceeds `total_chars`
//! characters (if the budget is smaller than the marker itself, the marker is
//! truncated to the budget).
//!
//! Every refusal starts with `batch: ` and names the rule it broke; parsing
//! never panics on malformed input.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; that module
//! holds the allowance.

#![deny(unsafe_code)]

use lca_protocol::{ToolExposure, ToolSpec};

/// The manifest this form ships with (a test keeps the grants in step).
pub const MANIFEST: &str = include_str!("../extension.toml");
/// The one tool name this extension registers.
pub const TOOL_NAME: &str = "batch";
/// Most nested calls one batch accepts.
pub const MAX_CALLS: usize = 32;
/// Default whole-output budget when `total_chars` is absent.
pub const DEFAULT_TOTAL_CHARS: usize = 16_000;
/// Hard cap for `total_chars` (and for a call's `max_chars`).
pub const MAX_TOTAL_CHARS: usize = 32_000;
/// Longest accepted `tool` name in characters.
pub const MAX_TOOL_NAME_CHARS: usize = 128;
/// Longest accepted `lines_containing` substring in characters.
pub const MAX_FILTER_CHARS: usize = 512;

/// One nested call's outcome as the batch core sees it, mapped from the host's
/// `nested-result` (or from a test double).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedOutcome {
    /// The host-assigned call id (`<parent>/<n>`), or empty when the call never
    /// reached the turn (grant refused, no registry, no turn running).
    pub call_id: String,
    /// Whether the nested call failed. A failed call is reported and the batch
    /// continues.
    pub is_error: bool,
    /// The nested result's text (or its refusal text on error).
    pub content: String,
}

/// The synchronous nested-call surface the batch core drives: the WASM guest
/// implements it over `lca:host/tools.execute-tool`, the native handle over the
/// turn's [`lca_ext_abi::ToolsRegistryView`], and tests over a scripted fake.
pub trait ToolRunner {
    /// Run one tool call now and return its outcome; never panics and never
    /// rejects, matching the host's `nested-result` contract.
    fn execute(&self, name: &str, arguments: &str) -> NestedOutcome;
}

/// One parsed call from the batch's `calls` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchCall {
    /// The tool to call.
    pub tool: String,
    /// The arguments as compact JSON object text (defaults to `{}`).
    pub arguments: String,
    /// Optional per-call kept-text cap in characters.
    pub max_chars: Option<usize>,
    /// Optional literal substring; only lines containing it are kept.
    pub lines_containing: Option<String>,
}

/// Parsed batch arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchArgs {
    /// The calls, in input order.
    pub calls: Vec<BatchCall>,
    /// The whole-output character budget (`total_chars`).
    pub total_chars: usize,
}

/// The `batch` tool spec, built once and shared by both delivery modes.
pub fn batch_tool_spec() -> ToolSpec {
    ToolSpec {
        name: TOOL_NAME.to_string(),
        description: "Run a list of tool calls in one round and return only a filtered, budgeted summary. Calls run sequentially in input order; a failed call is reported with its error text and the batch continues. Each call is {tool, arguments?, max_chars?, lines_containing?}: lines_containing keeps only lines containing the literal substring and reports how many were omitted, then max_chars truncates the kept text and names how many characters were cut. The whole returned text never exceeds total_chars (default 16000, hard cap 32000). At most 32 calls; nested `batch` calls are refused.".to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "required": ["calls"],
            "properties": {
                "calls": {
                    "type": "array",
                    "description": "Calls to run in order (1 to 32 entries).",
                    "items": {
                        "type": "object",
                        "required": ["tool"],
                        "properties": {
                            "tool": {
                                "type": "string",
                                "description": "Name of the callable tool to run."
                            },
                            "arguments": {
                                "type": ["object", "string"],
                                "description": "Tool arguments as an object, or a JSON object string. Defaults to {}."
                            },
                            "max_chars": {
                                "type": "integer",
                                "description": "Keep at most this many characters of this call's filtered result, then name how many were cut (1 to 32000)."
                            },
                            "lines_containing": {
                                "type": "string",
                                "description": "Keep only lines containing this literal substring and report how many lines were omitted."
                            }
                        }
                    }
                },
                "total_chars": {
                    "type": "integer",
                    "description": "Whole returned-text budget in characters (default 16000, hard cap 32000)."
                }
            }
        }),
        output_schema: None,
        exposure: ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras: Default::default(),
    }
}

/// The grants the manifest declares: `[capabilities.tools]` and nothing else.
#[cfg(not(target_arch = "wasm32"))]
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        tools: true,
        ..Default::default()
    }
}

/// Parse the batch arguments, refusing every rule violation by name.
///
/// Refusals always start with `batch: `; no input can panic the parser.
pub fn parse_batch_args(json: &str) -> Result<BatchArgs, String> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|err| format!("batch: arguments are not valid JSON: {err}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "batch: arguments must be a JSON object with a `calls` array".to_string())?;
    for key in object.keys() {
        if key != "calls" && key != "total_chars" {
            return Err(format!(
                "batch: unknown field `{key}`; allowed fields are `calls` and `total_chars`"
            ));
        }
    }
    let total_chars = match object.get("total_chars") {
        None => DEFAULT_TOTAL_CHARS,
        Some(value) => parse_limit(value, "`total_chars`")?,
    };
    let raw_calls = object
        .get("calls")
        .ok_or_else(|| "batch: missing required field `calls`".to_string())?;
    let entries = raw_calls
        .as_array()
        .ok_or_else(|| "batch: `calls` must be an array".to_string())?;
    if entries.is_empty() {
        return Err("batch: `calls` must contain at least one call".to_string());
    }
    if entries.len() > MAX_CALLS {
        return Err(format!(
            "batch: `calls` has {} entries; the maximum is {MAX_CALLS}",
            entries.len()
        ));
    }
    let mut calls = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        calls.push(parse_call(index + 1, entry)?);
    }
    Ok(BatchArgs { calls, total_chars })
}

fn parse_call(index: usize, value: &serde_json::Value) -> Result<BatchCall, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("batch: call {index} must be an object"))?;
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "tool" | "arguments" | "max_chars" | "lines_containing"
        ) {
            return Err(format!(
                "batch: call {index} has unknown field `{key}`; allowed fields are `tool`, `arguments`, `max_chars` and `lines_containing`"
            ));
        }
    }
    let tool = object
        .get("tool")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("batch: call {index} needs a `tool` string"))?;
    if tool.trim().is_empty() {
        return Err(format!("batch: call {index} needs a non-empty `tool` name"));
    }
    if tool.chars().count() > MAX_TOOL_NAME_CHARS {
        return Err(format!(
            "batch: call {index} `tool` name is {} characters; the maximum is {MAX_TOOL_NAME_CHARS}",
            tool.chars().count()
        ));
    }
    if tool == TOOL_NAME {
        return Err(format!(
            "batch: call {index} names `{TOOL_NAME}` itself; nested batch calls are refused (recursion is not allowed)"
        ));
    }
    let arguments = match object.get("arguments") {
        None => "{}".to_string(),
        Some(value @ serde_json::Value::Object(_)) => {
            serde_json::to_string(value).map_err(|err| {
                format!("batch: call {index} `arguments` could not be serialized: {err}")
            })?
        }
        Some(serde_json::Value::String(text)) => {
            let parsed: serde_json::Value = serde_json::from_str(text).map_err(|err| {
                format!("batch: call {index} `arguments` string is not valid JSON: {err}")
            })?;
            if !parsed.is_object() {
                return Err(format!(
                    "batch: call {index} `arguments` string must be a JSON object"
                ));
            }
            serde_json::to_string(&parsed).map_err(|err| {
                format!("batch: call {index} `arguments` could not be serialized: {err}")
            })?
        }
        Some(_) => {
            return Err(format!(
                "batch: call {index} `arguments` must be a JSON object or a JSON object string"
            ));
        }
    };
    let max_chars = match object.get("max_chars") {
        None => None,
        Some(value) => Some(parse_limit(value, &format!("call {index} `max_chars`"))?),
    };
    let lines_containing = match object.get("lines_containing") {
        None => None,
        Some(value) => {
            let needle = value.as_str().ok_or_else(|| {
                format!("batch: call {index} `lines_containing` must be a string")
            })?;
            if needle.is_empty() {
                return Err(format!(
                    "batch: call {index} `lines_containing` must be a non-empty substring"
                ));
            }
            if needle.chars().count() > MAX_FILTER_CHARS {
                return Err(format!(
                    "batch: call {index} `lines_containing` is {} characters; the maximum is {MAX_FILTER_CHARS}",
                    needle.chars().count()
                ));
            }
            Some(needle.to_string())
        }
    };
    Ok(BatchCall {
        tool: tool.to_string(),
        arguments,
        max_chars,
        lines_containing,
    })
}

fn parse_limit(value: &serde_json::Value, label: &str) -> Result<usize, String> {
    let Some(number) = value.as_u64() else {
        return Err(format!(
            "batch: {label} must be an integer between 1 and {MAX_TOTAL_CHARS}"
        ));
    };
    if number == 0 {
        return Err(format!("batch: {label} must be at least 1"));
    }
    if number > MAX_TOTAL_CHARS as u64 {
        return Err(format!(
            "batch: {label} is {number}; the hard cap is {MAX_TOTAL_CHARS}"
        ));
    }
    usize::try_from(number)
        .map_err(|_| format!("batch: {label} is too large; the hard cap is {MAX_TOTAL_CHARS}"))
}

/// Parse the arguments and run the batch, returning `Err` only for invalid
/// arguments; nested failures ride the summary text and the batch continues.
pub fn execute_batch(runner: &dyn ToolRunner, arguments_json: &str) -> Result<String, String> {
    let args = parse_batch_args(arguments_json)?;
    Ok(run_batch(runner, &args))
}

/// Run a parsed batch in input order and render the filtered, budgeted summary.
pub fn run_batch(runner: &dyn ToolRunner, args: &BatchArgs) -> String {
    let mut full = String::new();
    let mut section_ends: Vec<usize> = Vec::with_capacity(args.calls.len());
    let mut chars = 0usize;
    for (index, call) in args.calls.iter().enumerate() {
        let outcome = runner.execute(&call.tool, &call.arguments);
        let section = render_section(index + 1, call, &outcome);
        if index > 0 {
            full.push('\n');
            chars += 1;
        }
        chars += section.chars().count();
        full.push_str(&section);
        section_ends.push(chars);
    }
    apply_total_budget(&full, &section_ends, args.total_chars)
}

fn render_section(index: usize, call: &BatchCall, outcome: &NestedOutcome) -> String {
    let status = if outcome.is_error { "error" } else { "ok" };
    let header = if outcome.call_id.is_empty() {
        format!("[{index}] {} {status}", call.tool)
    } else {
        format!("[{index}] {} {status} ({})", call.tool, outcome.call_id)
    };
    let body = filter_body(&outcome.content, call);
    if body.is_empty() {
        header
    } else {
        format!("{header}\n{body}")
    }
}

fn filter_body(content: &str, call: &BatchCall) -> String {
    let mut markers: Vec<String> = Vec::new();
    let mut kept = content.to_string();
    if let Some(needle) = &call.lines_containing {
        let lines: Vec<&str> = if content.is_empty() {
            Vec::new()
        } else {
            content.split('\n').collect()
        };
        let total = lines.len();
        let kept_lines: Vec<&str> = lines
            .into_iter()
            .filter(|line| line.contains(needle.as_str()))
            .collect();
        let omitted = total.saturating_sub(kept_lines.len());
        kept = kept_lines.join("\n");
        markers.push(format!(
            "[lines_containing: omitted {omitted} of {total} lines]"
        ));
    }
    if let Some(max) = call.max_chars {
        let count = kept.chars().count();
        if count > max {
            let cut = count - max;
            kept = take_chars(&kept, max).to_string();
            markers.push(format!("[max_chars: truncated {cut} chars]"));
        }
    }
    let mut body = kept;
    for marker in markers {
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(&marker);
    }
    body
}

fn apply_total_budget(full: &str, section_ends: &[usize], budget: usize) -> String {
    let total = full.chars().count();
    if total <= budget {
        return full.to_string();
    }
    let marker_for = |prefix_len: usize| -> String {
        let omitted_chars = total.saturating_sub(prefix_len);
        let omitted_calls = section_ends.iter().filter(|&&end| end > prefix_len).count();
        format!(
            "[batch budget: omitted {omitted_chars} chars; {omitted_calls} of {} calls not fully shown]",
            section_ends.len()
        )
    };
    let mut prefix_len = total.min(budget);
    loop {
        let marker = marker_for(prefix_len);
        let separator = usize::from(prefix_len > 0);
        let needed = prefix_len
            .saturating_add(separator)
            .saturating_add(marker.chars().count());
        if needed <= budget {
            let prefix = take_chars(full, prefix_len);
            let mut out = String::with_capacity(prefix.len() + marker.len() + 1);
            out.push_str(prefix);
            if !prefix.is_empty() {
                out.push('\n');
            }
            out.push_str(&marker);
            return out;
        }
        if prefix_len == 0 {
            // A budget smaller than the marker itself: stay within the budget
            // and return the marker's prefix, never more than `budget` chars.
            return take_chars(&marker, budget).to_string();
        }
        let overflow = needed.saturating_sub(budget).max(1);
        prefix_len = prefix_len.saturating_sub(overflow);
    }
}

fn take_chars(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((byte, _)) => &text[..byte],
        None => text,
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::Batch;

#[cfg(target_arch = "wasm32")]
mod wasm;
