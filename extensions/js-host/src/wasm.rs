//! The `wasm32-wasip2` delivery: the `tool` world's schema and execute exports
//! over the embedded QuickJS engine (`rquickjs 0.15`), with the P2 script API:
//! `tools.<name>()` over `lca:host/tools`, `store`/`load` in `state`,
//! `searchTools`/`describeTool`/`ALL_TOOLS`, `image()`, and the tool world's
//! always-granted `session-turns` session id.

#![allow(unsafe_code)] // generated wit-bindgen export shims.

wit_bindgen::generate!({
    path: "../../wit",
    world: "tool",
    export_macro_name: "export_js_host",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/process@0.7.0": generate,
        "lca:host/pty@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/tools@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
        "lca:host/trust@0.7.0": generate,
    },
});

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use exports::lca::ext::execute::{Guest as ExecuteTrait, ToolResult as WasmResult};
use exports::lca::ext::tool_schema::{Guest as SchemaGuest, Schema};
use lca::ext::types::{ToolCall, ToolStatus};
use rquickjs::{Context, Ctx, Error as JsError, Function, Promise, Runtime, Value};

/// QuickJS heap limit inside the host's 512 MiB linear-memory ceiling.
const QUICKJS_HEAP_BYTES: usize = 256 * 1024 * 1024;
/// Stack guard so deep recursion throws a catchable RangeError before wasm traps.
const QUICKJS_STACK_BYTES: usize = 512 * 1024;
/// Clock checks happen every N interrupt polls (QuickJS polls every 10,000 opcodes).
const POLLS_PER_CLOCK_CHECK: u32 = 32;
/// Deterministic guest CPU budget in QuickJS interrupt polls (10,000 bytecodes
/// each). Measured on the P1 fixture: ~570k host fuel per poll, so 1,000 polls
/// (~570M fuel) interrupt an infinite loop below the manifest's 1e9 fuel cap
/// before the host can trap and disable the extension.
const POLL_BUDGET: u32 = 1000;

const PRELUDE_TEMPLATE: &str = r##"(function () {
"use strict";
const bridge = globalThis.__lca_bridge;
delete globalThis.__lca_bridge;
const stringify = JSON.stringify;
const parse = JSON.parse;
const ErrorCtor = Error;
const TypeErrorCtor = TypeError;
const RangeErrorCtor = RangeError;
const MAX_OUTPUT_CHARS = __MAX_OUTPUT_CHARS__;
const MAX_OUTPUT_ITEMS = __MAX_OUTPUT_ITEMS__;
const MAX_NESTED_CALLS = __MAX_NESTED_CALLS__;
const MAX_STORE_VALUE_CHARS = __MAX_STORE_VALUE_CHARS__;
const MAX_STORE_TOTAL_CHARS = __MAX_STORE_TOTAL_CHARS__;
const ALL_TOOLS = __TOOLS_JSON__.map(function (tool) {
  return Object.freeze({ name: tool.name, description: tool.description });
});
Object.freeze(ALL_TOOLS);
const state = { ok: false, finished: false, error: null, texts: [], consoles: [], images: [], calls: [] };
let outputChars = 0;
let outputItems = 0;
let nestedCallCount = 0;
const EXIT = Object.freeze({});

function errorText(error) {
  if (!(error instanceof ErrorCtor)) return format(error);
  const name = error.name === undefined ? "Error" : String(error.name);
  const message = error.message === undefined ? "" : String(error.message);
  const head = message ? name + ": " + message : name;
  let frames = [];
  if (typeof error.stack === "string") {
    frames = error.stack.split("\n").map(function (line) { return line.trim(); }).filter(function (line) {
      return line !== "" && line !== head && line.indexOf(head + "\n") !== 0 && line.indexOf("js-host-prelude") === -1;
    });
  }
  return [head].concat(frames).join("\n");
}
function format(value) {
  if (typeof value === "string") return value;
  if (value instanceof ErrorCtor) return errorText(value);
  if (typeof value === "number") return String(value);
  try {
    const json = stringify(value);
    return json === undefined ? String(value) : json;
  } catch (_) {
    return String(value);
  }
}
function describeError(error) {
  try {
    return error instanceof ErrorCtor ? errorText(error) : format(error);
  } catch (_) {
    return "The script threw a value that cannot be described";
  }
}
function fail(error) {
  if (state.finished) return;
  state.finished = true;
  state.ok = false;
  state.error = describeError(error);
}
function output(kind, value, mediaType) {
  if (state.finished) return;
  outputChars += value.length;
  outputItems++;
  if (outputChars > MAX_OUTPUT_CHARS || outputItems > MAX_OUTPUT_ITEMS) {
    const error = new RangeErrorCtor(
      "script output exceeded the limit of " + MAX_OUTPUT_CHARS + " characters or " + MAX_OUTPUT_ITEMS +
      " text(), image(), and console calls. Print a summary instead, or write large data to a file with a tool."
    );
    fail(error);
    throw error;
  }
  if (kind === "console") state.consoles.push(value);
  else if (kind === "image") state.images.push({ mediaType: mediaType, data: value });
  else state.texts.push(value);
}
function outputText(value) {
  if (value === undefined || value === null || (typeof value !== "object" && typeof value !== "function")) {
    return String(value);
  }
  const json = stringify(value);
  return json === undefined ? String(value) : json;
}
function text(value) {
  let rendered;
  try {
    rendered = outputText(value);
  } catch (error) {
    throw new TypeErrorCtor(error instanceof ErrorCtor ? error.message : String(error));
  }
  output("text", rendered, null);
}
const IMAGE_HELPERS_EXPECTS =
  'image expects a non-empty image URL string, an object with image_url, or an image block { type: "image", data, mimeType }';
function imageUrl(value) {
  if (typeof value === "string") return value;
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new TypeErrorCtor(IMAGE_HELPERS_EXPECTS);
  }
  if (value.image_url !== undefined) {
    if (typeof value.image_url !== "string") throw new TypeErrorCtor(IMAGE_HELPERS_EXPECTS);
    return value.image_url;
  }
  if (typeof value.type !== "string") throw new TypeErrorCtor(IMAGE_HELPERS_EXPECTS);
  if (value.type !== "image") {
    throw new TypeErrorCtor('image only accepts image blocks, got "' + value.type + '"');
  }
  if (typeof value.data !== "string" || value.data === "") throw new TypeErrorCtor("image expected image block data");
  if (value.data.toLowerCase().indexOf("data:") === 0) return value.data;
  return "data:;base64," + value.data;
}
function image(value) {
  if (state.finished) return;
  const url = imageUrl(value);
  if (url === "") throw new TypeErrorCtor(IMAGE_HELPERS_EXPECTS);
  const colon = url.indexOf(":");
  const scheme = colon === -1 ? "" : url.slice(0, colon).toLowerCase();
  if (scheme === "http" || scheme === "https") {
    throw new TypeErrorCtor("remote image URLs are not supported in tool outputs. Pass a base64 data URI instead");
  }
  const comma = url.indexOf(",");
  const header = comma === -1 ? [] : url.slice(colon + 1, comma).split(";");
  if (scheme !== "data" || comma === -1 || !header.some(function (part) { return part.toLowerCase() === "base64"; })) {
    throw new TypeErrorCtor("invalid image output. Pass a base64 data URI instead");
  }
  const data = url.slice(comma + 1).replace(/\s+/g, "");
  if (data.length === 0 || data.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(data)) {
    throw new TypeErrorCtor("invalid image output. The image data is not valid base64 (truncated or corrupted?)");
  }
  let checked;
  try {
    checked = parse(bridge("image", data, ""));
  } catch (_) {
    throw new ErrorCtor("js-host bridge returned a malformed image validation");
  }
  if (!checked || checked.ok !== true) {
    throw new TypeErrorCtor(checked && checked.error ? checked.error : "invalid image output");
  }
  output("image", data, checked.mediaType);
}
function exit() {
  if (state.finished) return;
  state.finished = true;
  state.ok = true;
  state.error = null;
  throw EXIT;
}
const consoleObj = {};
["log", "info", "warn", "error", "debug"].forEach(function (level) {
  consoleObj[level] = function () {
    const args = Array.prototype.slice.call(arguments);
    output("console", args.map(format).join(" "), null);
  };
});
Object.freeze(consoleObj);

const initialStore = __STORE_JSON__;
const stored = new Map();
for (const key of Object.keys(initialStore)) {
  if (typeof initialStore[key] === "string") stored.set(key, initialStore[key]);
}
const writes = new Map();
let storedChars = 0;
for (const entry of stored) storedChars += entry[0].length + entry[1].length;
const STORE_HINT =
  "store() is for small state such as IDs or summaries. Show images with image(), keep large data in variables, or write it to a file with a tool.";
function store(key, value) {
  if (state.finished) throw new ErrorCtor("the script has already finished");
  if (typeof key !== "string") throw new TypeErrorCtor("store() key must be a string");
  if (key === "") throw new TypeErrorCtor("store() key must be a non-empty string");
  const previous = stored.has(key) ? key.length + stored.get(key).length : 0;
  if (value === undefined) {
    if (stored.has(key)) {
      stored.delete(key);
      storedChars -= previous;
    }
    writes.set(key, undefined);
    return;
  }
  let json;
  try {
    json = stringify(value);
  } catch (error) {
    throw new TypeErrorCtor("store(" + stringify(key) + ") value is not JSON-serializable: " + format(error));
  }
  if (json === undefined) throw new TypeErrorCtor("store(" + stringify(key) + ") value is not JSON-serializable");
  if (json.length > MAX_STORE_VALUE_CHARS) {
    throw new RangeErrorCtor(
      "store(" + stringify(key) + ") value has " + json.length + " characters of JSON, more than the limit of " +
      MAX_STORE_VALUE_CHARS + " characters (256 KiB). " + STORE_HINT
    );
  }
  const next = storedChars - previous + key.length + json.length;
  if (next > MAX_STORE_TOTAL_CHARS) {
    throw new RangeErrorCtor(
      "store(" + stringify(key) + ") refused: store is full: stored values would exceed " + MAX_STORE_TOTAL_CHARS +
      " characters of JSON (1 MiB). Delete keys with store(key, undefined). " + STORE_HINT
    );
  }
  stored.set(key, json);
  storedChars = next;
  writes.set(key, json);
}
function load(key) {
  if (typeof key !== "string") throw new TypeErrorCtor("load() key must be a string");
  if (key === "") throw new TypeErrorCtor("load() key must be a non-empty string");
  const json = stored.get(key);
  return json === undefined ? undefined : parse(json);
}
function writesArray() {
  const entries = [];
  for (const entry of writes) {
    entries.push(entry[1] === undefined ? [entry[0]] : [entry[0], entry[1]]);
  }
  return entries;
}
function snapshot() {
  return stringify({
    ok: state.ok,
    finished: state.finished,
    error: state.error,
    texts: state.texts,
    consoles: state.consoles,
    images: state.images,
    calls: state.calls,
    writes: writesArray()
  });
}

function comparable(name) {
  return String(name).toLowerCase().replace(/[^a-z0-9]/g, "");
}
const comparableMap = new Map();
for (const tool of ALL_TOOLS) {
  if (typeof tool.name !== "string") continue;
  const key = comparable(tool.name);
  if (!comparableMap.has(key)) comparableMap.set(key, []);
  comparableMap.get(key).push(tool.name);
}
function toolCall(name, args) {
  if (state.finished) throw new ErrorCtor("the script has already finished");
  nestedCallCount++;
  if (nestedCallCount > MAX_NESTED_CALLS) {
    throw new RangeErrorCtor(
      "nested call limit: a script may make at most " + MAX_NESTED_CALLS +
      " nested tool calls; refused `" + name + "`"
    );
  }
  let argsJson;
  try {
    argsJson = stringify(args === undefined ? {} : args);
  } catch (error) {
    throw new TypeErrorCtor("tools." + name + " arguments are not JSON-serializable: " + format(error));
  }
  if (argsJson === undefined) throw new TypeErrorCtor("tools." + name + " arguments are not JSON-serializable");
  let raw;
  try {
    raw = bridge("tool", name, argsJson);
  } catch (error) {
    throw new ErrorCtor("js-host bridge failed: " + format(error));
  }
  let result;
  try {
    result = parse(raw);
  } catch (_) {
    throw new ErrorCtor("js-host bridge returned a malformed tool result");
  }
  state.calls.push({
    name: name,
    ok: !result.isError,
    callId: typeof result.callId === "string" ? result.callId : ""
  });
  if (result.isError) throw new ErrorCtor(result.content || ("tool `" + name + "` failed"));
  if (typeof result.structuredContent === "string") {
    try {
      return parse(result.structuredContent);
    } catch (error) {
      throw new ErrorCtor("structured_content is not valid JSON: " + format(error));
    }
  }
  if (Array.isArray(result.images) && result.images.length > 0) {
    const blocks = result.images.map(function (img) {
      return { type: "image", data: img.data, mimeType: img.mediaType };
    });
    return blocks.length === 1 ? blocks[0] : blocks;
  }
  return typeof result.content === "string" ? result.content : "";
}
function promiseTool(name) {
  return function () {
    try {
      return Promise.resolve(toolCall(name, arguments[0]));
    } catch (error) {
      return Promise.reject(error);
    }
  };
}
const toolsTarget = Object.create(null);
for (const tool of ALL_TOOLS) {
  if (typeof tool.name === "string") toolsTarget[tool.name] = promiseTool(tool.name);
}
function resolveComparable(prop) {
  if (typeof prop !== "string") return prop;
  if (Object.prototype.hasOwnProperty.call(toolsTarget, prop)) return prop;
  const candidates = comparableMap.get(comparable(prop)) || [];
  return candidates.length === 1 ? candidates[0] : prop;
}
const tools = new Proxy(toolsTarget, {
  get: function (target, prop, receiver) {
    if (typeof prop !== "string") return Reflect.get(target, prop, receiver);
    if (prop === "then" || prop === "toJSON") return Reflect.get(target, prop, receiver);
    if (Object.prototype.hasOwnProperty.call(target, prop)) return target[prop];
    const resolved = resolveComparable(prop);
    if (Object.prototype.hasOwnProperty.call(target, resolved)) return target[resolved];
    const fallback = promiseTool(prop);
    Object.defineProperty(target, prop, { value: fallback, enumerable: true, configurable: true, writable: true });
    return fallback;
  }
});

function describeTool(name) {
  if (typeof name !== "string") throw new TypeErrorCtor("describeTool() expects a tool name");
  let raw;
  try {
    raw = bridge("describe", name, "");
  } catch (error) {
    throw new ErrorCtor("js-host bridge failed: " + format(error));
  }
  let described;
  try {
    described = parse(raw);
  } catch (_) {
    throw new ErrorCtor("js-host bridge returned a malformed tool description");
  }
  if (described === null || described === undefined) return undefined;
  let parameters = described.parameters;
  if (typeof parameters === "string") {
    try { parameters = parse(parameters); } catch (_) {}
  }
  let outputSchema = described.outputSchema;
  if (typeof outputSchema === "string") {
    try { outputSchema = parse(outputSchema); } catch (_) {}
  }
  let namespace;
  if (described.namespace !== null && described.namespace !== undefined) {
    namespace = { name: described.namespace.name, description: described.namespace.description };
    if (typeof described.namespace.instructions === "string") namespace.instructions = described.namespace.instructions;
    Object.freeze(namespace);
  }
  const result = { name: described.name, description: described.description, parameters: parameters };
  if (outputSchema !== null && outputSchema !== undefined) result.outputSchema = outputSchema;
  if (namespace !== undefined) result.namespace = namespace;
  return Object.freeze(result);
}
function searchTools(query, options) {
  if (typeof query !== "string") throw new TypeErrorCtor("searchTools() expects a query string");
  let limit = 8;
  let namespace;
  if (options !== undefined && options !== null) {
    if (typeof options !== "object" || Array.isArray(options)) {
      throw new TypeErrorCtor("searchTools() options must be an object");
    }
    if (options.limit !== undefined) {
      if (typeof options.limit !== "number" || !Number.isInteger(options.limit) || options.limit <= 0) {
        throw new TypeErrorCtor("searchTools() limit must be a positive integer");
      }
      limit = options.limit;
    }
    if (options.namespace !== undefined && options.namespace !== null) {
      if (typeof options.namespace !== "string") throw new TypeErrorCtor("searchTools() namespace must be a string");
      namespace = options.namespace;
    }
  }
  const text = query.toLowerCase().trim();
  const terms = text === "" ? [] : text.split(/\s+/);
  const ranked = [];
  for (const tool of ALL_TOOLS) {
    if (namespace !== undefined) {
      const described = describeTool(tool.name);
      const name = described && described.namespace ? described.namespace.name : undefined;
      if (name === undefined || comparable(name) !== comparable(namespace)) continue;
    }
    const name = tool.name.toLowerCase();
    const description = String(tool.description || "").toLowerCase();
    let score = 0;
    if (terms.length === 0) score = 1;
    else {
      let matched = true;
      for (const term of terms) {
        if (name === term) score += 12;
        else if (name.indexOf(term) === 0) score += 8;
        else if (name.indexOf(term) !== -1) score += 5;
        else if (description.indexOf(term) !== -1) score += 1;
        else { matched = false; break; }
      }
      if (!matched) continue;
    }
    ranked.push({ name: tool.name, description: tool.description, score: score });
  }
  ranked.sort(function (left, right) {
    if (right.score !== left.score) return right.score - left.score;
    return left.name < right.name ? -1 : left.name > right.name ? 1 : 0;
  });
  return ranked.slice(0, limit).map(function (entry) {
    return Object.freeze({ name: entry.name, description: entry.description });
  });
}

Object.defineProperty(globalThis, "console", { value: consoleObj, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "text", { value: text, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "image", { value: image, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "exit", { value: exit, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "store", { value: store, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "load", { value: load, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "tools", { value: tools, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "ALL_TOOLS", { value: ALL_TOOLS, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "searchTools", { value: searchTools, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "describeTool", { value: describeTool, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "__lca_snapshot", {
  value: snapshot,
  enumerable: false,
  writable: false,
  configurable: false
});
const code = __CODE_JSON__;
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
let fn;
try {
  fn = new AsyncFunction(code);
} catch (error) {
  fail(error);
  return Promise.resolve(snapshot());
}
let promise;
try {
  promise = fn();
} catch (error) {
  fail(error);
  return Promise.resolve(snapshot());
}
return Promise.resolve(promise).then(
  function (value) {
    if (!state.finished) {
      if (value !== undefined) {
        let json;
        let serialised = true;
        try {
          json = stringify(value);
        } catch (error) {
          fail(new TypeErrorCtor("The script return value is not JSON-serializable: " + format(error)));
          serialised = false;
        }
        if (serialised && json === undefined) {
          fail(new TypeErrorCtor("The script return value is not JSON-serializable"));
          serialised = false;
        }
        if (serialised) {
          state.finished = true;
          state.ok = true;
          state.error = null;
          state.texts.push(typeof value === "string" ? value : (json === undefined ? String(value) : json));
        }
      } else {
        state.finished = true;
        state.ok = true;
        state.error = null;
      }
    }
    return snapshot();
  },
  function (error) {
    fail(error);
    return snapshot();
  }
);
})()"##;

#[derive(Default)]
struct RawState {
    ok: bool,
    error: Option<String>,
    texts: Vec<String>,
    consoles: Vec<String>,
    images: Vec<crate::ScriptImage>,
    calls: Vec<crate::NestedCallSummary>,
    writes: Vec<(String, Option<String>)>,
}

struct CallOutcome {
    ok: bool,
    content: String,
    images: Vec<crate::ScriptImage>,
}

struct JsHostWasm;

impl SchemaGuest for JsHostWasm {
    fn get_schema() -> Schema {
        Schema {
            name: crate::TOOL_NAME.to_string(),
            description: "Runs JavaScript as the body of an async function in a sandboxed QuickJS VM. \
                Calls other tools with `await tools.<name>(args)` (sequential; Promise.all keeps order), plus \
                searchTools(query), describeTool(name) and ALL_TOOLS over the callable set, text(), console.*, \
                image(dataUrlOrImageBlock), store(key, value)/load(key), exit() and a top-level return. At most 64 \
                nested calls; first-line `// @options: {\"max_output_tokens\": n, \"timeout_ms\": n}`. Output \
                starts with Script completed|failed and wall time. Omitting `code` runs the fixed engine probe."
                .to_string(),
            parameters: r#"{"type":"object","properties":{"code":{"type":"string","description":"JavaScript body of an async function (top-level await/return); omit for the fixed engine probe."}}}"#.to_string(),
            output_schema: None,
            extras: Vec::new(),
        }
    }
}

impl ExecuteTrait for JsHostWasm {
    fn run(call: ToolCall) -> WasmResult {
        let outcome = handle_call(&call.arguments);
        WasmResult {
            call_id: call.call_id,
            status: if outcome.ok {
                ToolStatus::Ok
            } else {
                ToolStatus::Error
            },
            content: Some(outcome.content),
            truncated: false,
            images: outcome
                .images
                .into_iter()
                .map(|image| lca::ext::types::ImageContent {
                    media_type: image.media_type,
                    bytes: image.bytes,
                })
                .collect(),
            extras: Vec::new(),
        }
    }
}

fn handle_call(arguments: &str) -> CallOutcome {
    let parsed: Result<serde_json::Value, _> = serde_json::from_str(arguments);
    let code = match parsed {
        Ok(value) => value
            .get("code")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        Err(_) => {
            return CallOutcome {
                ok: false,
                content: "js-host: arguments must be a JSON object".to_string(),
                images: Vec::new(),
            };
        }
    };
    match code {
        None => match eval_probe() {
            Ok(value) => CallOutcome {
                ok: true,
                content: format!("quickjs result {value}"),
                images: Vec::new(),
            },
            Err(reason) => CallOutcome {
                ok: false,
                content: reason,
                images: Vec::new(),
            },
        },
        Some(source) => run_script_source(&source),
    }
}

fn run_script_source(source: &str) -> CallOutcome {
    let parsed = match crate::parse_script_source(source) {
        Ok(parsed) => parsed,
        Err(reason) => {
            let framed = crate::frame_script_output(
                false,
                0,
                &[],
                &[],
                &[],
                Some(&reason),
                crate::DEFAULT_MAX_OUTPUT_TOKENS,
            );
            return CallOutcome {
                ok: false,
                content: framed,
                images: Vec::new(),
            };
        }
    };
    let session_id = lca::host::session_turns::session_id();
    let state_key = crate::store_state_key(session_id.as_deref());
    let stored_document = crate::decode_store_document(lca::host::state::read(&state_key));
    let store_json = crate::store_snapshot_json(&stored_document);
    let tools_json = host_tools_json();
    let started = Instant::now();
    let mut state = execute_in_vm(
        parsed.code,
        parsed.options.timeout_ms,
        &tools_json,
        &store_json,
    );
    let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    // Store writes are committed only on script success (ADR-0060 P2); a
    // failed or interrupted script leaves the prior document untouched.
    if state.ok && state.error.is_none() && !state.writes.is_empty() {
        let mut document = stored_document;
        crate::apply_store_writes(&mut document, &state.writes);
        match serde_json::to_vec(&document) {
            Ok(bytes) => {
                if let Err(err) = lca::host::state::write(&state_key, &bytes) {
                    state.ok = false;
                    state.error = Some(format!(
                        "could not save codemode state: {}",
                        state_error_text(err)
                    ));
                }
            }
            Err(err) => {
                state.ok = false;
                state.error = Some(format!("could not encode codemode state: {err}"));
            }
        }
    }
    let ok = state.ok && state.error.is_none();
    let framed = crate::frame_script_output(
        ok,
        wall_ms,
        &state.texts,
        &state.consoles,
        &state.calls,
        state.error.as_deref(),
        parsed.options.max_output_tokens,
    );
    CallOutcome {
        ok,
        content: framed,
        images: if ok { state.images } else { Vec::new() },
    }
}

fn state_error_text(err: lca::host::state::Error) -> String {
    match err {
        lca::host::state::Error::Invalid(detail) => format!("invalid: {detail}"),
        lca::host::state::Error::Permission(detail) => format!("permission: {detail}"),
        lca::host::state::Error::Io(detail) => format!("io: {detail}"),
    }
}

fn host_tools_json() -> String {
    let items: Vec<serde_json::Value> = lca::host::tools::list_tools()
        .into_iter()
        .map(|tool| {
            serde_json::json!({
                "name": tool.name,
                "description": tool.description,
            })
        })
        .collect();
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string())
}

fn bridge_call(op: &str, a: &str, b: &str, nested_calls: &Rc<Cell<u32>>) -> String {
    match op {
        "tool" => {
            let next = nested_calls.get().saturating_add(1);
            if next > crate::MAX_NESTED_CALLS {
                return serde_json::json!({
                    "callId": "",
                    "isError": true,
                    "content": format!(
                        "nested call limit: a script may make at most {} nested tool calls; refused `{a}`",
                        crate::MAX_NESTED_CALLS
                    ),
                    "structuredContent": serde_json::Value::Null,
                    "images": [],
                })
                .to_string();
            }
            nested_calls.set(next);
            if a == crate::TOOL_NAME {
                return serde_json::json!({
                    "callId": "",
                    "isError": true,
                    "content": "recursive `codemode` calls are refused: a script cannot run another codemode script",
                    "structuredContent": serde_json::Value::Null,
                    "images": [],
                })
                .to_string();
            }
            let result = lca::host::tools::execute_tool_rich(a, b);
            let images: Vec<serde_json::Value> = result
                .images
                .into_iter()
                .map(|image| {
                    serde_json::json!({
                        "mediaType": image.media_type,
                        "data": lca_protocol::base64_encode(&image.bytes),
                    })
                })
                .collect();
            serde_json::json!({
                "callId": result.call_id,
                "isError": result.is_error,
                "content": result.content,
                "structuredContent": result.structured_content,
                "images": images,
            })
            .to_string()
        }
        "describe" => match lca::host::tools::describe_tool(a) {
            Some(described) => serde_json::json!({
                "name": described.name,
                "description": described.description,
                "parameters": described.parameters,
                "outputSchema": described.output_schema,
                "namespace": described.namespace.map(|namespace| serde_json::json!({
                    "name": namespace.name,
                    "description": namespace.description,
                    "instructions": namespace.instructions,
                })),
            })
            .to_string(),
            None => "null".to_string(),
        },
        "image" => match crate::decode_image_base64(a) {
            Ok(image) => serde_json::json!({
                "ok": true,
                "mediaType": image.media_type,
            })
            .to_string(),
            Err(reason) => serde_json::json!({
                "ok": false,
                "error": reason,
            })
            .to_string(),
        },
        _ => serde_json::json!({
            "ok": false,
            "error": format!("js-host: unknown bridge operation `{op}`"),
        })
        .to_string(),
    }
}

fn execute_in_vm(code: &str, timeout_ms: u64, tools_json: &str, store_json: &str) -> RawState {
    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(_) => {
            return RawState {
                ok: false,
                error: Some("js-host: could not create QuickJS runtime".to_string()),
                ..RawState::default()
            };
        }
    };
    runtime.set_memory_limit(QUICKJS_HEAP_BYTES);
    runtime.set_max_stack_size(QUICKJS_STACK_BYTES);

    let timed_out = Rc::new(Cell::new(false));
    let budget_hit = Rc::new(Cell::new(false));
    let polls = Rc::new(Cell::new(0u32));
    let start = Instant::now();
    let deadline = Duration::from_millis(timeout_ms);
    {
        let timed_out = Rc::clone(&timed_out);
        let budget_hit = Rc::clone(&budget_hit);
        let polls = Rc::clone(&polls);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            let next = polls.get().wrapping_add(1);
            polls.set(next);
            if next % POLLS_PER_CLOCK_CHECK == 0 && start.elapsed() >= deadline {
                timed_out.set(true);
                return true;
            }
            if next >= POLL_BUDGET {
                budget_hit.set(true);
                return true;
            }
            false
        })));
    }

    let context = match Context::full(&runtime) {
        Ok(context) => context,
        Err(_) => {
            return RawState {
                ok: false,
                error: Some("js-host: could not create QuickJS context".to_string()),
                ..RawState::default()
            };
        }
    };

    let code_json = match serde_json::to_string(code) {
        Ok(json) => json,
        Err(err) => {
            return RawState {
                ok: false,
                error: Some(format!("js-host: could not encode script source: {err}")),
                ..RawState::default()
            };
        }
    };
    let script = PRELUDE_TEMPLATE
        .replace("__MAX_OUTPUT_CHARS__", &crate::MAX_OUTPUT_CHARS.to_string())
        .replace("__MAX_OUTPUT_ITEMS__", &crate::MAX_OUTPUT_ITEMS.to_string())
        .replace("__MAX_NESTED_CALLS__", &crate::MAX_NESTED_CALLS.to_string())
        .replace(
            "__MAX_STORE_VALUE_CHARS__",
            &crate::MAX_STORE_VALUE_CHARS.to_string(),
        )
        .replace(
            "__MAX_STORE_TOTAL_CHARS__",
            &crate::MAX_STORE_TOTAL_CHARS.to_string(),
        )
        .replace("__TOOLS_JSON__", tools_json)
        .replace("__STORE_JSON__", store_json)
        .replace("__CODE_JSON__", &code_json);

    let nested_calls = Rc::new(Cell::new(0u32));
    let outcome: Result<String, JsError> = context.with(|ctx| {
        let calls = Rc::clone(&nested_calls);
        let bridge = Function::new(
            ctx.clone(),
            move |op: String, a: String, b: String| -> String { bridge_call(&op, &a, &b, &calls) },
        )?;
        ctx.globals().set("__lca_bridge", bridge)?;
        let promise: Promise = ctx.eval(script)?;
        promise.finish::<String>()
    });
    match outcome {
        Ok(json) => parse_state(&json).unwrap_or_else(|reason| RawState {
            ok: false,
            error: Some(format!("js-host: script result was malformed: {reason}")),
            ..RawState::default()
        }),
        Err(err) => {
            runtime.set_interrupt_handler(None);
            let was_timeout = timed_out.get();
            let was_budget = budget_hit.get();
            let exception_text = if was_timeout || was_budget || matches!(err, JsError::WouldBlock)
            {
                None
            } else {
                context.with(|ctx| {
                    if ctx.has_exception() {
                        let value = ctx.catch();
                        Some(describe_exception(&ctx, value))
                    } else {
                        Some(err.to_string())
                    }
                })
            };
            let mut state = context
                .with(|ctx| ctx.eval::<String, _>("__lca_snapshot()"))
                .ok()
                .and_then(|json| parse_state(&json).ok())
                .unwrap_or_default();
            state.ok = false;
            state.error = Some(if was_timeout {
                format!("Script timed out: Execution timed out after {timeout_ms} ms")
            } else if was_budget {
                format!(
                    "Script timed out: the sandbox CPU budget ({POLL_BUDGET} interrupt polls) was reached before timeout_ms {timeout_ms} ms"
                )
            } else if matches!(err, JsError::WouldBlock) {
                "The script is waiting on a promise that can never settle: no tool call is pending, and timers do not exist here."
                    .to_string()
            } else {
                exception_text
                    .filter(|text| !text.is_empty())
                    .unwrap_or_else(|| "script failed".to_string())
            });
            state
        }
    }
}

fn parse_state(json: &str) -> Result<RawState, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| format!("invalid JSON: {err}"))?;
    let strings = |key: &str| -> Vec<String> {
        value
            .get(key)
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let texts = strings("texts");
    let consoles = strings("consoles");
    let mut images = Vec::new();
    if let Some(items) = value.get("images").and_then(serde_json::Value::as_array) {
        for item in items {
            let data = item
                .get("data")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "an image item has no base64 data".to_string())?;
            images.push(crate::decode_image_base64(data)?);
        }
    }
    let mut calls = Vec::new();
    if let Some(items) = value.get("calls").and_then(serde_json::Value::as_array) {
        for item in items {
            let Some(name) = item.get("name").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let ok = item
                .get("ok")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let call_id = item
                .get("callId")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            calls.push(crate::NestedCallSummary {
                name: name.to_string(),
                is_error: !ok,
                call_id,
            });
        }
    }
    let mut writes = Vec::new();
    if let Some(items) = value.get("writes").and_then(serde_json::Value::as_array) {
        for item in items {
            let Some(entry) = item.as_array() else {
                continue;
            };
            let Some(key) = entry.first().and_then(serde_json::Value::as_str) else {
                continue;
            };
            match entry.len() {
                1 => writes.push((key.to_string(), None)),
                2 => {
                    let Some(text) = entry.get(1).and_then(serde_json::Value::as_str) else {
                        continue;
                    };
                    writes.push((key.to_string(), Some(text.to_string())));
                }
                _ => {}
            }
        }
    }
    let error = value
        .get("error")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let ok = value
        .get("ok")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Ok(RawState {
        ok,
        error,
        texts,
        consoles,
        images,
        calls,
        writes,
    })
}

fn describe_exception<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> String {
    if let Some(object) = value.as_object() {
        let name: Option<String> = object.get("name").ok().flatten();
        let message: Option<String> = object.get("message").ok().flatten();
        if let Some(message) = message {
            let name = name.unwrap_or_else(|| "Error".to_string());
            return if message.is_empty() {
                name
            } else {
                format!("{name}: {message}")
            };
        }
    }
    if let Ok(Some(text)) = ctx.json_stringify(&value) {
        return text
            .to_string()
            .unwrap_or_else(|_| "script failed".to_string());
    }
    "script failed".to_string()
}

/// One fresh VM per call, evaluate the fixed P0 expression, drop the VM.
fn eval_probe() -> Result<i32, String> {
    let runtime = Runtime::new().map_err(|_| "js-host: could not create QuickJS runtime")?;
    runtime.set_memory_limit(QUICKJS_HEAP_BYTES);
    runtime.set_max_stack_size(QUICKJS_STACK_BYTES);
    let context =
        Context::full(&runtime).map_err(|_| "js-host: could not create QuickJS context")?;
    context
        .with(|ctx| ctx.eval::<i32, _>(crate::PROBE_EXPRESSION))
        .map_err(|_| "js-host: probe evaluation failed".to_string())
}

export_js_host!(JsHostWasm);
