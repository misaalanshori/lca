//! The dynamic `.js` extension loader shared by the `tool-catalog`, `command`
//! and `hooks` worlds (gh #192 P3, ADR-0060 decision 5).
//!
//! Discovery is live: project `<cwd>/.lca/extensions/js-host/*.js` are listed
//! only while `lca:host/trust.project-trusted()` is true, and global
//! `~/.lca/private/js-host/*.js` (the extension's `private` scope) load for
//! the user regardless of folder trust. Each world's guest instance keeps one
//! QuickJS runtime across calls; a change in the trust answer rebuilds it from
//! disk, so revocation drops project tools/hooks/commands without a restart,
//! and `/reload` (a fresh extension handle) re-reads the files. There is no
//! hot watcher.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::{Context, Error as JsError, Function, Promise, Runtime};
use serde::Deserialize;
use serde_json::Value;

use super::bridge;
use super::factory_prelude::PRELUDE;
use super::tool::host_ops;
use super::{POLL_BUDGET, POLLS_PER_CLOCK_CHECK, QUICKJS_HEAP_BYTES, QUICKJS_STACK_BYTES};
use crate::factory::{
    MAX_SCRIPTS, PRIVATE_SCOPE, PROJECT_SCRIPTS_DIR, ScriptFile, WORKSPACE_SCOPE, command_key,
    script_stem, tool_full_name, transform_module_source,
};
use crate::{DEFAULT_TIMEOUT_MS, MAX_SOURCE_BYTES};

/// One dynamic tool accepted from a script, after namespacing and validation.
#[derive(Debug, Clone)]
pub(crate) struct ToolMeta {
    /// The script-local key the JS map stores the handler under (`<stem>.<name>`).
    pub(crate) key: String,
    /// The model-visible, namespaced name (`js.<stem>.<name>`).
    pub(crate) full_name: String,
    /// Description shown to the model.
    pub(crate) description: String,
    /// JSON Schema text for the tool arguments.
    pub(crate) parameters: String,
    /// Exposure string (`direct`, `model-only`, `deferred`, `codemode`, `hidden`).
    pub(crate) exposure: String,
}

/// One dynamic `/js` command accepted from a script.
#[derive(Debug, Clone)]
pub(crate) struct CommandMeta {
    /// The script-local key (`<stem>.<command>`), also the `/js` argument.
    pub(crate) key: String,
    /// Description shown by `/js`.
    pub(crate) description: String,
}

/// The pre-tool verdict a JS hook returned, already mapped to the host shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HookVerdict {
    /// Let the call run.
    Allow,
    /// Deny the call with a model-visible reason.
    Deny(String),
    /// Replace the call's tool name and/or argument string.
    Replace { name: String, arguments: String },
}

#[derive(Debug, Clone, Default)]
struct Meta {
    tools: Vec<ToolMeta>,
    commands: Vec<CommandMeta>,
}

impl Meta {
    fn tool_by_full(&self, full_name: &str) -> Option<&ToolMeta> {
        self.tools.iter().find(|tool| tool.full_name == full_name)
    }
}

struct Loaded {
    context: Context,
    runtime: Runtime,
    trusted: bool,
    meta: Meta,
}

thread_local! {
    static LOADED: RefCell<Option<Loaded>> = RefCell::new(None);
}

#[derive(Deserialize)]
struct RawMeta {
    #[serde(default)]
    tools: Vec<RawTool>,
    #[serde(default)]
    commands: Vec<RawCommand>,
}

#[derive(Deserialize)]
struct RawTool {
    key: String,
    stem: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    parameters: String,
    #[serde(default)]
    exposure: String,
}

#[derive(Deserialize)]
struct RawCommand {
    key: String,
    stem: String,
    name: String,
    #[serde(default)]
    description: String,
}

fn report_script_error(stem: &str, message: &str) {
    let full = format!("js-host: script `{stem}` failed: {message}");
    host_ops::host_log("error", &full);
    host_ops::host_notify_once(&format!("js-script-{stem}"), &full);
}

fn report_collision(stem: &str, kind: &str, key: &str) {
    let full = format!(
        "js-host: script `{stem}` {kind} `{key}` collides with an existing {kind}; refused"
    );
    host_ops::host_log("error", &full);
    host_ops::host_notify_once(&format!("js-collision-{kind}-{key}"), &full);
}

fn list_scripts(
    scope: &str,
    origin: &'static str,
    dir: &str,
    files: &mut Vec<ScriptFile>,
    total: &mut usize,
    stems: &mut HashSet<String>,
) {
    let entries = match host_ops::host_fs_list(scope, dir) {
        Ok(entries) => entries,
        Err(err) => {
            if origin == "private" {
                report_script_error("loader", &format!("could not list {scope}:{dir}: {err}"));
            }
            return;
        }
    };
    let mut names: Vec<String> = entries
        .into_iter()
        .filter(|name| name.ends_with(crate::factory::SCRIPT_EXTENSION))
        .collect();
    names.sort();
    for name in names {
        let rel = if dir == "." || dir.is_empty() {
            name.clone()
        } else {
            format!("{dir}/{name}")
        };
        match host_ops::host_fs_stat(scope, &rel) {
            Ok(Some((true, _))) | Ok(None) => continue,
            Ok(Some((false, _))) => {}
            Err(err) => {
                report_script_error(&name, &format!("could not stat `{rel}`: {err}"));
                continue;
            }
        }
        if *total >= MAX_SCRIPTS {
            let message = format!(
                "js-host: at most {MAX_SCRIPTS} `.js` extension files load per scan; refusing `{name}`"
            );
            host_ops::host_log("error", &message);
            host_ops::host_notify_once("js-script-cap", &message);
            break;
        }
        let stem = match script_stem(&name) {
            Ok(stem) => stem,
            Err(reason) => {
                report_script_error(&name, &reason);
                continue;
            }
        };
        if !stems.insert(stem.clone()) {
            let full = format!(
                "js-host: script `{stem}` collides with another script of the same file name; the first loaded script wins"
            );
            host_ops::host_log("error", &full);
            host_ops::host_notify_once(&format!("js-collision-script-{stem}"), &full);
            continue;
        }
        *total += 1;
        let bytes = match host_ops::host_fs_read(scope, &rel) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(err) => {
                report_script_error(&stem, &format!("could not read `{rel}`: {err}"));
                continue;
            }
        };
        if bytes.len() > MAX_SOURCE_BYTES {
            report_script_error(
                &stem,
                &format!(
                    "script source is {} bytes; the maximum is {MAX_SOURCE_BYTES} bytes (256 KiB)",
                    bytes.len()
                ),
            );
            continue;
        }
        let source = match String::from_utf8(bytes) {
            Ok(source) => source,
            Err(_) => {
                report_script_error(&stem, "the file is not valid UTF-8");
                continue;
            }
        };
        match transform_module_source(&source) {
            Ok(source) => files.push(ScriptFile {
                stem,
                scope: origin,
                source,
            }),
            Err(reason) => report_script_error(&stem, &reason),
        }
    }
}

fn collect_files(trusted: bool) -> Vec<ScriptFile> {
    let mut files = Vec::new();
    let mut total = 0usize;
    let mut stems = HashSet::new();
    if trusted {
        list_scripts(
            WORKSPACE_SCOPE,
            "project",
            PROJECT_SCRIPTS_DIR,
            &mut files,
            &mut total,
            &mut stems,
        );
    }
    list_scripts(
        PRIVATE_SCOPE,
        "private",
        ".",
        &mut files,
        &mut total,
        &mut stems,
    );
    files
}

fn install_interrupt(runtime: &Runtime, timeout_ms: u64) -> (Rc<Cell<bool>>, Rc<Cell<bool>>) {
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
    (timed_out, budget_hit)
}

fn eval_promise(runtime: &Runtime, context: &Context, script: &str) -> Result<String, String> {
    let (timed_out, budget_hit) = install_interrupt(runtime, DEFAULT_TIMEOUT_MS);
    let script = script.to_string();
    let result: Result<String, JsError> = context.with(|ctx| {
        let promise: Promise = ctx.eval(script)?;
        promise.finish::<String>()
    });
    runtime.set_interrupt_handler(None);
    match result {
        Ok(value) => Ok(value),
        Err(err) => {
            if timed_out.get() {
                Err(format!(
                    "Script timed out: Execution timed out after {DEFAULT_TIMEOUT_MS} ms"
                ))
            } else if budget_hit.get() {
                Err(format!(
                    "Script timed out: the sandbox CPU budget ({POLL_BUDGET} interrupt polls) was reached"
                ))
            } else if matches!(err, JsError::WouldBlock) {
                Err("The script is waiting on a promise that can never settle".to_string())
            } else {
                Err(format!("script failed: {err}"))
            }
        }
    }
}

fn eval_sync(runtime: &Runtime, context: &Context, script: &str) -> Result<String, String> {
    let (timed_out, budget_hit) = install_interrupt(runtime, DEFAULT_TIMEOUT_MS);
    let result: Result<String, JsError> = context.with(|ctx| ctx.eval(script));
    runtime.set_interrupt_handler(None);
    match result {
        Ok(value) => Ok(value),
        Err(err) => {
            if timed_out.get() {
                Err(format!(
                    "Script timed out: Execution timed out after {DEFAULT_TIMEOUT_MS} ms"
                ))
            } else if budget_hit.get() {
                Err(format!(
                    "Script timed out: the sandbox CPU budget ({POLL_BUDGET} interrupt polls) was reached"
                ))
            } else {
                Err(format!("script failed: {err}"))
            }
        }
    }
}

fn parse_meta(raw: &str) -> Meta {
    let raw: RawMeta = match serde_json::from_str(raw) {
        Ok(meta) => meta,
        Err(err) => {
            let message = format!("js-host: the JS loader returned malformed metadata: {err}");
            host_ops::host_log("error", &message);
            host_ops::host_notify_once("js-loader", &message);
            return Meta::default();
        }
    };
    let mut meta = Meta::default();
    let mut seen = HashSet::new();
    for tool in raw.tools {
        let full_name = match tool_full_name(&tool.stem, &tool.name) {
            Ok(name) => name,
            Err(reason) => {
                report_script_error(&tool.stem, &reason);
                continue;
            }
        };
        if !seen.insert(full_name.clone()) {
            report_collision(&tool.stem, "tool", &full_name);
            continue;
        }
        if !matches!(
            tool.exposure.as_str(),
            "direct" | "model-only" | "deferred" | "codemode" | "hidden"
        ) {
            report_script_error(
                &tool.stem,
                &format!(
                    "tool `{}` declares unknown exposure `{}`",
                    tool.name, tool.exposure
                ),
            );
            continue;
        }
        if serde_json::from_str::<Value>(&tool.parameters).is_err() {
            report_script_error(
                &tool.stem,
                &format!(
                    "tool `{}` parameters are not valid JSON Schema text",
                    tool.name
                ),
            );
            continue;
        }
        let key = if tool.key.is_empty() {
            format!("{}.{}", tool.stem, tool.name)
        } else {
            tool.key
        };
        meta.tools.push(ToolMeta {
            key,
            full_name,
            description: tool.description,
            parameters: tool.parameters,
            exposure: tool.exposure,
        });
    }
    let mut seen_commands = HashSet::new();
    for command in raw.commands {
        let key = match command_key(&command.stem, &command.name) {
            Ok(key) => key,
            Err(reason) => {
                report_script_error(&command.stem, &reason);
                continue;
            }
        };
        if !seen_commands.insert(key.clone()) {
            report_collision(&command.stem, "command", &key);
            continue;
        }
        let _ = command.key;
        meta.commands.push(CommandMeta {
            key,
            description: command.description,
        });
    }
    meta
}

fn rebuild(trusted: bool) -> Result<Loaded, String> {
    let files = collect_files(trusted);
    let runtime = Runtime::new().map_err(|_| "could not create QuickJS runtime".to_string())?;
    runtime.set_memory_limit(QUICKJS_HEAP_BYTES);
    runtime.set_max_stack_size(QUICKJS_STACK_BYTES);
    let context =
        Context::full(&runtime).map_err(|_| "could not create QuickJS context".to_string())?;
    let setup: Result<(), JsError> = context.with(|ctx| {
        let bridge_fn = Function::new(ctx.clone(), |op: String, payload: String| -> String {
            bridge::bridge_op(&op, &payload)
        })?;
        ctx.globals().set("__lca_bridge", bridge_fn)?;
        Ok(())
    });
    if let Err(err) = setup {
        return Err(format!("the JS loader failed: {err}"));
    }
    if let Err(err) = eval_promise(&runtime, &context, PRELUDE) {
        return Err(format!("the JS loader failed: {err}"));
    }
    for file in &files {
        let expression = format!(
            "__lca_load_module({}, {})",
            serde_json::to_string(&file.stem)
                .map_err(|err| format!("could not encode the JS extension file name: {err}"))?,
            serde_json::to_string(&file.source)
                .map_err(|err| format!("could not encode the JS extension source: {err}"))?,
        );
        if let Err(err) = eval_promise(&runtime, &context, &expression) {
            report_script_error(&file.stem, &err);
            let disable = format!(
                "__lca_disable({}, {})",
                serde_json::to_string(&file.stem).unwrap_or_else(|_| "\"\"".to_string()),
                serde_json::to_string(&err).unwrap_or_else(|_| "\"\"".to_string()),
            );
            let _ = eval_sync(&runtime, &context, &disable);
        }
    }
    let raw_meta = match eval_sync(&runtime, &context, "__lca_meta()") {
        Ok(meta) => meta,
        Err(err) => return Err(format!("the JS loader failed: {err}")),
    };
    let meta = parse_meta(&raw_meta);
    Ok(Loaded {
        context,
        runtime,
        trusted,
        meta,
    })
}

/// Make sure the current world's guest has the right script set loaded for the
/// live folder-trust answer. Rebuilds when the answer changes.
pub(crate) fn ensure_loaded() -> Result<(), String> {
    let trusted = host_ops::host_project_trusted();
    let stale = LOADED.with(|cell| match &*cell.borrow() {
        Some(loaded) => loaded.trusted != trusted,
        None => true,
    });
    if stale {
        match rebuild(trusted) {
            Ok(loaded) => LOADED.with(|cell| {
                *cell.borrow_mut() = Some(loaded);
            }),
            Err(err) => {
                let message = format!("js-host: could not load JS extensions: {err}");
                host_ops::host_log("error", &message);
                host_ops::host_notify_once("js-loader", &message);
                return Err(message);
            }
        }
    }
    Ok(())
}

fn eval_loaded(expression: &str) -> Result<String, String> {
    LOADED.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(loaded) = borrow.as_mut() else {
            return Err("the JS extension loader is not initialized".to_string());
        };
        eval_promise(&loaded.runtime, &loaded.context, expression)
    })
}

fn eval_loaded_sync(expression: &str) -> Result<String, String> {
    LOADED.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(loaded) = borrow.as_mut() else {
            return Err("the JS extension loader is not initialized".to_string());
        };
        eval_sync(&loaded.runtime, &loaded.context, expression)
    })
}

/// The accepted dynamic tools for the current trust state.
pub(crate) fn tools() -> Vec<ToolMeta> {
    if ensure_loaded().is_err() {
        return Vec::new();
    }
    LOADED.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|loaded| loaded.meta.tools.clone())
            .unwrap_or_default()
    })
}

/// Invoke one dynamic tool by its model-visible namespaced name. Returns the
/// tool's text content or a contained error sentence.
pub(crate) fn invoke_tool(
    full_name: &str,
    arguments: &str,
    call_id: &str,
) -> Result<String, String> {
    ensure_loaded()?;
    let key = LOADED.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|loaded| {
                loaded
                    .meta
                    .tool_by_full(full_name)
                    .map(|tool| tool.key.clone())
            })
            .ok_or_else(|| format!("unknown JS tool `{full_name}`"))
    })?;
    let expression = format!(
        "__lca_invoke_tool({}, {}, {})",
        serde_json::to_string(&key).unwrap_or_else(|_| "\"\"".to_string()),
        serde_json::to_string(arguments).unwrap_or_else(|_| "\"\"".to_string()),
        serde_json::to_string(call_id).unwrap_or_else(|_| "\"\"".to_string()),
    );
    let raw = eval_loaded(&expression)?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("the JS tool returned a malformed answer: {err}"))?;
    if value.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(value
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    } else {
        Err(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("the JS tool failed")
            .to_string())
    }
}

/// The accepted `/js` commands for the current trust state.
pub(crate) fn commands() -> Vec<CommandMeta> {
    if ensure_loaded().is_err() {
        return Vec::new();
    }
    LOADED.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|loaded| loaded.meta.commands.clone())
            .unwrap_or_default()
    })
}

/// True when a command key (`<stem>.<command>`) is registered.
pub(crate) fn has_command(key: &str) -> bool {
    commands().iter().any(|command| command.key == key)
}

/// Invoke one `/js` command by its `<stem>.<command>` key, returning the text
/// its handler answered (or a contained error sentence).
pub(crate) fn invoke_command(key: &str, argument: &str) -> Result<String, String> {
    ensure_loaded()?;
    if !has_command(key) {
        return Err(format!(
            "no JS command `{key}`; run /js to list the registered commands"
        ));
    }
    let expression = format!(
        "__lca_invoke_command({}, {})",
        serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_string()),
        serde_json::to_string(argument).unwrap_or_else(|_| "\"\"".to_string()),
    );
    let raw = eval_loaded(&expression)?;
    let value: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("the JS command returned a malformed answer: {err}"))?;
    if value.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(value
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    } else {
        Err(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("the JS command failed")
            .to_string())
    }
}

/// Run the JS handlers registered for one hook event, one handler per
/// evaluation with its own interrupt budget, returning the first pre-tool
/// verdict (or Allow). A failing or interrupted handler disables only its own
/// script with one notice naming it; the next handler still runs. For
/// `pre-tool-use` an interrupted handler blocks the call rather than turning a
/// guard into approval.
pub(crate) fn invoke_hook(event: &str, payload_json: &str) -> HookVerdict {
    if ensure_loaded().is_err() {
        return HookVerdict::Allow;
    }
    let list_expression = format!(
        "__lca_hook_list({})",
        serde_json::to_string(event).unwrap_or_else(|_| "\"\"".to_string()),
    );
    let stems: Vec<String> = match eval_loaded_sync(&list_expression)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
    {
        Some(stems) => stems,
        None => return HookVerdict::Allow,
    };
    let mut interrupted: Option<String> = None;
    for (index, stem) in stems.iter().enumerate() {
        let expression = format!(
            "__lca_invoke_hook({}, {}, {})",
            serde_json::to_string(event).unwrap_or_else(|_| "\"\"".to_string()),
            index,
            serde_json::to_string(payload_json).unwrap_or_else(|_| "\"{}\"".to_string()),
        );
        let raw = match eval_loaded(&expression) {
            Ok(raw) => raw,
            Err(err) => {
                report_script_error(stem, &err);
                let disable = format!(
                    "__lca_disable({}, {})",
                    serde_json::to_string(stem).unwrap_or_else(|_| "\"\"".to_string()),
                    serde_json::to_string(&err).unwrap_or_else(|_| "\"\"".to_string()),
                );
                let _ = eval_loaded_sync(&disable);
                if event == "pre-tool-use" && is_interrupt_error(&err) {
                    interrupted.get_or_insert_with(|| format!("the hook of {stem} did not finish"));
                }
                continue;
            }
        };
        let value: Value = match serde_json::from_str(&raw) {
            Ok(value) => value,
            Err(_) => continue,
        };
        match value.get("action").and_then(Value::as_str) {
            Some("deny") if interrupted.is_none() => {
                return HookVerdict::Deny(
                    value
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("blocked by a JS hook")
                        .to_string(),
                );
            }
            Some("replace") if interrupted.is_none() => {
                return HookVerdict::Replace {
                    name: value
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    arguments: value
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_string(),
                };
            }
            _ => {}
        }
    }
    if let Some(reason) = interrupted {
        return HookVerdict::Deny(reason);
    }
    HookVerdict::Allow
}

fn is_interrupt_error(message: &str) -> bool {
    message.starts_with("Script timed out") || message.contains("promise that can never settle")
}
