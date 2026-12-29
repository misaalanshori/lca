//! The stdio session: one reader per server, a pending table of requests
//! waiting for their reply, and the transport trait both payload writers use
//! (gh #632).
//!
//! **Nothing here holds a lock across I/O.** A request registers its id and
//! channel, writes its line under a short gate, then waits on its own channel;
//! the reader routes each arriving message by id alone. That is what makes a
//! timed-out or cancelled call cost only itself: its entry is removed, and the
//! late reply finds nobody instead of being handed to the next caller.
//!
//! Split out of `lib.rs` for gate 11's 1,200-line ceiling. Every public path is
//! unchanged (`lca_mcp::Session`, `lca_mcp::Stdio`, `lca_mcp::read_line`,
//! `lca_mcp::DEFAULT_REQUEST_TIMEOUT`), because `lib.rs` re-exports them.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{
    McpResource, McpResourceTemplate, ResourceContent, ServerTool, ToolOutcome, contents_from_read,
    outcome_from_result, resources_from_list, templates_from_list, tools_from_list,
};

/// The byte pipe both adapters speak: blocking writes, blocking reads
/// of whatever is available (`None` at EOF).
///
/// `Sync` is part of the contract (gh #632): the session gives one reader thread
/// the same transport the writers use, so a transport that can only be touched
/// from one thread cannot be a session's pipe.
pub trait Stdio: Send + Sync {
    /// Write every byte (flush included).
    fn write_all(&self, bytes: &[u8]) -> Result<(), String>;
    /// Read up to `max` bytes; `None` at EOF.
    fn read_some(&self, max: usize) -> Result<Option<Vec<u8>>, String>;
}

/// Read one `\n`-terminated line, accumulating into `buf`. Bounded: a
/// server that never terminates a line refuses the call instead of
/// hanging the turn.
pub fn read_line(io: &dyn Stdio, buf: &mut Vec<u8>) -> Result<String, String> {
    loop {
        if let Some(end) = buf.iter().position(|byte| *byte == b'\n') {
            let line = buf.drain(..=end).collect::<Vec<u8>>();
            return String::from_utf8(line)
                .map_err(|_| "MCP server answered non-UTF-8".to_string());
        }
        if buf.len() > 1024 * 1024 {
            return Err("MCP server answered over 1 MiB without a newline".to_string());
        }
        match io.read_some(64 * 1024) {
            Ok(Some(chunk)) => buf.extend_from_slice(&chunk),
            Ok(None) => return Err("MCP server closed its stdout".to_string()),
            Err(err) => return Err(err),
        }
    }
}

/// The default time one request may wait for its reply. The HTTP side's
/// `HttpServerConfig::timeout()` default is the same number, so a slow server
/// fails at the same moment on either transport.
pub const DEFAULT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// What the reader thread and the requesters share: the replies somebody is
/// waiting for, and the stream's terminal error once it has stopped (gh #632).
///
/// **One lock, no lock across I/O.** A requester inserts its sender and writes
/// its line under `send` (below), then waits on its own receiver with no lock
/// held. The reader takes a sender out and answers it. A waiter that gave up
/// removes its own entry, so a late reply finds nobody - which is what makes a
/// timed-out or cancelled call cost nothing but itself.
#[derive(Default)]
struct Waiting {
    replies: BTreeMap<u64, std::sync::mpsc::Sender<crate::wire::Reply>>,
    /// `Some` once the reader stopped: a request that arrives afterwards fails
    /// at once instead of waiting out its timeout for a reply nobody will read.
    terminal: Option<String>,
}

impl Waiting {
    /// The terminal error, when the stream is already gone.
    fn terminal(&self) -> Option<String> {
        self.terminal.clone()
    }

    /// Stop the stream: every waiter's sender is dropped, so each one wakes
    /// with `Disconnected` and reads this text.
    fn fail(&mut self, error: String) {
        if self.terminal.is_none() {
            self.terminal = Some(error);
        }
        self.replies.clear();
    }
}

/// Lock the shared table, recovering a poisoned guard (a panicking waiter must
/// not make every later call a different kind of failure).
fn lock_waiting(waiting: &std::sync::Mutex<Waiting>) -> std::sync::MutexGuard<'_, Waiting> {
    waiting
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The reader thread: one thread per stdio server, owning the read side for the
/// session's whole life (gh #632).
///
/// It routes by id and nothing else. A notification belongs to nobody and is
/// dropped; a reply with an id nobody awaits is a stray (the answer to a call
/// that timed out) and is dropped; a reply with our id goes to *that* waiter.
/// A server's banner line on stdout is not JSON-RPC, so it is skipped rather
/// than failing the stream; a stream that cannot be framed (>1 MiB without a
/// newline, or a read error) fails every waiter and stops.
fn spawn_reader<T: Stdio + 'static>(
    io: Arc<T>,
    waiting: Arc<std::sync::Mutex<Waiting>>,
    send: Arc<std::sync::Mutex<()>>,
    modern: Arc<std::sync::atomic::AtomicBool>,
) {
    // The reader thread never writes to the pipe: a server blocked on its
    // output would then block both sides (gh #734). A second thread takes ready
    // reply lines from a bounded channel and writes them under the send gate.
    // When the reader stops, the sender drops and this thread ends after it
    // drains.
    let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel::<String>(16);
    let writer_io = Arc::clone(&io);
    let writer_send = Arc::clone(&send);
    let writer = std::thread::Builder::new()
        .name("mcp-stdio-replies".to_string())
        .spawn(move || {
            while let Ok(line) = reply_rx.recv() {
                let _gate = writer_send
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                // A write error is left for the next request to find.
                let _ = writer_io.write_all(line.as_bytes());
            }
        });
    if writer.is_err() {
        lock_waiting(&waiting)
            .fail("cannot start the MCP reply thread; the server cannot be used".to_string());
        return;
    }
    let shared = Arc::clone(&waiting);
    let spawned = std::thread::Builder::new()
        .name("mcp-stdio-reader".to_string())
        .spawn(move || {
            let mut buf = Vec::new();
            loop {
                let line = match read_line(&*io, &mut buf) {
                    Ok(line) => line,
                    Err(error) => {
                        lock_waiting(&shared).fail(error);
                        return;
                    }
                };
                let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };
                match crate::wire::dispatch(&message) {
                    crate::wire::Dispatch::Notification | crate::wire::Dispatch::Foreign => {}
                    crate::wire::Dispatch::Request { id, method } => {
                        // Modern servers must not send requests; a client reply
                        // is forbidden, so it is dropped (gh #767).
                        if modern.load(std::sync::atomic::Ordering::SeqCst) {
                            continue;
                        }
                        if let Ok(reply) =
                            serde_json::to_string(&crate::wire::server_reply(&id, &method))
                        {
                            let _ = reply_tx.try_send(format!("{reply}\n"));
                        }
                    }
                    crate::wire::Dispatch::Answer(id, reply) => {
                        // `None` is the stray answer to a call that already
                        // gave up: dropping it is the whole point of the table.
                        if let Some(sender) = lock_waiting(&shared).replies.remove(&id) {
                            let _ = sender.send(reply);
                        }
                    }
                    crate::wire::Dispatch::UnattributedError(error) => {
                        // A null-id error names no request. With exactly one
                        // request in flight it can only belong to that one, so
                        // the server's diagnosis reaches it (gh #336); with more
                        // than one, guessing would be the wrong-answer bug this
                        // slice exists to remove, so it is dropped.
                        let sole = {
                            let table = lock_waiting(&shared);
                            if table.replies.len() == 1 {
                                table.replies.keys().next().copied()
                            } else {
                                None
                            }
                        };
                        if let Some(id) = sole
                            && let Some(sender) = lock_waiting(&shared).replies.remove(&id)
                        {
                            let _ = sender.send(crate::wire::Reply::Error(error));
                        }
                    }
                }
            }
        });
    if spawned.is_err() {
        // No reader means no reply can ever arrive: the session is born dead,
        // and every request says why instead of waiting out its timeout.
        lock_waiting(&waiting)
            .fail("cannot start the MCP reader thread; the server cannot be used".to_string());
    }
}

/// The live side of one spawned server: `initialize`, the
/// `notifications/initialized` handshake, `tools/list`, `tools/call`.
///
/// Shared through an `Arc` and called from any thread: the pipe write is
/// serialized, the reply is awaited without a lock, and the ids are minted
/// atomically. There is no `&mut` method on purpose - a `&mut` session is a
/// session only one caller can hold, which is the shape that wedged it.
pub struct Session<T: Stdio> {
    io: Arc<T>,
    waiting: Arc<std::sync::Mutex<Waiting>>,
    /// Shared, not copied: two handles on one session must mint distinct ids
    /// (a copied counter would hand the same id to two waiters, which is the
    /// wrong-answer bug this table exists to remove).
    next_id: Arc<std::sync::atomic::AtomicU64>,
    /// Serializes "register this id, then write its line" against every other
    /// request, so a reply cannot be read for an id that is not yet in the
    /// table. It covers a pipe write (bounded by the pipe buffer), never a
    /// read.
    send: Arc<std::sync::Mutex<()>>,
    /// How long one request may wait for its reply.
    timeout: std::time::Duration,
    /// The turn's cancel flag for this call's wait (gh #730). `None` for the
    /// connection handshake and for callers outside a turn.
    cancel: Option<lca_tools::CancelFlag>,
    /// The protocol version negotiated by `initialize` (gh #734) or named by
    /// `server/discover` (gh #767).
    protocol: Arc<std::sync::Mutex<Option<String>>>,
    /// Whether this session speaks the 2026-07-28 era (gh #767).
    modern: Arc<std::sync::atomic::AtomicBool>,
}

/// A second handle on the same session: same pipe, same pending table, same id
/// counter. Not derived, because `T` itself is shared and need not be `Clone`
/// (the transport is behind its own `Arc`).
impl<T: Stdio> Clone for Session<T> {
    fn clone(&self) -> Session<T> {
        Session {
            io: Arc::clone(&self.io),
            waiting: Arc::clone(&self.waiting),
            next_id: Arc::clone(&self.next_id),
            send: Arc::clone(&self.send),
            timeout: self.timeout,
            cancel: self.cancel.clone(),
            protocol: Arc::clone(&self.protocol),
            modern: Arc::clone(&self.modern),
        }
    }
}

/// Why opening a server failed (gh #767).
pub(crate) enum OpenFailure {
    Final(String),
    /// It refused `initialize` and its process ended. Holds the refusal.
    Ended(String),
}

impl<T: Stdio + 'static> Session<T> {
    /// Wrap a spawned server's pipe and start its reader.
    pub fn new(io: T) -> Session<T> {
        Session::with_timeout(io, DEFAULT_REQUEST_TIMEOUT)
    }

    /// Same, with an explicit per-request wait (tests use a short one; the
    /// default is [`DEFAULT_REQUEST_TIMEOUT`]).
    pub fn with_timeout(io: T, timeout: std::time::Duration) -> Session<T> {
        let io = Arc::new(io);
        let waiting = Arc::new(std::sync::Mutex::new(Waiting::default()));
        let send = Arc::new(std::sync::Mutex::new(()));
        let modern = Arc::new(std::sync::atomic::AtomicBool::new(false));
        spawn_reader(
            Arc::clone(&io),
            Arc::clone(&waiting),
            Arc::clone(&send),
            Arc::clone(&modern),
        );
        Session {
            io,
            waiting,
            next_id: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            send,
            timeout,
            cancel: None,
            protocol: Arc::new(std::sync::Mutex::new(None)),
            modern,
        }
    }

    /// The same session bound to one call's cancel flag (gh #730): the
    /// session's locks and table stay shared, only the wait observes the flag.
    pub(crate) fn with_cancel(&self, cancel: lca_tools::CancelFlag) -> Session<T> {
        let mut session = self.clone();
        session.cancel = Some(cancel);
        session
    }

    /// Write one framed message, with the id registered first so its reply is
    /// never read before somebody can receive it.
    fn send_line(&self, id: Option<u64>, line: &str) -> Result<(), String> {
        let _gate = self
            .send
            .lock()
            .map_err(|_| "MCP session write lock is poisoned".to_string())?;
        {
            let table = lock_waiting(&self.waiting);
            if let Some(error) = table.terminal() {
                return Err(error);
            }
        }
        if let Err(error) = self.io.write_all(line.as_bytes()) {
            // The request never fully left, and the stream is not trustworthy
            // afterwards: fail this id and stop the session rather than let the
            // next caller wait 60 s for a reply to a half-written line.
            let mut table = lock_waiting(&self.waiting);
            if let Some(id) = id {
                table.replies.remove(&id);
            }
            table.fail(error.clone());
            return Err(error);
        }
        Ok(())
    }

    /// One JSON-RPC request: mint an id, register, write, wait for *that* id's
    /// reply. No lock is held while waiting.
    fn request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<crate::wire::Reply, String> {
        // A call that waited behind another one and arrives here already
        // cancelled is refused before it registers an id or writes a byte.
        if self
            .cancel
            .as_ref()
            .is_some_and(lca_tools::CancelFlag::is_cancelled)
        {
            return Err(crate::cancel::CANCELLED.to_string());
        }
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let params = if self.modern.load(std::sync::atomic::Ordering::SeqCst) {
            crate::era::with_meta(params)
        } else {
            params
        };
        let request = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut line = serde_json::to_string(&request)
            .map_err(|err| format!("cannot encode MCP request: {err}"))?;
        line.push('\n');
        let (sender, receiver) = std::sync::mpsc::channel();
        {
            let _gate = self
                .send
                .lock()
                .map_err(|_| "MCP session write lock is poisoned".to_string())?;
            {
                let mut table = lock_waiting(&self.waiting);
                if let Some(error) = table.terminal() {
                    return Err(error);
                }
                table.replies.insert(id, sender);
            }
            if let Err(error) = self.io.write_all(line.as_bytes()) {
                let mut table = lock_waiting(&self.waiting);
                table.replies.remove(&id);
                table.fail(error.clone());
                return Err(error);
            }
        }
        let deadline = std::time::Instant::now() + self.timeout;
        loop {
            if self
                .cancel
                .as_ref()
                .is_some_and(lca_tools::CancelFlag::is_cancelled)
            {
                lock_waiting(&self.waiting).replies.remove(&id);
                // MCP 2025-11-25: tell the server its request is no longer
                // wanted, but never cancel `initialize`. A failed notice
                // write is ignored; the call still ends as cancelled.
                if method != "initialize"
                    && let Ok(notice) = serde_json::to_string(&crate::cancel::cancel_notice(id))
                {
                    let _ = self.send_line(None, &format!("{notice}\n"));
                }
                return Err(crate::cancel::CANCELLED.to_string());
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let wait = match self.cancel {
                Some(_) => remaining.min(crate::cancel::CANCEL_POLL),
                None => remaining,
            };
            match receiver.recv_timeout(wait) {
                Ok(reply) => return Ok(reply),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if std::time::Instant::now() >= deadline {
                        // Give up only this call: the late reply will find no waiter,
                        // and the session is as usable as it was before it.
                        lock_waiting(&self.waiting).replies.remove(&id);
                        return Err(format!(
                            "MCP {method} timed out after {:?} (id {id})",
                            self.timeout
                        ));
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(lock_waiting(&self.waiting)
                        .terminal()
                        .unwrap_or_else(|| crate::wire::EOF_WITHOUT_REPLY.to_string()));
                }
            }
        }
    }

    /// The stream's terminal error, once the reader has stopped (gh #632).
    ///
    /// A timeout is *not* terminal and leaves this `None`: it costs only its own
    /// call. A closed pipe, a framing corruption or a reader that died are the
    /// terminal class, and they are what `Connected -> Failed` needs to name.
    pub(crate) fn terminal_error(&self) -> Option<String> {
        lock_waiting(&self.waiting).terminal()
    }

    /// One request whose answer is the `result` member, with the modern
    /// repeat loop and error explanation (gh #767).
    fn rpc(
        &self,
        method: &str,
        mut params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let modern = self.modern.load(std::sync::atomic::Ordering::SeqCst);
        if !modern {
            return match self.request(method, params)? {
                crate::wire::Reply::Result(result) => Ok(result),
                crate::wire::Reply::Error(error) => Err(error),
            };
        }
        let mut repeats = 0usize;
        loop {
            let result = match self.request(method, params.clone())? {
                crate::wire::Reply::Result(result) => result,
                crate::wire::Reply::Error(error) => return Err(crate::era::explain(error)),
            };
            match crate::era::next_step(result)? {
                crate::era::Step::Done(result) => return Ok(result),
                crate::era::Step::Repeat(state) => {
                    if repeats >= crate::era::MAX_REPEATS {
                        return Err(format!(
                            "MCP server asked for the same call {} times without finishing it",
                            crate::era::MAX_REPEATS
                        ));
                    }
                    repeats += 1;
                    match state {
                        Some(state) => params["requestState"] = state,
                        None => {
                            if let Some(object) = params.as_object_mut() {
                                object.remove("requestState");
                            }
                        }
                    }
                }
            }
        }
    }

    /// Send a notification (no id, no answer expected).
    fn notify(&self, method: &str) -> Result<(), String> {
        let line = format!(
            "{}\n",
            serde_json::json!({"jsonrpc": "2.0", "method": method})
        );
        self.send_line(None, &line)
    }

    /// The MCP opening handshake: `initialize`, then the client must
    /// send `notifications/initialized` before any other call.
    pub fn initialize(&self) -> Result<crate::era::Opened, String> {
        *self
            .protocol
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        self.modern
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let result = self.rpc("initialize", crate::wire::initialize_params())?;
        let version = crate::wire::negotiated_version(&result)
            .ok_or_else(|| "MCP server omitted its protocol version".to_string())?;
        *self
            .protocol
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(version.clone());
        let resources = result
            .get("capabilities")
            .and_then(|capabilities| capabilities.get("resources"))
            .is_some();
        self.notify("notifications/initialized")?;
        Ok(crate::era::Opened { version, resources })
    }

    /// Open the server in the era it speaks (gh #767). `refusal`: what an
    /// earlier process of this server said to `initialize`; skips the handshake.
    pub(crate) fn open(&self, refusal: Option<String>) -> Result<crate::era::Opened, OpenFailure> {
        {
            *self
                .protocol
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            self.modern
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
        let earlier = refusal.is_some();
        let refusal = match refusal {
            Some(refusal) => refusal,
            None => match self.initialize() {
                Ok(opened) => return Ok(opened),
                Err(err) if crate::era::refused(&err) => err,
                Err(err) => return Err(OpenFailure::Final(err)),
            },
        };
        self.modern.store(true, std::sync::atomic::Ordering::SeqCst);
        *self
            .protocol
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some(crate::era::MODERN_VERSION.to_string());
        let mut discover = self.clone();
        if !earlier {
            discover.timeout = discover.timeout.min(crate::era::DISCOVER_TIMEOUT);
        }
        let outcome = match discover.rpc("server/discover", serde_json::json!({})) {
            Ok(result) => crate::era::opened(&result),
            Err(second) => {
                self.modern
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                *self
                    .protocol
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                if self.terminal_error().is_some() {
                    return Err(OpenFailure::Ended(refusal));
                }
                return Err(OpenFailure::Final(crate::era::pick_error(refusal, second)));
            }
        };
        match outcome {
            Ok(opened) => Ok(opened),
            Err(err) => {
                self.modern
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                *self
                    .protocol
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                Err(OpenFailure::Final(err))
            }
        }
    }

    /// List one page of resources plus the next cursor.
    pub fn resource_list(
        &self,
        cursor: Option<&str>,
    ) -> Result<(Vec<McpResource>, Option<String>), String> {
        let mut params = serde_json::json!({});
        if let Some(cursor) = cursor {
            params["cursor"] = cursor.into();
        }
        let result = self.rpc("resources/list", params)?;
        Ok(resources_from_list(&result))
    }

    /// List every URI template page (an unimplemented method on the first page
    /// reads as no templates, never an error; gh #291, gh #734).
    pub fn resource_templates(&self) -> Result<(Vec<McpResourceTemplate>, Option<String>), String> {
        let mut first = true;
        let modern = self.modern.load(std::sync::atomic::Ordering::SeqCst);
        let pages = crate::wire::read_pages(!modern, |cursor| {
            let mut params = serde_json::json!({});
            if let Some(cursor) = cursor {
                params["cursor"] = cursor.into();
            }
            match self.rpc("resources/templates/list", params) {
                Ok(result) => {
                    first = false;
                    Ok(result)
                }
                // gh #291: a JSON-RPC error on the first page means the method
                // is unimplemented; a transport error propagates. A later-page
                // error is a cut (through `read_pages`).
                Err(err) if first && err.starts_with("MCP server errored:") => {
                    first = false;
                    Ok(serde_json::json!({"resourceTemplates": []}))
                }
                Err(err) => {
                    first = false;
                    Err(err)
                }
            }
        })?;
        let mut templates = Vec::new();
        for page in &pages.pages {
            templates.extend(templates_from_list(page));
        }
        Ok((templates, pages.cut))
    }

    /// Read one resource by URI.
    pub fn resource_read(&self, uri: &str) -> Result<Vec<ResourceContent>, String> {
        let result = self.rpc("resources/read", serde_json::json!({"uri": uri}))?;
        contents_from_read(&result)
    }

    /// List the server's tools, reading every page (gh #734), with finished
    /// notes (gh #767).
    pub fn tools(&self, server: &str) -> Result<(Vec<ServerTool>, Vec<String>), String> {
        let modern = self.modern.load(std::sync::atomic::Ordering::SeqCst);
        let pages = crate::wire::read_pages(!modern, |cursor| {
            let mut params = serde_json::json!({});
            if let Some(cursor) = cursor {
                params["cursor"] = cursor.into();
            }
            self.rpc("tools/list", params)
        })?;
        let mut tools = Vec::new();
        for page in &pages.pages {
            tools.extend(tools_from_list(server, page)?);
        }
        let mut notes = Vec::new();
        if let Some(cut) = pages.cut {
            notes.push(format!("list cut short: {cut}"));
        }
        Ok((tools, notes))
    }
}

impl<T: Stdio + 'static> Session<T> {
    /// Call one server tool by its server-side name (split impl: the
    /// listing mapper above is shared with the HTTP transport).
    pub fn call(&self, name: &str, arguments: &serde_json::Value) -> Result<ToolOutcome, String> {
        let result = self.rpc(
            "tools/call",
            serde_json::json!({"name": name, "arguments": arguments}),
        )?;
        Ok(outcome_from_result(&result))
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod stdio_session_tests;
