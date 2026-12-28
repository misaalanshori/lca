//! Headless mode: one turn, the `--json` envelope, and the exit-code map
//! (S3's ceiling split; the documented contract is `docs/headless.md`).

use super::exit;
use crate::{
    HeadlessPrompt, apply_enablement, data_dir, load_config_flags, lock, no_model_message,
    skills_roots,
};
// Gated with its only use site below (the compaction-default block).
#[cfg(feature = "bundled-compaction-default")]
use crate::extension_capabilities;
use lca_config::Config;
use lca_core::{Agent, AgentConfig, StopReason, TurnEvent, TurnOutcome, TurnSink, TurnStatus};
use lca_permissions::GrantStore;
use lca_session::SessionStore;
use lca_tools::{CancelFlag, ToolExecutor};
use std::path::Path;
use std::sync::Arc;

/// Maps a turn outcome onto the documented exit codes.
///
/// Gh #626: the error class is read from the **turn's own outcome**, never from
/// a sink that outlives it, so a class from an earlier prompt cannot decide a
/// later prompt's code.
pub fn exit_code(outcome: &TurnOutcome, needed_approval: bool) -> i32 {
    if needed_approval {
        return exit::PERMISSION;
    }
    match outcome.status {
        TurnStatus::Ok => exit::OK,
        TurnStatus::Error => match outcome.stop_reason {
            StopReason::IterationLimit | StopReason::Cancelled => exit::ABORTED,
            StopReason::Error => match outcome.error_class.as_deref() {
                Some("transport") | Some("auth") | Some("invalid") => exit::PROVIDER,
                Some("internal") => exit::INTERNAL,
                Some(_) => exit::ABORTED,
                None => exit::INTERNAL,
            },
            // Gh #390 gap 1: a truncation is a **completed** turn as far as exit
            // codes go - the script got an answer, it was simply cut. It is not
            // an abort (the user did nothing) and not a provider failure (the
            // provider behaved), so it maps to `OK` and the *envelope* carries
            // `stop_reason: "length"` for a script that wants to know. Making it
            // an error code would break every existing `set -e` script on a
            // long answer, which is a worse failure than the one being fixed.
            StopReason::Stop | StopReason::Length => exit::OK,
        },
    }
}

/// The sink headless mode renders through: `--json` envelopes or plain
/// final text (`docs/headless.md`). `--mode rpc` reuses the same sink
/// for its event stream and emits command responses beside it.
pub struct HeadlessSink {
    /// Emit one JSON object per line.
    pub json: bool,
    /// The session loaded with a truncation warning.
    pub session_truncated: bool,
    pub(crate) plain: String,
    out: Box<dyn std::io::Write + Send>,
}

impl HeadlessSink {
    /// A sink writing to stdout.
    pub fn new(json: bool, session_truncated: bool) -> HeadlessSink {
        HeadlessSink {
            json,
            session_truncated,
            plain: String::new(),
            out: Box::new(std::io::stdout()),
        }
    }

    /// A sink writing JSONL to `out` (tests pin the taxonomy here).
    pub fn with_writer(
        json: bool,
        session_truncated: bool,
        out: Box<dyn std::io::Write + Send>,
    ) -> HeadlessSink {
        HeadlessSink {
            json,
            session_truncated,
            plain: String::new(),
            out,
        }
    }

    /// One JSONL record (an event or, in RPC mode, a command response).
    pub fn emit_json(&mut self, line: serde_json::Value) {
        let _ = writeln!(self.out, "{line}");
    }

    /// The accept half of the steering queue (gh #426).
    ///
    /// `docs/headless.md` documents `queue-queued` with a `mode`; until this
    /// method existed nothing emitted it, so a `--mode json` script saw the
    /// `queue-flushed` drain without ever seeing the accept - making "queued
    /// and later injected" indistinguishable from "never queued at all".
    ///
    /// One emitter, two call sites (`-p --mode json` and RPC), so the two
    /// delivery modes cannot fork a second vocabulary. `mode` is the ADR-0038
    /// [`lca_protocol::SubmitMode`] the caller actually used - never a
    /// default - and this line carries no text: the accept says the queue
    /// took it, the drain says what it was.
    ///
    /// Ordering is the contract: both halves go through this one sink, so
    /// emission order is arrival order (accept, then drain).
    pub fn emit_queue_queued(&mut self, mode: lca_protocol::SubmitMode) {
        if self.json {
            self.emit(serde_json::json!({
                "type": "queue-queued",
                "mode": mode.marker(),
            }));
        }
    }

    /// The drain half of the steering queue (gh #643).
    ///
    /// A message the loop accepted is announced by [`HeadlessSink::emit_queue_queued`];
    /// when the loop actually hands it to a turn, this line says which message
    /// that was. `mode` is the ADR-0038 marker the caller used, never a
    /// default. Both halves go through this one sink, so accept and drain
    /// cannot fork a second vocabulary between `-p --mode json` and RPC.
    pub fn emit_queue_flushed(&mut self, mode: &str, text: &str) {
        if self.json {
            self.emit(serde_json::json!({
                "type": "queue-flushed",
                "mode": mode,
                "text": text,
            }));
        }
    }

    /// The session header pi's JSON mode opens with (our `session-start`
    /// record shape, not pi's file shape).
    pub fn emit_session_start(&mut self, id: &str) {
        if self.json {
            self.emit(serde_json::json!({ "type": "session-start", "id": id }));
        }
    }

    fn emit(&mut self, line: serde_json::Value) {
        self.emit_json(line);
    }
}

impl TurnSink for HeadlessSink {
    fn on_event(&mut self, event: TurnEvent) {
        match event {
            TurnEvent::TurnStarted => {
                if self.json {
                    self.emit(serde_json::json!({ "type": "turn-start" }));
                }
            }
            TurnEvent::MessageStarted { role } => {
                if self.json {
                    self.emit(serde_json::json!({ "type": "message-start", "role": role }));
                }
            }
            TurnEvent::MessageEnded { role } => {
                if self.json {
                    self.emit(serde_json::json!({ "type": "message-end", "role": role }));
                }
            }
            TurnEvent::TextDelta(delta) => {
                if self.json {
                    self.emit(serde_json::json!({ "type": "text-delta", "delta": delta }));
                }
            }
            TurnEvent::ReasoningDelta(delta) => {
                if self.json {
                    self.emit(serde_json::json!({ "type": "thinking-delta", "delta": delta }));
                }
            }
            TurnEvent::AssistantText(text) => {
                if self.json {
                    self.emit(serde_json::json!({ "type": "text", "content": text }));
                } else {
                    // A tool-using turn has several assistant messages (a
                    // preamble before the tool, then the answer). Gluing
                    // them ran the sentences together.
                    if !self.plain.is_empty() {
                        self.plain.push_str("\n\n");
                    }
                    self.plain.push_str(&text);
                }
            }
            TurnEvent::ToolStarted(call) if self.json => {
                self.emit(serde_json::json!({
                    "type": "tool-call",
                    "id": call.call_id,
                    "call_id": call.call_id,
                    "name": call.name,
                    "arguments": call.arguments,
                    // Gh #77's nesting: the calling tool's id, null
                    // for model-issued calls.
                    "parent_call_id": call.parent_call_id,
                }));
            }
            TurnEvent::ToolOutputChunk { call_id, chunk } if self.json => {
                self.emit(serde_json::json!({
                    "type": "tool-update",
                    "call_id": call_id,
                    "chunk": chunk,
                }));
            }
            TurnEvent::ToolFinished(result) if self.json => {
                self.emit(serde_json::json!({
                    "type": "tool-result",
                    "id": result.call_id,
                    "call_id": result.call_id,
                    "status": result.status,
                    "content": result.content,
                    "truncated": result.truncated,
                    "exit_code": result.exit_code,
                    "full_output_path": result.full_output_path,
                    // Gh #77's bounded record rides the envelope the
                    // session log keeps (empty for calls that nested
                    // nothing).
                    "nested": result.nested.iter().map(|entry| serde_json::json!({
                        "name": entry.name,
                        "status": entry.status,
                        "content_head": entry.content_head,
                    })).collect::<Vec<_>>(),
                }));
            }
            TurnEvent::Usage(usage) if self.json => {
                self.emit(serde_json::json!({
                    "type": "usage",
                    "input": usage.input,
                    "output": usage.output,
                    "cache_read": usage.cache_read,
                    "cache_write": usage.cache_write,
                    "cache_write_1h": usage.cache_write_1h,
                    "cost": usage.cost,
                }));
            }
            TurnEvent::RetryScheduled {
                attempt,
                max,
                delay_ms,
                error,
            } if self.json => {
                // The `error` row stays: scripts may match on it, and the
                // headless contract removes nothing.
                self.emit(serde_json::json!({
                    "type": "error",
                    "message": format!("retry {attempt}/{max}: {error}"),
                    "class": "transport",
                    "retryable": true,
                }));
                self.emit(serde_json::json!({
                    "type": "retry-scheduled",
                    "attempt": attempt,
                    "max_attempts": max,
                    "delay_ms": delay_ms,
                    "error": error,
                }));
            }
            TurnEvent::RetryFinished { success } if self.json => {
                self.emit(serde_json::json!({
                    "type": "retry-end",
                    "success": success,
                }));
            }
            TurnEvent::CompactionStarted { reason } if self.json => {
                self.emit(serde_json::json!({
                    "type": "compaction-start",
                    "reason": reason,
                }));
            }
            TurnEvent::CompactionEnded { reason, success } if self.json => {
                self.emit(serde_json::json!({
                    "type": "compaction-end",
                    "reason": reason,
                    "success": success,
                }));
            }
            TurnEvent::ExtensionEvent {
                extension,
                event,
                detail,
            } => {
                // Gh #264: this arm was missing, so the row `docs/headless.md`
                // documents fell into the catch-all and every script
                // integrating with `--mode json` silently never saw an
                // extension's lifecycle events. One arm serves `--mode json`
                // and `--mode rpc` - both drive this sink, so there is no
                // second emitter to keep in step.
                //
                // The field names are the documented ones. The issue's sketch
                // said `topic`/`payload`; the variant and the docs both say
                // `event`/`detail`, and the docs are the contract scripts
                // read, so the variant's names win and nothing is remapped.
                if self.json {
                    self.emit(serde_json::json!({
                        "type": "extension-event",
                        "extension": extension,
                        "event": event,
                        "detail": detail,
                    }));
                }
            }
            TurnEvent::UserInjected { text, mode } if self.json => {
                self.emit_queue_flushed(&mode, &text);
            }
            TurnEvent::Error {
                message,
                class,
                retryable,
            } => {
                if self.json {
                    self.emit(serde_json::json!({
                        "type": "error",
                        "message": message,
                        "class": class,
                        "retryable": retryable,
                    }));
                } else {
                    eprintln!("error: {message}");
                }
            }
            TurnEvent::TurnEnded {
                status,
                stop_reason,
            } => {
                if self.json {
                    self.emit(serde_json::json!({
                        "type": "turn-end",
                        // Gh #149: the turn-end vocabulary is stated once, on the
                        // type, so the envelope cannot drift from the ABI's cases.
                        "status": status.as_str(),
                        "stop_reason": stop_reason_name(stop_reason),
                        "truncated_session": self.session_truncated,
                    }));
                } else if self.session_truncated {
                    eprintln!("warning: session loaded with a truncation warning");
                }
            }
            _ => {}
        }
        let _ = self.out.flush();
    }
}

fn stop_reason_name(reason: StopReason) -> &'static str {
    match reason {
        StopReason::Stop => "stop",
        StopReason::IterationLimit => "iteration-limit",
        StopReason::Cancelled => "cancelled",
        StopReason::Error => "error",
        // Pi's own name for the value (`finish_reason: "length"`), so a script
        // reading the envelope matches what the provider said.
        StopReason::Length => "length",
    }
}

/// The project's most recent session id, newest first from the store.
fn latest_session(store: &SessionStore, cwd: &Path) -> Option<String> {
    store
        .list_sessions(cwd)
        .ok()
        .and_then(|list| list.into_iter().next())
        .map(|summary| summary.id)
}

/// Everything a headless-family run needs after flag parsing: the store
/// and session, grants, config, provider, tools, and agent config (gh
/// #56: `-p` turns and the RPC loop share it, so the two cannot drift).
pub(crate) struct Setup {
    pub(crate) store: SessionStore,
    pub(crate) session: lca_session::Session,
    pub(crate) grants: std::sync::Arc<std::sync::Mutex<GrantStore>>,
    pub(crate) provider: std::sync::Arc<dyn lca_provider::Provider>,
    pub(crate) tools: ToolExecutor,
    pub(crate) agent_config: AgentConfig,
    pub(crate) proposals: Option<lca_permissions::Proposals>,
    pub(crate) prompt_impl: HeadlessPrompt,
    /// The session's `ui-dialogs` slot, as assembled (gh #407 §4.8).
    ///
    /// Empty here means "answer the denied values": print mode has no channel a
    /// response could arrive on (its stdin is the prompt). The RPC loop installs
    /// the request-emitting prompter into this same slot, so the one slot is the
    /// frontend's whole choice - and nothing was assembled twice to get it.
    pub(crate) dialogs: lca_permissions::SharedDialogs,
    /// The MCP session manager (gh #418 Phase E): the turn waits on its
    /// startup connections, bounded, before the first request.
    pub(crate) mcp_manager: std::sync::Arc<lca_mcp::manager::McpManager>,
    /// `queue.follow_up_mode`, resolved **once** where the config is loaded
    /// (gh #268).
    ///
    /// The setting is honoured by TUI (`tui/commands.rs`), by `lca-ui`'s queue,
    /// and now by the RPC loop - which used to hardcode one-at-a-time and so
    /// diverged from the terminal for the same session. Resolving it here rather
    /// than at each consumer means the parse and its default live in one place,
    /// so a fourth surface cannot invent a third answer.
    pub(crate) follow_up_mode: lca_protocol::QueueMode,
    // Held for the run: dropping it removes the session temp dir.
    pub(crate) _temp_guard: crate::SessionTempGuard,
    // Held for a volatile run: dropping it removes the temp store.
    pub(crate) _volatile: Option<crate::invoke::VolatileStore>,
}

/// Grants, config, provider, tools, and agent config for one headless
/// session: every early exit maps the headless codes, exactly as the
/// one-shot path did before the RPC loop shared it.
#[allow(clippy::too_many_arguments)]
/// Fork a session at its tip for a run (gh #69: `--fork`): a clone
/// titled `--name` or `Fork of <parent>`, re-identified to
/// `--session-id` when the flags combine. Errors map headless codes.
fn resolve_fork(
    store: &SessionStore,
    cwd: &Path,
    parent_id: &str,
    name: Option<&str>,
    new_id: Option<&str>,
) -> Result<lca_session::Session, i32> {
    let parent = match store.session_ref(cwd, parent_id) {
        Ok(parent) => parent,
        Err(err) => {
            eprintln!("error: cannot fork session `{parent_id}`: {err}");
            return Err(exit::SESSION);
        }
    };
    let title = match name {
        Some(name) => name.to_string(),
        None => match store.meta(&parent) {
            Ok(meta) => format!("Fork of {}", meta.title),
            Err(_) => return Err(exit::SESSION),
        },
    };
    // Gh #626: the target id is a pure predicate, checked before the fork
    // writes anything; the store repeats it and owns the cleanup.
    if let Some(new_id) = new_id
        && let Err(err) = store.reid_target(&parent, new_id)
    {
        eprintln!("error: cannot identify the fork as `{new_id}`: {err}");
        return Err(exit::SESSION);
    }
    let child = match store.clone_session_as(&parent, Some(&title), new_id) {
        Ok(child) => child,
        Err(err) => {
            eprintln!("error: cannot fork session `{parent_id}`: {err}");
            return Err(exit::SESSION);
        }
    };
    Ok(child)
}

/// Apply `--name` to a resolved session (gh #69): resumed sessions
/// rename; a rename failure warns and the run continues.
fn apply_session_name(store: &SessionStore, session: &lca_session::Session, name: Option<&str>) {
    if let Some(name) = name
        && let Err(err) = store.rename(session, name)
    {
        eprintln!("warning: cannot name the session `{name}`: {err}");
    }
}

pub(crate) async fn setup(
    cwd: &Path,
    model_override: Option<&str>,
    session: &crate::SessionSelector,
    yolo: bool,
    allow_host: &[String],
    flags: &crate::CliFlags,
    title: &str,
) -> Result<Setup, i32> {
    let data = data_dir();
    // gh #69: a volatile run stores sessions in a temp dir dropped at
    // exit; grants stay on the real store (trust is not session state).
    let volatile = match flags.no_session.then(crate::invoke::VolatileStore::create) {
        Some(Ok(store)) => Some(store),
        Some(Err(err)) => {
            eprintln!("error: cannot create a volatile session store: {err}");
            return Err(exit::INTERNAL);
        }
        None => None,
    };
    let session_root = volatile
        .as_ref()
        .map(|volatile| volatile.root().to_path_buf())
        .unwrap_or_else(|| data.clone());
    let store = SessionStore::new(session_root.clone());
    let grants = match GrantStore::open(&data.join("grants.json")) {
        Ok(grants) => std::sync::Arc::new(std::sync::Mutex::new(grants)),
        Err(err) => {
            eprintln!("error: cannot open the grant store: {err}");
            return Err(exit::INTERNAL);
        }
    };
    // gh #80: CLI trust overrides land before the config merge, so the
    // project-file gate sees them.
    let trust_default = crate::trust_default_fallback();
    crate::apply_startup_trust(&mut lock(&grants), cwd, flags, &trust_default);
    let config = match load_config_flags(cwd, &lock(&grants), true, yolo, flags) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("error: {err}");
            return Err(exit::USAGE);
        }
    };
    if let Some(line) = crate::setting_without_effect(&config) {
        eprintln!("warning: {line}");
    }
    // Headless makes no request unless the option was switched on
    // (the config default is off); when it was, there is no status
    // line to report through, so stderr carries the notice.
    // gh #71: `--offline` silences automatic network activity; the
    // model request itself still goes out (that is the run).
    if !flags.offline {
        crate::update::spawn(config.update_check(true), None);
    }
    // #96: installed here too, so headless restores the terminal even
    // when reached without `main`. Idempotent.
    lca_tui::install_panic_hook();
    let provider_name = config.provider().to_string();
    // Gh #69: `--name` titles fresh sessions at creation; resumed ones
    // rename below (a rename failure warns and the run continues).
    let title = flags.name.as_deref().unwrap_or(title);
    let fresh = matches!(session, crate::SessionSelector::New);
    // #111: the run appends to the selected session. A continued run
    // shares the session's `log.jsonl`; only a fresh run starts one.
    let session = match session {
        // gh #122: fresh headless sessions stay pending until the
        // first turn appends (a prompt always follows, so this only
        // shows when nothing runs).
        crate::SessionSelector::New => store.new_pending(cwd, title),
        crate::SessionSelector::Continue => match latest_session(&store, cwd) {
            Some(id) => match store.session(cwd, &id) {
                Ok(session) => session,
                Err(err) => {
                    eprintln!("error: cannot open the last session: {err}");
                    return Err(exit::SESSION);
                }
            },
            None => {
                eprintln!("error: -c continues the last session, but this project has none yet");
                return Err(exit::SESSION);
            }
        },
        // Gh #110: the reference may be a session-directory path.
        crate::SessionSelector::Resume(id) => match store.session_ref(cwd, id) {
            Ok(session) => session,
            Err(err) => {
                eprintln!("error: cannot resume session `{id}`: {err}");
                return Err(exit::SESSION);
            }
        },
        // Gh #69: fork at the tip (a clone), titled `--name` or
        // `Fork of <parent>`; `--session-id` chooses the fork's id.
        crate::SessionSelector::Fork { parent, new_id } => {
            match resolve_fork(
                &store,
                cwd,
                parent,
                flags.name.as_deref(),
                new_id.as_deref(),
            ) {
                Ok(session) => session,
                Err(code) => return Err(code),
            }
        }
        // Gh #69: the exact id, created when absent.
        crate::SessionSelector::Exact(id) => match store.session(cwd, id) {
            Ok(session) => session,
            Err(_) => match store.new_pending_with_id(cwd, id, title) {
                Ok(session) => session,
                Err(err) => {
                    eprintln!("error: cannot create session `{id}`: {err}");
                    return Err(exit::SESSION);
                }
            },
        },
    };
    if !fresh {
        apply_session_name(&store, &session, flags.name.as_deref());
    }
    // Gh #160: the run's temp dir resolves here, from this session,
    // with creation failures fatal (never the old silent `let _`).
    let temp_dir = match crate::ensure_session_temp(&session_root, session.id()) {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("error: cannot create the session temp dir: {err}");
            return Err(exit::INTERNAL);
        }
    };
    let temp_guard = crate::SessionTempGuard(temp_dir.clone());

    // ADR-0042: the same mode application as the interface, surfaced on
    // stderr because headless has no transcript to put a banner in.
    if let Some(banner) = crate::apply_permission_mode(&config, &mut lock(&grants)) {
        eprintln!("{banner}");
    }
    // ADR-0041: same resolution as the interface, surfaced on stderr
    // because headless has no transcript to put a warning in.
    let ops = crate::native_ops(&config);
    if let Some(error) = ops.error() {
        eprintln!("warning: {error}");
    }
    // Headless keeps a backstop where the interactive default is none:
    // nobody can cancel a headless run, and an unbounded hang in CI is
    // a worse failure than a timeout error (gh #40).
    let default_timeout =
        crate::configured_tool_timeout(&config).or(Some(std::time::Duration::from_secs(120)));
    let tools = ToolExecutor::new(
        std::sync::Arc::new(ops),
        cwd.to_path_buf(),
        cwd.to_path_buf(),
        config.tool_result_limit_bytes() as usize,
        default_timeout,
    );
    let prompt_impl = HeadlessPrompt::default();
    // Gh #407 §4.8: one slot, filled by the frontend that can answer.
    let shared_dialogs = lca_permissions::SharedDialogs::default();
    // Extension-originated commands route through the same denying prompt, so a
    // headless approval need still surfaces as exit code 4.
    let mut shared_prompt = lca_permissions::SharedPrompt::default();
    shared_prompt.set(std::sync::Arc::new(std::sync::Mutex::new(
        prompt_impl.clone(),
    )));
    // gh #29 (QA-004): `--allow-host` attaches its one-run grant first,
    // then the endpoint's host is consented to here instead of dead-ending
    // at request time. Headless has no modal, so denial exits 4 with the
    // host and the fix named.
    if let Err(err) =
        crate::net_consent::attach_allow_hosts(&grants, cwd, allow_host, &store, &session)
    {
        eprintln!("error: {err}");
        return Err(exit::USAGE);
    }
    // The one registry assembly, shared with the interface and with
    // `--list-models` (gh #8); the stats source is this session's
    // (ADR-0013). Assembled before the consent check (gh #157) so the
    // provider's manifest - not a host literal - drives the env-var
    // lookup.
    let stats_store = store.clone();
    let stats_session = session.clone();
    let (registry, mcp_manager, mcp_warnings) = crate::registry::assemble(
        cwd,
        &config,
        shared_prompt.clone(),
        shared_dialogs.clone(),
        lca_protocol::ui::SharedUiHost::default(),
        &grants,
        Arc::new(move || crate::tui::session_stats(&stats_store, &stats_session)),
        &temp_dir,
        flags,
        Some(tools.freshness()),
    );
    // gh #53: MCP load warnings surface like the tool-selection
    // ones (invalid entries never block the valid ones, silently or
    // not).
    for warning in mcp_warnings {
        eprintln!("{warning}");
    }
    // gh #67: the run's tool selection lands before consent, so the
    // provider resolves against the tools it will actually offer.
    for warning in crate::invoke::apply_tool_selection(&registry, flags) {
        eprintln!("{warning}");
    }
    if let Some(host) =
        crate::net_consent::env_configured_host(&data, &provider_name, Some(&registry))
        && crate::provider_ready(&provider_name, &data)
        && crate::net_consent::endpoint_consent(
            &host,
            &grants,
            cwd,
            &mut shared_prompt,
            &store,
            &session,
        ) == crate::net_consent::EndpointConsent::Denied
    {
        eprintln!("{}", crate::net_consent::denied_message(&host));
        return Err(exit::PERMISSION);
    }
    let delegate_policy = crate::run_policy::delegate_policy(flags, yolo, &config, allow_host);
    let (agent_config, provider) = match wire(
        cwd,
        &config,
        model_override,
        flags.provider.as_deref(),
        &grants,
        &shared_prompt,
        &session,
        &provider_name,
        flags,
        registry,
        &temp_dir,
        delegate_policy,
    ) {
        Ok(wired) => wired,
        Err(code) => return Err(code),
    };
    let proposals = if lock(&grants).is_trusted_here(cwd) {
        Some(config.permissions_proposals().clone())
    } else {
        None
    };
    // gh #268: one parse of the documented setting, so every surface that drains a
    // follow-up queue agrees. `unwrap_or_default()` matches TUI's
    // `parse(...).unwrap_or_default()` exactly - an unknown value falls back to the
    // documented default rather than inventing a third behaviour.
    let follow_up_mode =
        lca_protocol::QueueMode::parse(config.queue_follow_up_mode()).unwrap_or_default();
    Ok(Setup {
        store,
        session,
        grants,
        provider,
        tools,
        agent_config,
        proposals,
        prompt_impl,
        dialogs: shared_dialogs,
        mcp_manager,
        follow_up_mode,
        _temp_guard: temp_guard,
        _volatile: volatile,
    })
}

/// Run headless turns, in order, in one session (FR-CORE-3) and return
/// the exit code. The first failure stops the run; its outcome maps the
/// code, exactly as a single turn did before (#109 keeps one message the
/// common case and every old call site passes exactly one).
#[allow(clippy::too_many_arguments)]
pub async fn headless(
    messages: &[String],
    model_override: Option<&str>,
    session: &crate::SessionSelector,
    json: bool,
    cwd: &Path,
    attachments: &crate::session_cmds::Attachments,
    yolo: bool,
    allow_host: &[String],
    flags: &crate::CliFlags,
) -> i32 {
    // Print mode with nothing to run is a usage error, said out loud
    // (a bare `-p` with no message). Interactive mode would open the
    // TUI; headless has nothing to turn into.
    if messages.is_empty() {
        eprintln!(
            "error: no prompt given; pass `-p <text>`, `--prompt <text>`, or a positional message"
        );
        return exit::USAGE;
    }
    let title: String = messages[0].chars().take(60).collect();
    let title = if title.is_empty() { "headless" } else { &title };
    let setup = match setup(cwd, model_override, session, yolo, allow_host, flags, title).await {
        Ok(setup) => setup,
        Err(code) => return code,
    };
    let Setup {
        store,
        session,
        grants,
        provider,
        mut tools,
        agent_config,
        proposals,
        mut prompt_impl,
        // Gh #407 §4.8: print mode installs nothing, so the slot stays empty and
        // every question answers its denied value at once (`docs/headless.md`).
        dialogs: _,
        mcp_manager,
        follow_up_mode: _,
        _temp_guard: _,
        _volatile: _,
    } = setup;
    let session_truncated = store
        .read(&session)
        .map(|read| read.truncated)
        .unwrap_or(false);

    let mut sink = HeadlessSink::new(json, session_truncated);
    sink.emit_session_start(session.id());
    let close_registry = agent_config.extensions.clone();
    // #109: one turn per message, in order, in the same session (pi's
    // print loop). The first failure stops the run; `--attach` images
    // stage onto the first message only.
    let mut outcome = None;
    for (index, message) in messages.iter().enumerate() {
        // Stage `--attach` images before the turn: content-addressed,
        // owner-only, magic-byte sniffed (ADR-0029). The stub text rides
        // in the user message so a provider without vision still sees
        // that the image exists.
        let (turn_text, attach_hashes) = if index == 0 {
            match stage_attachments(&store, &session, attachments.as_slice(), message) {
                Ok(staged) => staged,
                Err(code) => return code,
            }
        } else {
            // Gh #426: nothing is emitted here, and that is the honest
            // answer. `-p` has no steering queue: piped stdin is read to
            // EOF before the first turn (`invoke::read_piped_stdin`), so no
            // message can be accepted *mid-turn*, and successive `-p`
            // messages are successive turns rather than queue entries.
            // `run_turn_with_attachments` therefore records `queue: None`,
            // and emitting a `queue-queued` with a made-up mode would claim
            // an accept no queue performed - the same dishonesty this
            // batch's brief forbids for `queue-flushed`. A `-p` script sees
            // the accept where one exists: RPC's `streamingBehavior`.
            (message.clone(), Vec::new())
        };
        // gh #418 Phase E: the first turn waits (bounded) for servers whose
        // tools are declared to the model, so they appear in the first
        // request; a hung server costs the 10-second budget at most and is
        // then reported rather than silently missing.
        let still_connecting = mcp_manager.wait_for_startup();
        if !still_connecting.is_empty() {
            eprintln!(
                "MCP servers are still connecting: {} (their tools become available once connected)",
                still_connecting.join(", ")
            );
        }
        let turn = {
            // #49: per-turn nested-completion backend (same shape as
            // the interactive runner).
            let nested = std::sync::Arc::new(lca_core::ext_provider::ProviderBackend::new(
                provider.clone(),
                agent_config.model.clone(),
                session.id().to_string(),
            ));
            let mut agent = Agent::new(
                &store,
                &session,
                provider.as_ref(),
                &mut tools,
                grants.clone(),
                &mut prompt_impl,
                proposals.as_ref(),
                agent_config.clone(),
            );
            agent.set_nested_backend(nested);
            agent
                .run_turn_with_attachments(
                    &turn_text,
                    &attach_hashes,
                    &mut sink,
                    &CancelFlag::new(),
                )
                .await
        };
        let failed = turn.status != TurnStatus::Ok;
        outcome = Some(turn);
        if failed {
            break;
        }
    }
    let Some(outcome) = outcome else {
        eprintln!(
            "error: no prompt given; pass `-p <text>`, `--prompt <text>`, or a positional message"
        );
        return exit::USAGE;
    };
    // `session-close`: the session is about to end (SRDD hook points).
    //
    // gh #268: `.await` in the surrounding async context, not
    // `lca_core::drive_blocking`. `on_session_close` is already an `async fn`, so
    // the blocking bridge bought nothing and cost a thread plus a nested
    // single-thread Tokio runtime *inside a running async context* - a shape that
    // can deadlock if the hook needs the runtime it is nested in. Awaiting keeps
    // the guarantee the bridge was there for: the hook runs to completion before
    // `store.close`, because the await is what drives it to the end.
    close_registry.on_session_close().await;
    let _ = store.close(&session);
    if !json && !sink.plain.is_empty() {
        println!("{}", sink.plain);
    }
    exit_code(&outcome, prompt_impl.needed_approval())
}

/// Stage `--attach` images onto the turn: the message text plus the
/// attachment hashes the user record carries (ADR-0029).
fn stage_attachments(
    store: &lca_session::SessionStore,
    session: &lca_session::Session,
    attachments: &[std::path::PathBuf],
    prompt: &str,
) -> Result<(String, Vec<String>), i32> {
    // Gh #625: staging is content, so it materializes the session first - the
    // same rule the TUI's `/attach` follows. Without it a pending session that
    // failed before its first turn left `<session>/attachments/` with no
    // `meta.json`.
    if !attachments.is_empty()
        && let Err(err) = store.ensure_materialized(session)
    {
        eprintln!("error: cannot create the session for the attachments: {err}");
        return Err(exit::USAGE);
    }
    let mut turn_text = prompt.to_string();
    let mut attach_hashes = Vec::new();
    for path in attachments {
        match lca_core::stage_image(session, path) {
            Ok(staged) => {
                turn_text.push('\n');
                turn_text.push_str(&staged.stub);
                attach_hashes.push(staged.hash);
            }
            Err(err) => {
                eprintln!("error: {err}");
                return Err(exit::USAGE);
            }
        }
    }
    Ok((turn_text, attach_hashes))
}

/// The headless turn's wiring: the extension registry (installed, native,
/// the bundled provider, the compaction strategy), the resolved provider,
/// the model id, and the agent configuration built from them.
#[allow(clippy::too_many_arguments)]
fn wire(
    cwd: &Path,
    config: &Config,
    model_override: Option<&str>,
    provider_scope: Option<&str>,
    grants: &std::sync::Arc<std::sync::Mutex<GrantStore>>,
    shared_prompt: &lca_permissions::SharedPrompt,
    session: &lca_session::Session,
    provider_name: &str,
    flags: &crate::CliFlags,
    mut registry: lca_core::ExtensionRegistry,
    temp: &Path,
    delegate_policy: lca_tools::DelegatePolicy,
) -> Result<(AgentConfig, std::sync::Arc<dyn lca_provider::Provider>), i32> {
    // Without the compaction strategy neither the prompt nor the session
    // feeds anything downstream; the bindings stay for the default build.
    #[cfg(not(feature = "bundled-compaction-default"))]
    let _ = (&shared_prompt, &session, &temp);
    // The grant store's disable wins before the provider resolves
    // (FR-PROV-9/FR-PERM-19); applied again after the two
    // completion-dependent handles register below.
    let disabled = |name: &str| {
        grants
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extension_enabled(cwd, name)
            == Some(false)
    };
    // FR-PROV-6: the configured provider must resolve to an enabled
    // handle; zero providers is an ordinary, reportable state. Resolved
    // before the completion-dependent handles register (they need it).
    let provider: Arc<dyn lca_provider::Provider> = match registry.provider(provider_name) {
        Some(handle) => Arc::new(lca_core::ExtensionProvider::new(handle.clone())),
        None => {
            eprintln!("{}", no_model_message(provider_name));
            return Err(exit::USAGE);
        }
    };
    // #111: `--model <pattern>[:thinking]` resolves against the
    // provider's list exactly the way the interface resolves it (a
    // pattern nothing matches is the id itself); otherwise the
    // configured model wins, else the first enabled one.
    let mut override_thinking: Option<String> = None;
    let model_id = match model_override {
        Some(pattern) => {
            let mut candidates = provider.list_models();
            if let Some(profile) = provider_scope {
                candidates
                    .retain(|model| crate::models::in_provider(model, profile, provider_name));
                if candidates.is_empty() {
                    eprintln!(
                        "error: unknown provider \"{profile}\". Use --list-models to see available models."
                    );
                    return Err(exit::USAGE);
                }
            }
            match crate::models::resolve_pattern(pattern, &candidates) {
                Ok(resolved) => {
                    override_thinking = resolved.thinking;
                    resolved.id
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    return Err(exit::USAGE);
                }
            }
        }
        None => {
            let configured = config.model().unwrap_or_default();
            if configured.is_empty() {
                // The enabled scope picks here too (gh #8): headless has no
                // cycle, but it agrees with the interface about which models
                // this configuration offers.
                crate::models::filter_enabled(provider.list_models(), config.models_enabled())
                    .into_iter()
                    .map(|model| model.id)
                    .find(|id| !id.is_empty())
                    .unwrap_or_else(|| provider_name.to_string())
            } else {
                configured.to_string()
            }
        }
    };
    #[cfg(feature = "bundled-compaction-default")]
    let summarization_backend = {
        let backend = Arc::new(lca_core::ext_provider::ProviderBackend::new(
            provider.clone(),
            model_id.clone(),
            session.id().to_string(),
        ));
        let cap = extension_capabilities(
            cwd,
            "compaction-default",
            compaction_default::manifest_grants(),
            shared_prompt.clone(),
            grants.clone(),
            // No `resources/` bag: a compaction strategy carries code.
            lca_tools::ResourceSource::None,
            temp,
        );
        cap.set_completion(backend.clone());
        // Gh #97: note the engine for the host-side turn-boundary reset.
        registry.note_engine("compaction-default", &cap);
        registry.register(Arc::new(compaction_default::CompactionDefault::new(cap)));
        Some(backend)
    };
    #[cfg(not(feature = "bundled-compaction-default"))]
    let summarization_backend: Option<Arc<lca_core::ext_provider::ProviderBackend>> = None;
    apply_enablement(&mut registry, disabled);
    let model_context_window = provider
        .list_models()
        .iter()
        .find(|model| model.id == model_id)
        .map(|model| model.context_window)
        .unwrap_or(0);
    // Gh #594: the ceiling the endpoint validates `max_tokens` against, or 0
    // when it publishes none.
    let model_max_output = provider
        .list_models()
        .iter()
        .find(|model| model.id == model_id)
        .map(|model| model.max_tokens)
        .unwrap_or(0);
    // gh #36 phase 1 / gh #594: the summarization budget derives from the same
    // reserve the trigger uses, once the model window is known. One rule, in
    // `lca_core`, so the interface's assembly site cannot compose it differently
    // (which is exactly how the interactive path kept the stopgap for so long).
    if let Some(backend) = &summarization_backend {
        backend.set_summarization_budget(lca_core::ext_provider::summarization_budget(
            config.compaction_threshold(),
            config.compaction_reserve_tokens(),
            model_context_window,
            model_max_output,
        ));
    }
    #[cfg(feature = "bundled-compaction-default")]
    let completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>> =
        summarization_backend.map(|backend| backend as Arc<dyn lca_tools::CompletionBackend>);
    #[cfg(not(feature = "bundled-compaction-default"))]
    let completion_backend: Option<Arc<dyn lca_tools::CompletionBackend>> = None;
    // gh #41: the turn's budget follows its resolved level.
    let reasoning_effort = match override_thinking {
        Some(level) => config.clamp_thinking(Some(&level), &model_id),
        None => config.switch_thinking(config.thinking().map(str::to_string).as_deref(), &model_id),
    };
    let thinking_budget = config.budget_for_level(reasoning_effort.as_deref());
    // Gh #217: read trust once, up front - the `system_prompt` match
    // below holds its scrutinee guard through the whole literal, so a
    // second `lock(grants)` inside it would self-deadlock.
    let trusted_now = lock(grants).is_trusted_here(cwd);
    // gh #271: the prompt must advertise what the run offers. Resolved here,
    // after `apply_tool_selection` ran and before the config literal below
    // moves `registry`, from the same predicate the request's declaration uses.
    let system_prompt = {
        let effective = crate::prompt::effective_tools(&registry);
        let names: Vec<&str> = effective.iter().map(String::as_str).collect();
        match crate::prompt::agent_system_prompt_for(cwd, &model_id, flags, trusted_now, &names) {
            Ok(prompt) => prompt,
            Err(err) => {
                eprintln!("error: {err}");
                return Err(exit::USAGE);
            }
        }
    };
    let agent_config = AgentConfig {
        provider: provider_name.to_string(),
        model: model_id.clone(),
        // #39: the resolved model's image behavior reaches the tools.
        image_policy: crate::models::image_policy_for(&provider.list_models(), &model_id),
        retry_limit: config.provider_retry_limit() as u32,
        retry_base_delay: std::time::Duration::from_millis(config.provider_retry_base_delay_ms()),
        retry_max_delay: std::time::Duration::from_millis(config.provider_retry_max_delay_ms()),
        max_iterations: config.tool_max_iterations() as u32,
        extensions: Arc::new(registry),
        steering_mode: lca_protocol::QueueMode::parse(config.queue_steering_mode())
            .unwrap_or_default(),
        compaction_threshold: config.compaction_threshold(),
        compaction_enabled: config.compaction_enabled(),
        compaction_reserve_tokens: config.compaction_reserve_tokens(),
        compaction_keep_recent_tokens: config.compaction_keep_recent_tokens(),
        model_context_window,
        completion_backend,
        system_prompt,
        skills_roots: skills_roots(cwd, flags, trusted_now),
        skills_inject_matched: config.skills_inject_matched(),
        edit_requires_read: config.tool_edit_requires_read(),
        auto_resize_images: config.images_auto_resize(),
        data_dir: crate::data_dir(),
        delegate_policy,
        // `--thinking` and the `thinking` key reach headless mode too: a
        // flag that works in one front end only is a flag that lies. A
        // `--model` suffix is explicit (gh #8 phase 4); otherwise the
        // model's configured default wins over the configured `thinking`,
        // clamped into what this model accepts.
        reasoning_effort,
        thinking_budget,
        // Gh #217: the startup prompt sources, re-scanned every turn
        // for unified-diff updates (empty with `-nc`; the trust rule
        // matches the prompt build above).
        instruction_sources: crate::prompt::context_sources(
            &crate::data_dir(),
            cwd,
            trusted_now,
            flags.no_context_files,
        ),
        instruction_baseline: Default::default(),
        ..AgentConfig::default()
    };
    Ok((agent_config, provider))
}

#[cfg(test)]
#[path = "sink_tests.rs"]
mod sink_tests;

#[cfg(test)]
#[path = "headless_tests.rs"]
mod tests;
