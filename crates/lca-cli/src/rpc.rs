//! `--mode rpc`: the stdin/stdout JSONL command loop (gh #56).
//!
//! One session across commands (multi-turn state): `prompt`, `steer`,
//! `follow_up`, `cancel`, and `shutdown` drive turns on the session the
//! startup flags selected, stdout carries the extended event stream plus
//! one `response` per command, and `shutdown` (or stdin EOF) persists
//! the session and exits cleanly. Diagnostics go to stderr; stdout is
//! protocol records only (pi's framing rules).
//!
//! The extension-UI sub-protocol rides the same two channels (gh #407 §4.8):
//! a dialog intent becomes an `extension_ui_request` record on the event
//! stream and the answer arrives as an `extension_ui_response` line on stdin,
//! matched by id. `crate::rpc_ui` owns the table; this loop only routes lines
//! and closes what a turn abandons.
//!
//! Concurrency shape: at most one run future exists, polled beside stdin
//! (never awaited inline), so `steer` and `cancel` land mid-turn. Turn
//! events and command responses ride channels into one stdout writer, so
//! neither producer ever blocks the other and stdout keeps one writer.

use super::headless::{HeadlessSink, Setup, setup};
use super::rpc_ui::{self, RpcUi};
use super::*;
use lca_core::{Agent, AgentConfig, TurnOutcome, TurnSink};
use lca_session::SessionStore;
use lca_tools::{CancelFlag, ToolExecutor};
use std::io::Write;
use std::path::Path;

/// A `Write` sink that ships complete lines over a channel (one stdout
/// writer downstream; a client that stops reading stalls nothing here,
/// and the process stays responsive to `cancel`). Line-buffered because
/// `write_fmt` may split one record across several `write` calls.
struct ChanWriter {
    tx: tokio::sync::mpsc::UnboundedSender<String>,
    buf: String,
}

impl ChanWriter {
    fn new(tx: tokio::sync::mpsc::UnboundedSender<String>) -> ChanWriter {
        ChanWriter {
            tx,
            buf: String::new(),
        }
    }
}

impl std::io::Write for ChanWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buf.push_str(&String::from_utf8_lossy(bytes));
        while let Some(end) = self.buf.find('\n') {
            let line: String = self.buf.drain(..end).collect();
            self.buf.drain(..1);
            let _ = self.tx.send(line);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if !self.buf.is_empty() {
            let line = std::mem::take(&mut self.buf);
            let _ = self.tx.send(line);
        }
        Ok(())
    }
}

/// The per-turn mutable state: tools and the permission prompt. Owned
/// by the frame while idle, moved into the run future while a turn runs
/// (so the stored future borrows nothing mutable across commands), and
/// handed back when the run ends.
struct TurnState {
    tools: ToolExecutor,
    prompt_impl: HeadlessPrompt,
}

/// Route one `extension_ui_response` line (gh #407 §4.8).
///
/// A response resolves the request its id names, or earns a `response` record
/// carrying the reason it resolved nothing - an unknown, duplicate or late id,
/// or a payload that does not match the method that asked. Returns `true` when
/// the line was a response at all, so the loop never mistakes one for a
/// command (the id-matching discipline of gh #632, on this wire).
fn route_response(
    value: &serde_json::Value,
    ui: &RpcUi,
    response_tx: &tokio::sync::mpsc::UnboundedSender<String>,
) -> bool {
    if !rpc_ui::is_response(value) {
        return false;
    }
    if let Err(reason) = ui.answer(value) {
        let id = value.get("id").and_then(|id| id.as_str());
        let _ = response_tx.send(rpc_ui::refusal(id, &reason));
    }
    true
}

/// Run the RPC loop on the session the flags selected (gh #56).
#[allow(clippy::too_many_arguments)]
pub async fn rpc(
    model_override: Option<&str>,
    session: &crate::SessionSelector,
    cwd: &Path,
    yolo: bool,
    allow_host: &[String],
    flags: &crate::CliFlags,
) -> i32 {
    let setup = match setup(cwd, model_override, session, yolo, allow_host, flags, "rpc").await {
        Ok(setup) => setup,
        Err(code) => return code,
    };
    let Setup {
        store,
        session,
        grants,
        provider,
        tools,
        agent_config,
        proposals,
        prompt_impl,
        dialogs,
        mcp_manager,
        follow_up_mode,
        _temp_guard: _,
        _volatile: _,
    } = setup;

    // One stdout writer for events and responses alike.
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (response_tx, mut response_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        let mut out = std::io::stdout();
        loop {
            tokio::select! {
                biased;
                line = event_rx.recv() => {
                    let Some(line) = line else { break };
                    let _ = writeln!(out, "{line}");
                }
                line = response_rx.recv() => {
                    let Some(line) = line else { break };
                    let _ = writeln!(out, "{line}");
                }
            }
        }
        let _ = out.flush();
    });
    // The turn's event stream reuses the headless taxonomy verbatim. The
    // truncation flag comes from the session the startup flags selected, the
    // same read the one-shot path does (gh #643): a resumed session that was
    // cut must say so on every `turn-end`.
    let session_truncated = store
        .read(&session)
        .map(|read| read.truncated)
        .unwrap_or(false);
    // Gh #407 §4.8: the one place a request-emitting prompter is installed. Every
    // extension handle assembled by `setup` shares this slot, so a question from
    // a hook, a tool, or a command reaches the client - and the interface, which
    // installs its own prompter, never sees a record.
    let ui: RpcUi = rpc_ui::install(&dialogs, event_tx.clone());
    let event_sink = || {
        HeadlessSink::with_writer(
            true,
            session_truncated,
            Box::new(ChanWriter::new(event_tx.clone())) as Box<dyn std::io::Write + Send>,
        )
    };
    let mut session_sink = event_sink();
    session_sink.emit_session_start(session.id());
    // Gh #426: the accept is emitted when the queue takes a message, which
    // is between turns and not inside any turn's sink - so it needs its own
    // handle on the same writer. Same channel, same taxonomy, so the accept
    // and the `queue-flushed` drain stay in arrival order on one stream.
    let mut queue_sink = event_sink();
    let mut turn_state = Some(TurnState { tools, prompt_impl });

    // At most one run at a time; a second prompt while running needs an
    // explicit disposition, pi's rule.
    // Not `Send`: the agent holds non-`Send` prompt callbacks, and
    // `select!` polls inline without spawning, so it never needs to be.
    //
    // gh #489: the run future is a **pinned local the loop owns**, and the
    // `select!` below borrows it with `as_mut()`. It must never be moved into a
    // branch future: `select!` rebuilds every branch future on each iteration,
    // so anything a branch captured and owned is dropped the moment another
    // branch wins. That is exactly what used to happen - a `run.take()` inside
    // the branch future meant a stdin line arriving mid-turn killed the run, and
    // `turn_state`, which had moved into the same future, died with it. The
    // session then answered `"started"` to prompts it could never run.
    //
    // The invariant that keeps it safe: a run is moved out of the lifecycle
    // only in the arm that observed completion, and `turn_state` only leaves
    // `Some` when a future that actually finished hands it back.
    type RunFuture<'a> =
        std::pin::Pin<Box<dyn std::future::Future<Output = (TurnOutcome, TurnState)> + 'a>>;

    /// The messages accepted for the run in the same arm (gh #643).
    ///
    /// Follow-ups wait for the run to end; steer joins it at its next
    /// model-call boundary (ADR-0038). Keeping both inside the lifecycle arm
    /// is what makes "run finished, queue non-empty, nothing to run it"
    /// unrepresentable.
    struct Pending {
        follow_ups: Vec<String>,
        steer: lca_protocol::SteerQueue,
    }

    impl Pending {
        fn new() -> Pending {
            Pending {
                follow_ups: Vec::new(),
                steer: lca_protocol::steer_queue(),
            }
        }

        /// Pop the next submission per `queue.follow_up_mode` (gh #268):
        /// `one-at-a-time` yields one message per turn end; `all` joins every
        /// message still queued into one submission.
        fn take_follow_up(&mut self, mode: lca_protocol::QueueMode) -> Option<String> {
            if self.follow_ups.is_empty() {
                return None;
            }
            Some(match mode {
                lca_protocol::QueueMode::All => std::mem::take(&mut self.follow_ups).join("\n\n"),
                lca_protocol::QueueMode::OneAtATime => self.follow_ups.remove(0),
            })
        }
    }

    /// The RPC loop's lifecycle (gh #643).
    ///
    /// Before this type the loop encoded the same facts as `run`,
    /// `turn_state`, `follow_ups`, `shutdown_after_run` and `stdin_open`, and
    /// no pair of them had an invariant: `Idle` could accept a follow-up into a
    /// queue no run would drain, and `Streaming` had no state to refuse work
    /// after `shutdown`. Here the queues live in the arm that owns the run, so
    /// the illegal combinations have no spelling.
    enum Lifecycle<'a> {
        /// No run in flight. Nothing is queued: an accepted follow-up/steer
        /// starts a run in the same command handling (gh #643).
        Idle { queued: Pending },
        /// A turn is running; the queue feeds it.
        Streaming { run: RunFuture<'a>, queued: Pending },
        /// `shutdown`/EOF arrived: refuse new work, finish the inherited queue.
        Draining { run: RunFuture<'a>, queued: Pending },
        /// The loop is done; nothing can be accepted.
        Closed,
    }

    /// One of the two inputs the running loop waits on.
    enum Input {
        Line(Option<rpc_ui::InputLine>),
        RunDone(Box<(TurnOutcome, TurnState)>),
    }

    let mut lifecycle = Lifecycle::Idle {
        queued: Pending::new(),
    };
    let mut cancel_flag: Option<CancelFlag> = None;
    // Stdin rides a detached thread into a channel, never tokio's
    // stdin reader: its blocking read would otherwise hold runtime
    // shutdown until EOF, and an RPC session must exit on `shutdown`
    // with stdin still open. A thread blocked in `read` dies with the
    // process; the runtime never waits for it. `None` is EOF: the branch is
    // disabled rather than spinning on a closed channel.
    let (stdin_tx, stdin_rx) = tokio::sync::mpsc::unbounded_channel::<rpc_ui::InputLine>();
    std::thread::spawn(move || rpc_ui::feed_lines(std::io::stdin().lock(), stdin_tx));
    let mut stdin_rx = Some(stdin_rx);

    /// One stdin line, or `None` at EOF. With the receiver gone the branch
    /// future never resolves, which is unreachable because the select guards
    /// on `stdin_rx.is_some()`.
    async fn recv_line(
        rx: &mut Option<tokio::sync::mpsc::UnboundedReceiver<rpc_ui::InputLine>>,
    ) -> Option<rpc_ui::InputLine> {
        match rx {
            Some(rx) => rx.recv().await,
            None => std::future::pending().await,
        }
    }

    // Build one turn's future (mirrors the one-shot path: a fresh agent per
    // turn, borrowing tools for exactly one run). The text moves into the
    // future, so nothing dangles across commands. Returns `None` only when
    // `turn_state` is gone, which the lifecycle invariant forbids; the caller
    // answers the command rather than pretending a run began.
    //
    // gh #489: the future owns `turn_state` (it moves in here and is handed
    // back by the outcome arm), which is only safe because the loop polls the
    // future **in place** - nothing but the completion arm can move it out, so
    // the future is never dropped mid-turn. Design point 2's second clause:
    // "the future owns it *and* is guaranteed not to be dropped". Previously
    // the `take()` lived inside a select branch future, which `select!`
    // rebuilds each iteration, so the drop was routine.
    //
    // gh #643: `$pending` is the arm's queue. The agent drains this same steer
    // Arc at its model-call boundaries, and the arm keeps ownership of the
    // queue for the whole run.
    macro_rules! spawn_run {
        ($text:expr, $queue:expr, $pending:expr) => {{
            if let Some(mut state) = turn_state.take() {
                // A new turn may ask again: the bridge refuses questions once a
                // turn has been abandoned, and this is the one place a turn
                // opens (gh #407 §4.8).
                ui.open();
                let flag = CancelFlag::new();
                cancel_flag = Some(flag.clone());
                let text_owned: String = $text.to_string();
                let grants = grants.clone();
                let proposals = proposals.as_ref();
                let mut agent_config = agent_config.clone();
                agent_config.steer = $pending.steer.clone();
                let provider = provider.clone();
                // Owned clones, not frame borrows: the future outlives
                // the iteration that built it, and `finish` still needs
                // the originals afterwards.
                let (store_ref, session_ref) = (store.clone(), session.clone());
                let mut turn_sink = event_sink();
                // gh #418 Phase E: the first turn waits (bounded) for servers
                // whose tools are declared to the model, so they appear in the
                // first request; a server still connecting costs the budget at
                // most and is then reported, never silently missing. RPC's
                // events are the machine-readable path, so the note rides the
                // `extension-event` envelope the interface and headless both
                // already understand.
                let still_connecting = mcp_manager.wait_for_startup();
                if !still_connecting.is_empty() {
                    turn_sink.on_event(lca_protocol::TurnEvent::ExtensionEvent {
                        extension: "mcp".to_string(),
                        event: "connecting".to_string(),
                        detail: format!(
                            "{} still connecting; their tools appear once they land",
                            still_connecting.join(", ")
                        ),
                    });
                }
                Some(Box::pin(async move {
                    let mut agent = Agent::new(
                        &store_ref,
                        &session_ref,
                        provider.as_ref(),
                        &mut state.tools,
                        grants,
                        &mut state.prompt_impl,
                        proposals,
                        agent_config.clone(),
                    );
                    // gh #269: the same nested-completion backend `headless`
                    // and the TUI runner install. Without it an RPC session's
                    // compaction had no backend and silently degraded to the
                    // mechanical excerpt summary, and an extension asking for
                    // the `completion` capability had nothing to call - in the
                    // very entry point a daemon client uses.
                    let nested = std::sync::Arc::new(lca_core::ext_provider::ProviderBackend::new(
                        provider.clone(),
                        agent_config.model.clone(),
                        session_ref.id().to_string(),
                    ));
                    agent.set_nested_backend(nested);
                    let outcome = agent
                        .run_turn_queued(&text_owned, $queue, &[], &mut turn_sink, &flag)
                        .await;
                    (outcome, state)
                }) as RunFuture<'_>)
            } else {
                None
            }
        }};
    }

    // One response per command, correlated by the client's id.
    macro_rules! respond {
        ($id:expr, $command:expr, $success:expr, $data:expr) => {{
            let mut record = serde_json::json!({
                "type": "response",
                "command": $command,
                "success": $success,
            });
            if $success {
                record["data"] = $data;
            } else {
                record["error"] = $data;
            }
            if let Some(id) = $id {
                record["id"] = serde_json::Value::String(id);
            }
            let _ = response_tx.send(record.to_string());
        }};
    }

    // A malformed line answers with the parse response, whatever the
    // loop is doing.
    macro_rules! respond_parse_error {
        ($err:expr) => {{
            let _ = response_tx.send(
                serde_json::json!({
                    "type": "response",
                    "command": "parse",
                    "success": false,
                    "error": format!("failed to parse command: {}", $err),
                })
                .to_string(),
            );
        }};
    }

    // Queue one message by mode into the arm that owns the run (steer drains
    // at turn boundaries through the shared queue; follow-ups submit after the
    // run).
    macro_rules! enqueue {
        ($pending:expr, $command:expr, $message:expr) => {{
            // Gh #426: the accept, emitted the moment the queue takes the
            // message and before anything can drain it - so a client sees
            // `queue-queued` (accepted) ahead of `queue-flushed` (drained),
            // and "accepted but never injected" is distinguishable from
            // "never arrived". The mode is the one actually used.
            if $command == "steer" {
                super::lock(&$pending.steer).push(lca_protocol::QueuedMessage {
                    text: $message,
                    mode: lca_protocol::SubmitMode::Steer,
                });
                queue_sink.emit_queue_queued(lca_protocol::SubmitMode::Steer);
            } else {
                $pending.follow_ups.push($message);
                queue_sink.emit_queue_queued(lca_protocol::SubmitMode::FollowUp);
            }
        }};
    }

    /// The reason a `Draining` session refuses new work. One string, so the
    /// response, the docs table, and the rows cannot drift apart.
    const SHUTTING_DOWN: &str = "the session is shutting down";
    /// The v1 refusal, checked at ingress for every state (gh #643).
    const IMAGES_UNSUPPORTED: &str = "images are not supported in rpc v1";

    /// Whether a command carries a turn's input. Those are the commands the
    /// lifecycle gates; `cancel` and `shutdown` are control and stay available.
    fn command_carries_work(command: &str) -> bool {
        matches!(command, "prompt" | "steer" | "follow_up")
    }

    loop {
        if matches!(lifecycle, Lifecycle::Closed) {
            break;
        }
        if matches!(lifecycle, Lifecycle::Idle { .. }) {
            if stdin_rx.is_none() {
                // EOF while idle: the invariant says nothing is queued here,
                // so there is nothing to drain before exiting.
                lifecycle = Lifecycle::Closed;
                continue;
            }
            let Some(line) = recv_line(&mut stdin_rx).await else {
                stdin_rx = None;
                lifecycle = Lifecycle::Closed;
                continue;
            };
            let line = match line {
                Ok(line) => line,
                Err(reason) => {
                    respond_parse_error!(reason);
                    continue;
                }
            };
            let value: serde_json::Value = match serde_json::from_str(&line) {
                Ok(value) => value,
                Err(err) => {
                    respond_parse_error!(err);
                    continue;
                }
            };
            let id = value
                .get("id")
                .and_then(|id| id.as_str())
                .map(str::to_string);
            let command = value.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if route_response(&value, &ui, &response_tx) {
                continue;
            }
            if command_carries_work(command) && value.get("images").is_some() {
                respond!(
                    id,
                    command,
                    false,
                    serde_json::Value::String(IMAGES_UNSUPPORTED.to_string())
                );
                continue;
            }
            match command {
                "prompt" | "steer" | "follow_up" => {
                    let Some(message) = value.get("message").and_then(|m| m.as_str()) else {
                        respond!(
                            id,
                            command,
                            false,
                            serde_json::Value::String(format!("{command} needs a message"))
                        );
                        continue;
                    };
                    // Gh #643: an idle `follow_up`/`steer` used to answer
                    // "queued" into a queue no run would ever drain. With no
                    // run in flight the message starts one, so the accept is
                    // an execution, not a promise for later.
                    let Lifecycle::Idle { queued } =
                        std::mem::replace(&mut lifecycle, Lifecycle::Closed)
                    else {
                        continue;
                    };
                    match spawn_run!(message, None, &queued) {
                        Some(run) => {
                            lifecycle = Lifecycle::Streaming { run, queued };
                            respond!(
                                id,
                                command,
                                true,
                                serde_json::json!({"disposition": "started"})
                            );
                        }
                        None => {
                            lifecycle = Lifecycle::Idle { queued };
                            respond!(
                                id,
                                command,
                                false,
                                serde_json::Value::String(
                                    "the session cannot start a turn".to_string()
                                )
                            );
                        }
                    }
                }
                "cancel" => {
                    respond!(id, command, true, serde_json::json!({}));
                }
                "shutdown" => {
                    respond!(id, command, true, serde_json::json!({}));
                    ui.close_all(rpc_ui::SHUTTING_DOWN);
                    lifecycle = Lifecycle::Closed;
                }
                _ => {
                    respond!(
                        id,
                        command,
                        false,
                        serde_json::Value::String(format!("unknown command: {command}"))
                    );
                }
            }
            continue;
        }

        // Running: wait for the next stdin line or the run's completion.
        // Only the run is borrowed here; the command and completion handlers
        // below own the whole state, so a transition (Streaming -> Draining,
        // run end -> Idle/next run/Closed) is a move, not a flag.
        let input = {
            let (Lifecycle::Streaming { run, .. } | Lifecycle::Draining { run, .. }) =
                &mut lifecycle
            else {
                continue;
            };
            let stdin_ready = stdin_rx.is_some();
            tokio::select! {
                biased;
                line = recv_line(&mut stdin_rx), if stdin_ready => Input::Line(line),
                // gh #489: a borrow of the lifecycle's own run, never a
                // `take()` inside the branch. `select!` rebuilds branch
                // futures every iteration, so a future that owned the taken
                // run was dropped whenever the biased stdin branch won -
                // destroying the turn, and `turn_state` (which that future
                // owned) with it. Polling the pinned future where it lives
                // means a stdin line mid-turn costs a poll, not a turn.
                outcome = run.as_mut() => Input::RunDone(Box::new(outcome)),
            }
        };
        match input {
            Input::Line(None) => {
                // EOF is `shutdown`: finish what is running, then drain the
                // queue it inherited, and exit 0. A second EOF while already
                // draining must leave the run alone. Closing the bridge first is
                // what lets the running turn finish: a question whose client has
                // gone away is denied, never waited out.
                stdin_rx = None;
                ui.close_all(rpc_ui::SHUTTING_DOWN);
                if matches!(lifecycle, Lifecycle::Streaming { .. })
                    && let Lifecycle::Streaming { run, queued } =
                        std::mem::replace(&mut lifecycle, Lifecycle::Closed)
                {
                    lifecycle = Lifecycle::Draining { run, queued };
                }
            }
            Input::Line(Some(line)) => {
                let line = match line {
                    Ok(line) => line,
                    Err(reason) => {
                        respond_parse_error!(reason);
                        continue;
                    }
                };
                let value: serde_json::Value = match serde_json::from_str(&line) {
                    Ok(value) => value,
                    Err(err) => {
                        respond_parse_error!(err);
                        continue;
                    }
                };
                let id = value
                    .get("id")
                    .and_then(|id| id.as_str())
                    .map(str::to_string);
                let command = value.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if route_response(&value, &ui, &response_tx) {
                    continue;
                }
                let draining = matches!(lifecycle, Lifecycle::Draining { .. });
                let streaming = matches!(lifecycle, Lifecycle::Streaming { .. });
                // The two ingress refusals are checked once, before the
                // state-specific handling, so they cannot diverge between
                // Idle, Streaming and Draining (gh #643). Draining wins over
                // the image refusal: the session is not taking work at all.
                if command_carries_work(command) {
                    if draining {
                        respond!(
                            id,
                            command,
                            false,
                            serde_json::Value::String(SHUTTING_DOWN.to_string())
                        );
                        continue;
                    }
                    if value.get("images").is_some() {
                        respond!(
                            id,
                            command,
                            false,
                            serde_json::Value::String(IMAGES_UNSUPPORTED.to_string())
                        );
                        continue;
                    }
                }
                let mut start_draining = false;
                {
                    let (Lifecycle::Streaming { queued, .. } | Lifecycle::Draining { queued, .. }) =
                        &mut lifecycle
                    else {
                        continue;
                    };
                    match command {
                        "prompt" => match value.get("streamingBehavior").and_then(|b| b.as_str()) {
                            Some("steer") => {
                                let Some(message) = value.get("message").and_then(|m| m.as_str())
                                else {
                                    respond!(
                                        id,
                                        command,
                                        false,
                                        serde_json::Value::String(
                                            "prompt needs a message".to_string()
                                        )
                                    );
                                    continue;
                                };
                                enqueue!(queued, "steer", message.to_string());
                                respond!(
                                    id,
                                    command,
                                    true,
                                    serde_json::json!({"disposition": "queued"})
                                );
                            }
                            Some("followUp") => {
                                let Some(message) = value.get("message").and_then(|m| m.as_str())
                                else {
                                    respond!(
                                        id,
                                        command,
                                        false,
                                        serde_json::Value::String(
                                            "prompt needs a message".to_string()
                                        )
                                    );
                                    continue;
                                };
                                enqueue!(queued, "follow_up", message.to_string());
                                respond!(
                                    id,
                                    command,
                                    true,
                                    serde_json::json!({"disposition": "queued"})
                                );
                            }
                            _ => {
                                respond!(
                                    id,
                                    command,
                                    false,
                                    serde_json::Value::String(
                                        "the agent is streaming; pass streamingBehavior \"steer\" or \"followUp\"".to_string()
                                    )
                                );
                            }
                        },
                        "steer" | "follow_up" => {
                            let Some(message) = value.get("message").and_then(|m| m.as_str())
                            else {
                                respond!(
                                    id,
                                    command,
                                    false,
                                    serde_json::Value::String(format!("{command} needs a message"))
                                );
                                continue;
                            };
                            enqueue!(queued, command, message.to_string());
                            respond!(
                                id,
                                command,
                                true,
                                serde_json::json!({"disposition": "queued"})
                            );
                        }
                        "cancel" => {
                            // Gh #407 §4.8 + the #621/#629 rule: a cancelled turn
                            // owns nothing, so its open question is denied and the
                            // client is told why instead of showing a modal for a
                            // turn that is over.
                            ui.close_all(rpc_ui::TURN_CANCELLED);
                            if let Some(flag) = cancel_flag.take() {
                                flag.cancel();
                            }
                            respond!(id, command, true, serde_json::json!({}));
                        }
                        "shutdown" => {
                            respond!(id, command, true, serde_json::json!({}));
                            ui.close_all(rpc_ui::SHUTTING_DOWN);
                            // A second `shutdown` while already draining is
                            // idempotent; it must not move the run out of the
                            // arm that owns it.
                            if streaming {
                                start_draining = true;
                            }
                        }
                        _ => {
                            respond!(
                                id,
                                command,
                                false,
                                serde_json::Value::String(format!("unknown command: {command}"))
                            );
                        }
                    }
                }
                if start_draining
                    && let Lifecycle::Streaming { run, queued } =
                        std::mem::replace(&mut lifecycle, Lifecycle::Closed)
                {
                    lifecycle = Lifecycle::Draining { run, queued };
                }
            }
            Input::RunDone(done) => {
                let (outcome, state) = *done;
                cancel_flag = None;
                // A question whose turn ended (a cancelled turn whose tool is
                // still blocked on the answer) is closed here, so no request
                // outlives the turn it belonged to (gh #621's pairing rule, in
                // this seam).
                ui.close_all(rpc_ui::TURN_ENDED);
                // Handed back by the future that owned it: `turn_state` only
                // ever leaves `Some` for a run that actually finished.
                turn_state = Some(state);
                let _ = outcome;
                let was_draining = matches!(lifecycle, Lifecycle::Draining { .. });
                let (Lifecycle::Streaming { mut queued, .. }
                | Lifecycle::Draining { mut queued, .. }) =
                    std::mem::replace(&mut lifecycle, Lifecycle::Closed)
                else {
                    continue;
                };
                // A steer belongs to the turn it was accepted during. If that
                // turn ended before a model-call boundary, the message never
                // lands - and it must not hijack a later prompt (gh #643).
                // No `queue-flushed` was emitted for it, so "accepted, never
                // injected" stays a distinct fact. Gh #194: a live guard's
                // reminder rides the same queue as a FollowUp; move it into
                // the pending follow-ups so the next turn carries it.
                {
                    let mut steer = super::lock(&queued.steer);
                    let reminders: Vec<_> = steer
                        .drain(..)
                        .filter(|message| message.mode == lca_protocol::SubmitMode::FollowUp)
                        .collect();
                    queued
                        .follow_ups
                        .extend(reminders.into_iter().map(|message| message.text));
                }
                match queued.take_follow_up(follow_up_mode) {
                    Some(next) => {
                        // Gh #643: the drain is visible to a JSON client, the
                        // same way the steer's drain is (gh #426).
                        queue_sink
                            .emit_queue_flushed(lca_protocol::SubmitMode::FollowUp.marker(), &next);
                        match spawn_run!(next, Some(lca_protocol::SubmitMode::FollowUp), &queued) {
                            Some(run) => {
                                lifecycle = if was_draining {
                                    Lifecycle::Draining { run, queued }
                                } else {
                                    Lifecycle::Streaming { run, queued }
                                };
                            }
                            None => {
                                // `turn_state` was just handed back, so this is
                                // unreachable; end rather than loop with work
                                // nobody can run.
                                lifecycle = Lifecycle::Closed;
                            }
                        }
                    }
                    None if was_draining => lifecycle = Lifecycle::Closed,
                    None => lifecycle = Lifecycle::Idle { queued },
                }
            }
        }
    }
    ui.shutdown();
    drop(event_tx);
    drop(response_tx);
    let _ = writer.await;
    finish(store, &session, agent_config).await;
    exit::OK
}

/// Persist the session and run the close hooks (the one-shot path's
/// ending, shared so shutdown cannot skip it).
///
/// **`async` since gh #268.** It used to be a sync function that called
/// `lca_core::drive_blocking(async { registry.on_session_close().await })` while
/// being driven from `async fn rpc` - a thread plus a nested single-thread Tokio
/// runtime inside a running async context, for a hook that is already `async fn`.
/// Awaiting runs the same hook to the same completion without either, and the
/// `store.close` after it still happens only once the teardown has finished,
/// because an `.await` is what drives a future to the end.
async fn finish(store: SessionStore, session: &lca_session::Session, agent_config: AgentConfig) {
    let close_registry = agent_config.extensions.clone();
    close_registry.on_session_close().await;
    let _ = store.close(session);
}
