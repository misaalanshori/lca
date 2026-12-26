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
fn spawn_reader<T: Stdio + 'static>(io: Arc<T>, waiting: Arc<std::sync::Mutex<Waiting>>) {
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
        }
    }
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
        spawn_reader(Arc::clone(&io), Arc::clone(&waiting));
        Session {
            io,
            waiting,
            next_id: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            send: Arc::new(std::sync::Mutex::new(())),
            timeout,
            cancel: None,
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

    /// One request whose answer is the `result` member.
    fn rpc(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
        match self.request(method, params)? {
            crate::wire::Reply::Result(result) => Ok(result),
            crate::wire::Reply::Error(error) => Err(error),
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
    /// Returns whether the server offers resources.
    pub fn initialize(&self) -> Result<bool, String> {
        let result = self.rpc("initialize", crate::wire::initialize_params())?;
        if result.get("protocolVersion").is_none() {
            return Err("MCP server omitted its protocol version".to_string());
        }
        let offers = result
            .get("capabilities")
            .and_then(|capabilities| capabilities.get("resources"))
            .is_some();
        self.notify("notifications/initialized")?;
        Ok(offers)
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

    /// List the URI templates (an unimplemented method reads as no
    /// templates, never an error).
    pub fn resource_templates(&self) -> Result<Vec<McpResourceTemplate>, String> {
        // gh #291: a JSON-RPC error for our id means the method is
        // unimplemented, which reads as "no templates", while a transport
        // failure (bad JSON, EOF, a timeout) propagates - a corrupt stream must
        // never masquerade as an empty listing.
        match self.request("resources/templates/list", serde_json::json!({}))? {
            crate::wire::Reply::Result(result) => Ok(templates_from_list(&result)),
            crate::wire::Reply::Error(_) => Ok(Vec::new()),
        }
    }

    /// Read one resource by URI.
    pub fn resource_read(&self, uri: &str) -> Result<Vec<ResourceContent>, String> {
        let result = self.rpc("resources/read", serde_json::json!({"uri": uri}))?;
        contents_from_read(&result)
    }

    /// List the server's tools, qualified for `server`.
    pub fn tools(&self, server: &str) -> Result<Vec<ServerTool>, String> {
        let result = self.rpc("tools/list", serde_json::json!({}))?;
        tools_from_list(server, &result)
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
mod stdio_session_tests {
    //! gh #291 + gh #632: the stdio session's id rule, its pending table, and
    //! the wedge a timed-out call used to cause.
    //!
    //! MCP servers interleave notifications with replies, answer out of order,
    //! and sometimes never answer at all. The session used to hold one lock
    //! across the write *and* the read, so a call that never got its reply left
    //! the lock held by an abandoned thread and every later call waited 60 s for
    //! a turn that had already ended. These rows drive the real [`Session`] over
    //! a transport the row controls: it blocks reads until the row supplies a
    //! chunk, so "two requests in flight" and "a reply arrives while nobody is
    //! waiting" are both reachable without a wall-clock guess.

    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    /// A [`Stdio`] the row drives: reads block until it queues a chunk,
    /// writes are recorded, and `close` is EOF.
    #[derive(Default)]
    struct DrivenIo {
        written: Mutex<Vec<String>>,
        to_read: Mutex<std::collections::VecDeque<Vec<u8>>>,
        wake: Condvar,
        closed: AtomicBool,
    }

    impl DrivenIo {
        fn queue(&self, line: &str) {
            let mut chunks = self.to_read.lock().expect("queue");
            let mut bytes = line.as_bytes().to_vec();
            bytes.push(b'\n');
            chunks.push_back(bytes);
            drop(chunks);
            self.wake.notify_all();
        }

        /// Queue a chunk exactly as given (a split frame, or an over-long line).
        fn queue_raw(&self, bytes: &[u8]) {
            let mut chunks = self.to_read.lock().expect("queue");
            chunks.push_back(bytes.to_vec());
            drop(chunks);
            self.wake.notify_all();
        }

        fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
            self.wake.notify_all();
        }

        fn written(&self) -> Vec<String> {
            self.written.lock().expect("written").clone()
        }

        /// Wait until `count` lines have been written (the row's handshake with
        /// the session's own threads).
        fn wait_written(&self, count: usize, what: &str) -> Vec<String> {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let written = self.written();
                if written.len() >= count {
                    return written;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{what}: only {} line(s) written: {written:?}",
                    written.len()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    impl Stdio for DrivenIo {
        fn write_all(&self, bytes: &[u8]) -> Result<(), String> {
            self.written
                .lock()
                .expect("written")
                .push(String::from_utf8_lossy(bytes).into_owned());
            Ok(())
        }

        fn read_some(&self, _max: usize) -> Result<Option<Vec<u8>>, String> {
            let mut chunks = self.to_read.lock().expect("queue");
            loop {
                if let Some(chunk) = chunks.pop_front() {
                    return Ok(Some(chunk));
                }
                if self.closed.load(Ordering::SeqCst) {
                    return Ok(None);
                }
                chunks = self.wake.wait(chunks).expect("queue");
            }
        }
    }

    fn reply(id: u64, result: serde_json::Value) -> String {
        serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
    }

    fn notification(method: &str) -> String {
        // Notifications carry `method` and NO `id`: that is the shape
        // the reader must discard.
        serde_json::json!({"jsonrpc": "2.0", "method": method}).to_string()
    }

    /// The id a written request carried, found by the method it names. A row
    /// answers what the session actually sent, which is what a server does.
    fn id_of(written: &[String], method: &str) -> u64 {
        written
            .iter()
            .find(|line| line.contains(method))
            .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .and_then(|request| request.get("id").and_then(|id| id.as_u64()))
            .unwrap_or_else(|| panic!("no {method} request in {written:?}"))
    }

    /// A session over a driven transport, with a short wait so a never-answered
    /// row costs its budget and not 60 s.
    fn session() -> (Arc<DrivenIo>, Session<DrivenProxy>) {
        let io = Arc::new(DrivenIo::default());
        let session = Session::with_timeout(DrivenProxy(io.clone()), Duration::from_millis(300));
        (io, session)
    }

    /// `Session<T>` needs a `T`, and the row needs the same `Arc` back: this is
    /// the handle both share.
    struct DrivenProxy(Arc<DrivenIo>);

    impl Stdio for DrivenProxy {
        fn write_all(&self, bytes: &[u8]) -> Result<(), String> {
            self.0.write_all(bytes)
        }
        fn read_some(&self, max: usize) -> Result<Option<Vec<u8>>, String> {
            self.0.read_some(max)
        }
    }

    // Verifies: gh #291 - a notification arriving before the reply is
    // discarded and the reply still answers the call.
    #[test]
    fn a_notification_before_the_reply_is_skipped() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the request reached the pipe");
        io.queue(&notification("notifications/message"));
        io.queue(&reply(
            id_of(&written, "tools/call"),
            serde_json::json!({"ok": true}),
        ));
        let answer = caller
            .join()
            .expect("caller")
            .expect("the reply is found past the notification");
        assert_eq!(answer, serde_json::json!({"ok": true}));
    }

    // Verifies: gh #291 - several kinds of notification, interleaved with the
    // reply, are all discarded.
    #[test]
    fn every_notification_kind_is_skipped() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/list", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the request reached the pipe");
        io.queue(&notification("notifications/message"));
        io.queue(&notification("notifications/progress"));
        io.queue(&notification("notifications/tools/list_changed"));
        io.queue(&reply(
            id_of(&written, "tools/list"),
            serde_json::json!({"tools": []}),
        ));
        let answer = caller
            .join()
            .expect("caller")
            .expect("every notification is skipped");
        assert_eq!(answer, serde_json::json!({"tools": []}));
    }

    // Verifies: gh #596 - the initialize payload advertises no `prompts`
    // capability, and the stdio transport writes the one shared builder. A
    // capability we never honour is the defect: a server that sees `prompts`
    // may stream prompt notifications and assume `prompts/list` will be
    // called. pi's client never declares it, and neither do we.
    #[test]
    fn the_initialize_request_does_not_advertise_prompts() {
        let params = crate::wire::initialize_params();
        assert!(
            params["capabilities"].get("prompts").is_none(),
            "the shared initialize params must not advertise prompts: {params}"
        );
        assert_eq!(
            params["capabilities"],
            serde_json::json!({}),
            "no client capability is declared: {params}"
        );

        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.initialize()
        });
        let written = io.wait_written(1, "the initialize request reached the pipe");
        let request: serde_json::Value =
            serde_json::from_str(&written[0]).expect("the written request is JSON");
        assert!(
            request["params"]["capabilities"].get("prompts").is_none(),
            "the stdio initialize request must not advertise prompts: {request}"
        );
        io.queue(&reply(
            id_of(&written, "initialize"),
            serde_json::json!({"protocolVersion": "2025-11-25"}),
        ));
        let offers = caller
            .join()
            .expect("caller")
            .expect("initialize completes");
        assert!(!offers, "the mock offers no resources");
    }

    // Verifies: gh #596 - a server may send
    // `notifications/prompts/list_changed` even though we advertise no prompts;
    // it is dropped by the notification catch-all, and the session is still
    // usable: a tools/call issued after it succeeds.
    #[test]
    fn a_prompts_list_changed_notification_is_ignored() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({"name": "echo"}))
        });
        let written = io.wait_written(1, "the tools/call reached the pipe");
        io.queue(&notification("notifications/prompts/list_changed"));
        io.queue(&reply(
            id_of(&written, "tools/call"),
            serde_json::json!({"content": [{"type": "text", "text": "still here"}]}),
        ));
        let answer = caller
            .join()
            .expect("caller")
            .expect("the call completes after the prompt notification");
        assert_eq!(
            answer["content"][0]["text"], "still here",
            "the notification leaves the session usable: {answer}"
        );
    }

    // Verifies: gh #632's first row - a notification arriving while a request is
    // outstanding is dispatched (dropped) without disturbing the wait, and the
    // reply still lands. This is the old wedge's *ordinary* case, pinned on the
    // path that used to hold the lock.
    #[test]
    fn a_notification_during_a_request_does_not_wedge_the_session() {
        let (io, session) = session();
        let caller = std::thread::spawn(move || session.rpc("tools/call", serde_json::json!({})));
        io.wait_written(1, "the request reached the pipe");
        io.queue(&notification("notifications/progress"));
        io.queue(&reply(1, serde_json::json!({"served": "first"})));
        let answer = caller.join().expect("caller").expect("answered");
        assert_eq!(answer, serde_json::json!({"served": "first"}));
    }

    // Verifies: gh #632 - a request that is never answered times out, and the
    // session is still usable afterwards: the timed-out entry is removed, so the
    // late reply finds nobody and the next request gets its own answer. This is
    // the wedge's real cost, not the timeout itself.
    #[test]
    fn a_request_that_is_never_answered_times_out_without_poisoning_the_session() {
        let (io, session) = session();
        let error = session
            .rpc("tools/call", serde_json::json!({}))
            .expect_err("nobody answers");
        assert!(error.contains("timed out"), "{error}");
        assert!(error.contains("tools/call"), "the method is named: {error}");
        assert!(error.contains("id 1"), "the id is named: {error}");

        // The answer to the abandoned call arrives late: it must be dropped, not
        // handed to the next caller.
        io.queue(&reply(1, serde_json::json!({"stale": true})));
        let second = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/list", serde_json::json!({}))
        });
        let written = io.wait_written(2, "the second request reached the pipe");
        io.queue(&reply(
            id_of(&written, "tools/list"),
            serde_json::json!({"stale": false}),
        ));
        let answer = second.join().expect("caller").expect("second answers");
        assert_eq!(
            answer,
            serde_json::json!({"stale": false}),
            "the second call must not read the first call's late answer"
        );
    }

    // Verifies: gh #632 - replies are matched by id only: two requests in flight
    // with their answers delivered in the opposite order each receive their own
    // payload. The pre-fix single-slot handoff handed out whatever arrived.
    #[test]
    fn a_reply_is_matched_to_its_own_id() {
        let (io, session) = session();
        let first = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/first", serde_json::json!({}))
        });
        let second = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/second", serde_json::json!({}))
        });
        let written = io.wait_written(2, "both requests reached the pipe");
        // Backwards on purpose: the later request's id is answered first.
        let mut ids = [
            (id_of(&written, "tools/first"), "first"),
            (id_of(&written, "tools/second"), "second"),
        ];
        ids.sort_by_key(|(id, _)| std::cmp::Reverse(*id));
        for (id, which) in ids {
            io.queue(&reply(id, serde_json::json!({"which": which})));
        }
        assert_eq!(
            first.join().expect("first").expect("first answers"),
            serde_json::json!({"which": "first"})
        );
        assert_eq!(
            second.join().expect("second").expect("second answers"),
            serde_json::json!({"which": "second"})
        );
    }

    // Verifies: gh #632 - a reply with an id nobody awaits is a stray, dropped
    // and not delivered to whatever happens to be waiting; the session stays
    // usable. Servers do send these (a cancelled request's answer).
    #[test]
    fn an_unknown_reply_id_is_dropped_not_delivered() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the request reached the pipe");
        io.queue(&reply(999, serde_json::json!({"stray": true})));
        io.queue(&reply(
            id_of(&written, "tools/call"),
            serde_json::json!({"ours": true}),
        ));
        let answer = caller.join().expect("caller").expect("our reply lands");
        assert_eq!(
            answer,
            serde_json::json!({"ours": true}),
            "the stray reply was thrown away"
        );
    }

    // Verifies: gh #632 - a line that is not JSON-RPC at all (a server printing a
    // banner on stdout) is skipped, not treated as corruption of the stream.
    #[test]
    fn a_banner_line_on_stdout_is_ignored() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the request reached the pipe");
        io.queue("mcp-echo-server v1.2.3 starting");
        io.queue(&reply(
            id_of(&written, "tools/call"),
            serde_json::json!({"ok": true}),
        ));
        let answer = caller
            .join()
            .expect("caller")
            .expect("the banner is not the stream's death");
        assert_eq!(answer, serde_json::json!({"ok": true}));
    }

    // Verifies: gh #291 - an error for OUR id is the server's answer and keeps
    // today's error shape.
    #[test]
    fn an_error_for_our_id_returns_the_error_payload() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the request reached the pipe");
        let id = id_of(&written, "tools/call");
        io.queue(&notification("notifications/message"));
        io.queue(
            &serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "unknown method"},
            })
            .to_string(),
        );
        let error = caller
            .join()
            .expect("caller")
            .expect_err("the error is the answer");
        assert!(error.contains("unknown method"), "{error}");
    }

    // Verifies: gh #291 - notification-only traffic never reports success: the
    // stream closes, every waiter is woken with the terminal error, and a later
    // request fails at once instead of waiting out its timeout.
    #[test]
    fn a_closed_stream_fails_the_wait_and_every_later_request() {
        let (io, session) = session();
        io.queue(&notification("notifications/message"));
        io.close();
        let error = session
            .rpc("tools/call", serde_json::json!({}))
            .expect_err("no reply means no success");
        assert!(error.contains("closed its stdout"), "{error}");
        let again = session
            .rpc("tools/call", serde_json::json!({}))
            .expect_err("the session stays dead");
        assert!(again.contains("closed its stdout"), "{again}");
    }

    // Verifies: gh #632 - a stream that cannot be framed (over 1 MiB with no
    // newline) fails the wait with that reason instead of spinning.
    #[test]
    fn an_unframable_stream_fails_the_wait() {
        let (io, session) = session();
        io.queue_raw(&vec![b'x'; 1024 * 1024 + 16]);
        let error = session
            .rpc("tools/call", serde_json::json!({}))
            .expect_err("an unframable stream is not a reply");
        assert!(error.contains("1 MiB"), "{error}");
    }

    // Verifies: gh #291 - `resource_templates` tolerates notifications the same
    // way instead of reporting "answered another call", and an unimplemented
    // method reads as no templates.
    #[test]
    fn resource_templates_skip_notifications() {
        let (io, session) = session();
        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.resource_templates()
        });
        let written = io.wait_written(1, "the request reached the pipe");
        io.queue(&notification("notifications/tools/list_changed"));
        io.queue(&reply(
            id_of(&written, "resources/templates/list"),
            serde_json::json!({"resourceTemplates": []}),
        ));
        let templates = caller
            .join()
            .expect("caller")
            .expect("a notification does not break the listing");
        assert!(templates.is_empty());
    }

    // Verifies: gh #291 - two sequential calls, each preceded by a notification:
    // call 2 must get its own reply, never call 1's.
    #[test]
    fn two_sequential_calls_stay_in_sync_across_notifications() {
        let (io, session) = session();

        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(1, "the first request reached the pipe");
        io.queue(&notification("notifications/message"));
        io.queue(&reply(
            id_of(&written, "tools/call"),
            serde_json::json!({"call": "first"}),
        ));
        let first = caller.join().expect("caller").expect("first call answers");
        assert_eq!(first, serde_json::json!({"call": "first"}));

        let caller = std::thread::spawn({
            let session = session.clone();
            move || session.rpc("tools/call", serde_json::json!({}))
        });
        let written = io.wait_written(2, "the second request reached the pipe");
        io.queue(&notification("notifications/progress"));
        io.queue(&reply(
            id_of(&written, "tools/call") + 1,
            serde_json::json!({"call": "second"}),
        ));
        let second = caller.join().expect("caller").expect("second call answers");
        assert_eq!(
            second,
            serde_json::json!({"call": "second"}),
            "the second call must not read the first call's reply"
        );
    }
    // Verifies: gh #730 - a cancelled request releases the caller within the
    // 1 s budget, sends `notifications/cancelled` for its id, and leaves the
    // same session usable for the next request.
    #[test]
    fn a_cancelled_request_tells_the_server_and_frees_the_session() {
        let (io, session) = session();
        let flag = lca_tools::CancelFlag::new();
        let bound = session.with_cancel(flag.clone());
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let caller = std::thread::spawn(move || {
            let _ = done_tx.send(bound.rpc("tools/call", serde_json::json!({"name": "echo"})));
        });
        let written = io.wait_written(1, "the request reached the pipe");
        let id = id_of(&written, "tools/call");
        flag.cancel();
        let error = done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the cancelled call returns within 1 s")
            .expect_err("a cancelled call is not answered");
        assert_eq!(error, crate::cancel::CANCELLED);

        let written = io.wait_written(2, "the cancel notice reached the pipe");
        let notice: serde_json::Value =
            serde_json::from_str(&written[1]).expect("the notice is JSON");
        assert_eq!(notice["method"], "notifications/cancelled");
        assert_eq!(notice["params"]["requestId"], id);
        assert_eq!(notice["params"]["reason"], crate::cancel::CANCELLED);

        let (second_tx, second_rx) = std::sync::mpsc::channel();
        let second = session.clone();
        std::thread::spawn(move || {
            let _ = second_tx.send(second.rpc("tools/list", serde_json::json!({})));
        });
        let written = io.wait_written(3, "the next request reached the pipe");
        let second_id = serde_json::from_str::<serde_json::Value>(&written[2])
            .expect("second request")
            .get("id")
            .and_then(|id| id.as_u64())
            .expect("id");
        io.queue(&reply(second_id, serde_json::json!({"tools": []})));
        let answer = second_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the next call answers")
            .expect("the next call is answered");
        assert_eq!(answer, serde_json::json!({"tools": []}));
        let _ = caller.join();
    }

    // Verifies: gh #730 - a late answer to a cancelled call is dropped, and the
    // next call still receives its own answer.
    #[test]
    fn a_late_answer_to_a_cancelled_call_is_dropped() {
        let (io, session) = session();
        let flag = lca_tools::CancelFlag::new();
        let bound = session.with_cancel(flag.clone());
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let caller = std::thread::spawn(move || {
            let _ = done_tx.send(bound.rpc("tools/call", serde_json::json!({"name": "first"})));
        });
        let written = io.wait_written(1, "the first request reached the pipe");
        let first_id = id_of(&written, "tools/call");
        flag.cancel();
        done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the cancelled call returns within 1 s")
            .expect_err("cancelled");
        io.wait_written(2, "the notice reached the pipe");

        // The late reply arrives before the next call does: it must find no
        // waiter.
        io.queue(&reply(first_id, serde_json::json!({"stale": true})));
        let (second_tx, second_rx) = std::sync::mpsc::channel();
        let second = session.clone();
        std::thread::spawn(move || {
            let _ = second_tx.send(second.rpc("tools/call", serde_json::json!({"name": "second"})));
        });
        let written = io.wait_written(3, "the second request reached the pipe");
        let second_id = serde_json::from_str::<serde_json::Value>(&written[2])
            .expect("second request")
            .get("id")
            .and_then(|id| id.as_u64())
            .expect("id");
        assert_ne!(second_id, first_id);
        io.queue(&reply(second_id, serde_json::json!({"fresh": true})));
        let answer = second_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the second call answers")
            .expect("the second call is answered");
        assert_eq!(answer, serde_json::json!({"fresh": true}));
        let _ = caller.join();
    }

    // Verifies: gh #730 - `initialize` is never cancelled by a notice.
    #[test]
    fn an_initialize_request_is_never_cancelled_by_a_notice() {
        let (io, session) = session();
        let flag = lca_tools::CancelFlag::new();
        let bound = session.with_cancel(flag.clone());
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(bound.rpc("initialize", serde_json::json!({})));
        });
        io.wait_written(1, "the initialize request reached the pipe");
        flag.cancel();
        let error = done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the initialize wait ends within 1 s")
            .expect_err("cancelled");
        assert_eq!(error, crate::cancel::CANCELLED);
        let written = io.written();
        assert_eq!(
            written.len(),
            1,
            "no cancel notice was written: {written:?}"
        );
        assert!(
            !written
                .iter()
                .any(|line| line.contains("notifications/cancelled")),
            "initialize is never cancelled by a notice: {written:?}"
        );
    }
}
