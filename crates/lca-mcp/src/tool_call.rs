//! One MCP tool call, with the server table unlocked and the blocking work off
//! the runtime thread (gh #554).
//!
//! Split out of `native.rs` when the resource trio's two-stage lookup pushed it
//! toward gate 11's 1,200-line ceiling. The rule this file exists to enforce:
//!
//! * **The table is a lookup, not a lease.** `execute_tool` clones what the call
//!   needs - the server-side tool name and a [`SessionHandle`] - and drops the
//!   `servers` guard *before* any I/O. A 60 s `tools/call` used to hold that
//!   guard for its whole duration, so `/mcp`, the status line, a settings change
//!   and `process_kill` all waited behind it. `process_kill` is what cancellation
//!   calls, so a slow server could freeze a turn's cancel.
//! * **The session is not the table.** [`SessionHandle`] clones the row's
//!   `Arc<Session<..>>`, so the exchange runs with the table released and, for
//!   stdio, with no session lock either: the pending table matches each reply to
//!   its own id (gh #632). That `Arc` is the same session the row owns - not a
//!   second registry.
//! * **Blocking work runs on `spawn_blocking`.** The pipe write/read and the HTTP
//!   exchange are synchronous by design (both transports bound themselves), and
//!   a turn awaits this from a Tokio worker. Embedders may run a current-thread
//!   runtime, where `block_in_place` panics, so `spawn_blocking` is the only
//!   answer that is correct in both.
//! * **A cancel releases the call and tells the server** (gh #730). It does not
//!   kill the server process or tear down its session: the wait observes the
//!   bridge's cancel generation, the transport stops waiting and sends
//!   `notifications/cancelled`, and the call returns a cancelled tool result.
//!
//! A server removed from the table mid-call (a concurrent edit, `land`, or
//! `shutdown`) is fine: the cloned `Arc` keeps the session alive for the
//! exchange's duration and the answer goes to the caller who asked for it. The
//! clone is why that is true rather than accidental.

use std::sync::{Arc, Mutex};

use crate::native::{LiveServer, McpBridge};

/// One server's session, held **without** the server table (gh #554).
///
/// The table owns the *set* of servers and hands out this handle for the
/// duration of one exchange. The `Arc` is not a second registry: it is the very
/// session the row owns, reachable after the row's lock is gone. That is what
/// lets a long call run with the table unlocked.
#[derive(Clone)]
pub(crate) enum SessionHandle {
    Stdio(crate::Session<crate::native::ChildPipe>),
    /// The session plus the row's "still mine" flag (gh #632 §3): a call that
    /// was resolved before a `/mcp disable` must refuse rather than reach a
    /// server the user just switched off.
    Http(
        Arc<Mutex<crate::remote::HttpSession>>,
        Arc<std::sync::atomic::AtomicBool>,
        lca_tools::CancelFlag,
    ),
}

impl SessionHandle {
    fn poisoned() -> String {
        "MCP session lock is poisoned".to_string()
    }

    /// One `tools/call`. The stdio session needs no lock (its pending table is
    /// the synchronisation, gh #632); the HTTP session's lock is bounded by its
    /// own per-request timeout.
    pub(crate) fn call(
        &self,
        name: &str,
        arguments: &serde_json::Value,
    ) -> Result<crate::ToolOutcome, String> {
        match self {
            SessionHandle::Stdio(session) => session.call(name, arguments),
            SessionHandle::Http(session, active, cancel) => {
                Self::still_active(active)?;
                let mut held = session.lock().map_err(|_| Self::poisoned())?;
                held.cancel = Some(cancel.clone());
                held.call(name, arguments)
            }
        }
    }

    /// Refuse an exchange whose row was disabled after this handle was resolved
    /// (gh #632 §3). Named, so the caller reads why rather than a transport
    /// error from a server it no longer owns.
    fn still_active(active: &std::sync::atomic::AtomicBool) -> Result<(), String> {
        if active.load(std::sync::atomic::Ordering::SeqCst) {
            Ok(())
        } else {
            Err("the MCP server was disabled; the call was not sent".to_string())
        }
    }

    /// The state a **runtime** terminal error implies (gh #632 §3), asked after
    /// an exchange failed. The stdio session knows when its stream died; the
    /// HTTP transport has no terminal latch (each exchange is its own request),
    /// so a 401 is classified from the error text by the caller.
    fn terminal_state(&self) -> Option<crate::native::ServerStateKind> {
        match self {
            SessionHandle::Stdio(session) => session
                .terminal_error()
                .map(crate::native::ServerStateKind::Failed),
            SessionHandle::Http(..) => None,
        }
    }

    fn resource_list(
        &self,
        cursor: Option<&str>,
    ) -> Result<(Vec<crate::McpResource>, Option<String>), String> {
        match self {
            SessionHandle::Stdio(session) => session.resource_list(cursor),
            SessionHandle::Http(session, active, cancel) => {
                Self::still_active(active)?;
                let mut held = session.lock().map_err(|_| Self::poisoned())?;
                held.cancel = Some(cancel.clone());
                held.resource_list(cursor)
            }
        }
    }

    fn resource_templates(
        &self,
    ) -> Result<(Vec<crate::McpResourceTemplate>, Option<String>), String> {
        match self {
            SessionHandle::Stdio(session) => session.resource_templates(),
            SessionHandle::Http(session, active, cancel) => {
                Self::still_active(active)?;
                let mut held = session.lock().map_err(|_| Self::poisoned())?;
                held.cancel = Some(cancel.clone());
                held.resource_templates()
            }
        }
    }

    fn resource_read(&self, uri: &str) -> Result<Vec<crate::ResourceContent>, String> {
        match self {
            SessionHandle::Stdio(session) => session.resource_read(uri),
            SessionHandle::Http(session, active, cancel) => {
                Self::still_active(active)?;
                let mut held = session.lock().map_err(|_| Self::poisoned())?;
                held.cancel = Some(cancel.clone());
                held.resource_read(uri)
            }
        }
    }
}

impl LiveServer {
    /// The session behind this server, bound to this call's cancel flag
    /// (gh #730), cloned so the caller can hold it with the server table
    /// unlocked (gh #554). Cheap: an `Arc` clone and a cloned flag; the
    /// per-server lock inside still serialises one exchange at a time.
    #[allow(clippy::wrong_self_convention)] // it returns a handle, not a session
    pub(crate) fn session(&self, cancel: &lca_tools::CancelFlag) -> SessionHandle {
        match self {
            LiveServer::Stdio { session, .. } => {
                SessionHandle::Stdio(session.with_cancel(cancel.clone()))
            }
            LiveServer::Http {
                session, active, ..
            } => SessionHandle::Http(Arc::clone(session), Arc::clone(active), cancel.clone()),
        }
    }
}

/// One server offering resources, resolved under the table lock and used after
/// it: the name for the reply, the handle for the I/O.
pub(crate) struct ResourceTarget {
    pub(crate) name: String,
    pub(crate) session: SessionHandle,
}

impl McpBridge {
    /// Run one call against its server. A server-side `isError` becomes a tool
    /// error; a transport failure becomes a dispatch failure (the host records
    /// it as an extension error).
    ///
    /// **The table is looked at, never held.** The guard is dropped before the
    /// blocking exchange, which is the whole of gh #554's first half.
    pub async fn execute_tool(
        &self,
        call: &lca_protocol::ToolCall,
    ) -> Result<lca_protocol::ToolResult, lca_protocol::DispatchError> {
        if matches!(
            call.name.as_str(),
            crate::LIST_RESOURCES_TOOL | crate::LIST_TEMPLATES_TOOL | crate::READ_RESOURCE_TOOL
        ) {
            return self.execute_resource(call).await;
        }
        // Step 1: a lookup, under the lock, that ends when the guard drops.
        // The **row** name travels with the handle so a runtime terminal error
        // can move the row it belongs to (gh #632 §3).
        let cancel = lca_tools::CancelFlag::new();
        let (row_name, name, session) = {
            let servers = self.locked();
            let (row, live) = servers
                .iter()
                .find_map(|row| {
                    let live = row.state.live()?;
                    live.calls().contains_key(&call.name).then_some((row, live))
                })
                .ok_or_else(|| {
                    lca_protocol::DispatchError::Failed(format!("unknown MCP tool {:?}", call.name))
                })?;
            (
                row.entry.name.clone(),
                live.calls()[&call.name].clone(),
                live.session(&cancel),
            )
        };
        let arguments: serde_json::Value = serde_json::from_str(&call.arguments)
            .map_err(|err| lca_protocol::DispatchError::Failed(format!("bad arguments: {err}")))?;
        // Step 2: the exchange, with no table lock at all (step 3 is the
        // blocking pool: a pipe/HTTP round trip is synchronous by design).
        // The handle is cloned for the blocking pool: the caller keeps its own
        // copy so a runtime terminal error can be classified after the exchange
        // (gh #632 §3).
        let call_session = session.clone();
        let outcome = match self
            .run_blocking("tools/call", &cancel, move || {
                call_session.call(&name, &arguments)
            })
            .await
        {
            Ok(Some(outcome)) => outcome,
            Ok(None) => return Ok(cancelled_result(&call.call_id)),
            Err(err) => {
                // Gh #632 §3: a runtime terminal error is a **state change**, not
                // only a failed call. The stdio session names its own terminal
                // error; an HTTP 401 is the transport's `requires sign-in` text.
                let detail = match &err {
                    lca_protocol::DispatchError::Failed(detail) => detail.clone(),
                    other => other.to_string(),
                };
                let classified = session.terminal_state().or_else(|| {
                    detail
                        .contains(crate::remote::NEEDS_AUTH_MARKER)
                        .then(|| crate::ServerStateKind::NeedsSignIn(detail.clone()))
                });
                if let Some(state) = classified {
                    self.mark_terminal(&row_name, state);
                }
                return Err(err);
            }
        };
        Ok(if outcome.error {
            lca_protocol::ToolResult::error(call.call_id.clone(), outcome.text)
        } else {
            lca_protocol::ToolResult::ok(call.call_id.clone(), outcome.text)
        })
    }

    /// Run one resource call (the trio routes here before the server table:
    /// the tools belong to the bridge, not to one server).
    ///
    /// Same two-stage shape as [`McpBridge::execute_tool`]: resolve the targets
    /// under the lock, then do every exchange with the table released. The
    /// staging write at the end is blocking too, so the whole arm runs on the
    /// blocking pool.
    async fn execute_resource(
        &self,
        call: &lca_protocol::ToolCall,
    ) -> Result<lca_protocol::ToolResult, lca_protocol::DispatchError> {
        let failed = |detail: String| lca_protocol::DispatchError::Failed(detail);
        let cancel = lca_tools::CancelFlag::new();
        let args: serde_json::Value = serde_json::from_str(&call.arguments)
            .map_err(|err| lca_protocol::DispatchError::Failed(format!("bad arguments: {err}")))?;
        let text = |key: &str| {
            args.get(key)
                .and_then(|value| value.as_str())
                .map(str::to_string)
        };
        let name = call.name.clone();
        match name.as_str() {
            crate::LIST_RESOURCES_TOOL => {
                let (server, cursor) = match (text("server"), text("cursor")) {
                    (_, Some(cursor)) => cursor
                        .split_once(':')
                        .map(|(server, page)| (Some(server.to_string()), Some(page.to_string())))
                        .ok_or_else(|| failed("bad cursor".to_string()))?,
                    (server, None) => (server, None),
                };
                let targets = {
                    let locked = self.locked();
                    match server {
                        Some(server) => vec![Self::resource_target(&locked, &server, &cancel)?],
                        None if cursor.is_some() => {
                            return Err(failed("a cursor needs its server".to_string()));
                        }
                        None => Self::resource_targets(&locked, &cancel),
                    }
                };
                let call_id = call.call_id.clone();
                let rows = self
                    .run_blocking("resources/list", &cancel, move || {
                        let mut rows = Vec::new();
                        let mut next = None;
                        let mut more = Vec::new();
                        for target in &targets {
                            let (resources, page) = target
                                .session
                                .resource_list(cursor.as_deref())
                                .map_err(|err| format!("MCP server {:?}: {err}", target.name))?;
                            for resource in resources {
                                rows.push(crate::native::resource_row(&target.name, &resource));
                            }
                            if let Some(page) = page {
                                if targets.len() == 1 {
                                    next = Some(format!("{}:{page}", target.name));
                                } else {
                                    more.push(target.name.clone());
                                }
                            }
                        }
                        let mut answer = serde_json::json!({ "resources": rows });
                        if let Some(cursor) = next {
                            answer["nextCursor"] = cursor.into();
                        }
                        if !more.is_empty() {
                            answer["more"] = serde_json::json!(more);
                        }
                        Ok::<_, String>((answer, call_id))
                    })
                    .await?;
                let Some((answer, call_id)) = rows else {
                    return Ok(cancelled_result(&call.call_id));
                };
                Ok(lca_protocol::ToolResult::ok(call_id, answer.to_string()))
            }
            crate::LIST_TEMPLATES_TOOL => {
                let targets = {
                    let locked = self.locked();
                    match text("server") {
                        Some(server) => vec![Self::resource_target(&locked, &server, &cancel)?],
                        None => Self::resource_targets(&locked, &cancel),
                    }
                };
                let call_id = call.call_id.clone();
                let rows = self
                    .run_blocking("resources/templates/list", &cancel, move || {
                        let mut rows = Vec::new();
                        let mut truncated = serde_json::Map::new();
                        let mut errors = Vec::new();
                        for target in &targets {
                            let (templates, cut) = match target.session.resource_templates() {
                                Ok(found) => found,
                                Err(err) => {
                                    errors.push(format!("MCP server {:?}: {err}", target.name));
                                    continue;
                                }
                            };
                            for template in templates {
                                rows.push(serde_json::json!({
                                    "server": target.name,
                                    "uri_template": template.uri_template,
                                    "name": template.name,
                                }));
                            }
                            if let Some(reason) = cut {
                                truncated
                                    .insert(target.name.clone(), serde_json::Value::String(reason));
                            }
                        }
                        let mut answer = serde_json::json!({ "templates": rows });
                        if !truncated.is_empty() {
                            answer["truncated"] = serde_json::Value::Object(truncated);
                        }
                        if !errors.is_empty() {
                            answer["errors"] = serde_json::json!(errors);
                        }
                        Ok::<_, String>((answer.to_string(), call_id))
                    })
                    .await?;
                let Some((answer, call_id)) = rows else {
                    return Ok(cancelled_result(&call.call_id));
                };
                Ok(lca_protocol::ToolResult::ok(call_id, answer))
            }
            crate::READ_RESOURCE_TOOL => {
                let (Some(server), Some(uri)) = (text("server"), text("uri")) else {
                    return Err(failed(
                        "read_mcp_resource needs `server` and `uri`".to_string(),
                    ));
                };
                let target = {
                    let locked = self.locked();
                    Self::resource_target(&locked, &server, &cancel)?
                };
                let call_id = call.call_id.clone();
                let caps = self.caps.clone();
                let result = self
                    .run_blocking("resources/read", &cancel, move || {
                        let contents = target
                            .session
                            .resource_read(&uri)
                            .map_err(|err| format!("MCP server {:?}: {err}", target.name))?;
                        // Staging a binary payload writes a file through the temp
                        // scope, so this is blocking work too - and it must not run
                        // with the table held, which it no longer is.
                        crate::native::read_result(&caps, &call_id, &server, contents)
                    })
                    .await?;
                let Some(result) = result else {
                    return Ok(cancelled_result(&call.call_id));
                };
                Ok(result)
            }
            other => Err(failed(format!("unknown MCP tool {other:?}"))),
        }
    }

    /// Every server offering resources, resolved under the table lock.
    fn resource_targets(
        servers: &[crate::native::ManagedServer],
        cancel: &lca_tools::CancelFlag,
    ) -> Vec<ResourceTarget> {
        servers
            .iter()
            .filter_map(|server| {
                let live = server.state.live()?;
                (live.offers_resources() && live.exposure() != lca_protocol::ToolExposure::Hidden)
                    .then(|| ResourceTarget {
                        name: server.entry.name.clone(),
                        session: live.session(cancel),
                    })
            })
            .collect()
    }

    /// One named server offering resources.
    fn resource_target(
        servers: &[crate::native::ManagedServer],
        name: &str,
        cancel: &lca_tools::CancelFlag,
    ) -> Result<ResourceTarget, lca_protocol::DispatchError> {
        Self::resource_targets(servers, cancel)
            .into_iter()
            .find(|target| target.name == name)
            .ok_or_else(|| {
                lca_protocol::DispatchError::Failed(format!("unknown MCP server {name:?}"))
            })
    }
}

/// A cancelled call's result: a tool error the model reads, not a
/// `DispatchError` (which the host records as an extension error, gh #730).
fn cancelled_result(call_id: &str) -> lca_protocol::ToolResult {
    lca_protocol::ToolResult::error(call_id.to_string(), crate::cancel::CANCELLED.to_string())
}

impl McpBridge {
    /// Run blocking MCP work on the blocking pool and map a panic in it to a
    /// named dispatch failure (gh #554). A bridge cancel releases the caller at
    /// once and sets the per-call flag so the transport stops waiting and tells
    /// the server (gh #730); `Ok(None)` is that cancelled result.
    ///
    /// Not `block_in_place`: the turn is awaited from a Tokio worker, and an
    /// embedder may run a current-thread runtime where `block_in_place` panics.
    /// `spawn_blocking` is correct under both, which is why it is the only
    /// shape here.
    async fn run_blocking<T: Send + 'static>(
        &self,
        what: &'static str,
        flag: &lca_tools::CancelFlag,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<Option<T>, lca_protocol::DispatchError> {
        if self.cancels.is_cancelled() {
            return Ok(None);
        }
        let task = tokio::task::spawn_blocking(work);
        tokio::select! {
            biased;
            () = self.cancels.cancelled() => {
                flag.cancel();
                Ok(None)
            }
            joined = task => match joined {
                Ok(Ok(value)) => Ok(Some(value)),
                Ok(Err(detail)) => Err(lca_protocol::DispatchError::Failed(detail)),
                Err(join) => Err(lca_protocol::DispatchError::Failed(format!(
                    "MCP {what} failed: {}",
                    if join.is_panic() {
                        "the worker panicked"
                    } else {
                        "the worker did not finish"
                    }
                ))),
            },
        }
    }
}
