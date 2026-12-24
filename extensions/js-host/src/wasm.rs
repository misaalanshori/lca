//! The `wasm32-wasip2` delivery: the `tool` world's schema and execute exports
//! over the embedded QuickJS engine (`rquickjs 0.15`).

#![allow(unsafe_code)] // generated wit-bindgen export shims.

wit_bindgen::generate!({
    path: "../../wit",
    world: "tool",
    export_macro_name: "export_js_host",
    with: {
        "lca:host/session-turns@0.7.0": generate,
        "lca:host/types@0.7.0": generate,
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/process@0.7.0": generate,
        "lca:host/pty@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/tools@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
    },
});

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use exports::lca::ext::execute::{Guest as ExecuteTrait, ToolResult as WasmResult};
use exports::lca::ext::tool_schema::{Guest as SchemaGuest, Schema};
use lca::ext::types::{ToolCall, ToolStatus};
use rquickjs::{Context, Ctx, Error as JsError, Promise, Runtime, Value};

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

const PRELUDE_TEMPLATE: &str = r#"(function () {
"use strict";
const stringify = JSON.stringify;
const ErrorCtor = Error;
const RangeErrorCtor = RangeError;
const TypeErrorCtor = TypeError;
const MAX_OUTPUT_CHARS = __MAX_OUTPUT_CHARS__;
const MAX_OUTPUT_ITEMS = __MAX_OUTPUT_ITEMS__;
const state = { ok: false, finished: false, error: null, texts: [], consoles: [] };
let outputChars = 0;
let outputItems = 0;
const EXIT = Object.freeze({});

function errorText(error) {
  if (!(error instanceof ErrorCtor)) return format(error);
  const name = error.name === undefined ? "Error" : String(error.name);
  const message = error.message === undefined ? "" : String(error.message);
  const head = message ? name + ": " + message : name;
  let frames = [];
  if (typeof error.stack === "string") {
    frames = error.stack.split("\n").map((line) => line.trim()).filter((line) =>
      line !== "" && line !== head && !line.startsWith(head + "\n") && !line.includes("js-host-prelude")
    );
  }
  return [head, ...frames].join("\n");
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
function output(kind, value) {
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
  output("text", rendered);
}
function exit() {
  if (state.finished) return;
  state.finished = true;
  state.ok = true;
  state.error = null;
  throw EXIT;
}
const consoleObj = {};
for (const level of ["log", "info", "warn", "error", "debug"]) {
  consoleObj[level] = (...args) => output("console", args.map(format).join(" "));
}
Object.freeze(consoleObj);
Object.defineProperty(globalThis, "console", { value: consoleObj, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "text", { value: text, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "exit", { value: exit, enumerable: true, writable: false, configurable: false });
Object.defineProperty(globalThis, "__lca_snapshot", {
  value: () => stringify(state),
  enumerable: false,
  writable: false,
  configurable: false,
});
const code = __CODE_JSON__;
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
let fn;
try {
  fn = new AsyncFunction(code);
} catch (error) {
  fail(error);
  return Promise.resolve(stringify(state));
}
let promise;
try {
  promise = fn();
} catch (error) {
  fail(error);
  return Promise.resolve(stringify(state));
}
return Promise.resolve(promise).then(
  (value) => {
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
    return stringify(state);
  },
  (error) => {
    fail(error);
    return stringify(state);
  }
);
})()"#;

#[derive(Default)]
struct RawState {
    ok: bool,
    error: Option<String>,
    texts: Vec<String>,
    consoles: Vec<String>,
}

struct JsHostWasm;

impl SchemaGuest for JsHostWasm {
    fn get_schema() -> Schema {
        Schema {
            name: crate::TOOL_NAME.to_string(),
            description: "Runs JavaScript as the body of an async function in a sandboxed QuickJS VM (no host powers), or evaluates the fixed P0 probe when `code` is omitted. Supports text(), console.*, exit(), // @options max_output_tokens/timeout_ms; output starts with Script completed|failed and wall time.".to_string(),
            parameters: r#"{"type":"object","properties":{"code":{"type":"string","description":"JavaScript body of an async function (top-level await/return); omit for the fixed P0 probe."}}}"#.to_string(),
            output_schema: None,
            extras: Vec::new(),
        }
    }
}

impl ExecuteTrait for JsHostWasm {
    fn run(call: ToolCall) -> WasmResult {
        let (ok, content) = handle_call(&call.arguments);
        WasmResult {
            call_id: call.call_id,
            status: if ok {
                ToolStatus::Ok
            } else {
                ToolStatus::Error
            },
            content: Some(content),
            truncated: false,
            images: Vec::new(),
            extras: Vec::new(),
        }
    }
}

fn handle_call(arguments: &str) -> (bool, String) {
    let parsed: Result<serde_json::Value, _> = serde_json::from_str(arguments);
    let code = match parsed {
        Ok(value) => value
            .get("code")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        Err(_) => {
            return (
                false,
                "js-host: arguments must be a JSON object".to_string(),
            );
        }
    };
    match code {
        None => match eval_probe() {
            Ok(value) => (true, format!("quickjs result {value}")),
            Err(reason) => (false, reason),
        },
        Some(source) => run_script_source(&source),
    }
}

fn run_script_source(source: &str) -> (bool, String) {
    let parsed = match crate::parse_script_source(source) {
        Ok(parsed) => parsed,
        Err(reason) => {
            let framed = crate::frame_script_output(
                false,
                0,
                &[],
                &[],
                Some(&reason),
                crate::DEFAULT_MAX_OUTPUT_TOKENS,
            );
            return (false, framed);
        }
    };
    let started = Instant::now();
    let state = execute_in_vm(parsed.code, parsed.options.timeout_ms);
    let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let ok = state.ok && state.error.is_none();
    let framed = crate::frame_script_output(
        ok,
        wall_ms,
        &state.texts,
        &state.consoles,
        state.error.as_deref(),
        parsed.options.max_output_tokens,
    );
    (ok, framed)
}

fn execute_in_vm(code: &str, timeout_ms: u64) -> RawState {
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
        .replace("__CODE_JSON__", &code_json);

    let outcome: Result<String, JsError> = context.with(|ctx| {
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
    let texts = value
        .get("texts")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let consoles = value
        .get("consoles")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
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
