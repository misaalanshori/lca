//! The streaming body read and its checkout guard (gh #629 §1): a read can
//! never leave the handle `Busy`.

use super::*;

/// How long `net_request` waits for a response head before failing (gh #629
/// §1).
///
/// A server that has not answered the request line in a minute is not going to
/// answer at all, and the extension's thread is blocked on it. The body is a
/// **separate** clock ([`DEFAULT_BODY_READ_TIMEOUT`]): a slow download is not a
/// silent peer, and conflating the two either cuts off a large transfer or
/// waits five minutes on a dead socket. A caller with its own budget overrides
/// this with `Capabilities::set_http_header_timeout`; the capability catalog
/// states the number.
pub const DEFAULT_HEADER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// How long one `net_read_body` call waits for its next frame (gh #629 §1).
///
/// The model is the OAuth flow's 300-second window: a body may legitimately
/// stall between chunks (a model thinking, a long-poll), but not for five
/// minutes. A timeout here is **not fatal**: the body stays readable, so a
/// caller that retries picks up where it stopped
/// (`Capabilities::set_body_read_timeout` overrides it for a caller with its own
/// budget).
pub const DEFAULT_BODY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

impl Capabilities {
    /// Read up to `max` body bytes from the live stream; `None` at EOF.
    ///
    /// The body leaves the table while a frame wait is in flight, so a slow
    /// server never holds up the other capabilities' handles; a second
    /// concurrent reader of the same handle is refused.
    ///
    /// **A read never leaves the handle `Busy`** (gh #629 §1). The taken body
    /// lives in a `ResponseCheckout` whose `Drop` puts a state back, so no
    /// exit - a clean EOF, a stream error, a timeout, a cancellation, an early
    /// `?`, a panic - can strand the handle in the state that refuses every
    /// later read. A timeout or a cancellation releases the body **live**,
    /// because neither says anything about the stream: the next read attempts
    /// and continues where this one stopped. A stream error is terminal and is
    /// kept as `Failed`, so the next read reports the same failure instead of
    /// re-polling a dead connection.
    pub fn net_read_body(
        &self,
        handle: u32,
        max: usize,
    ) -> Result<Option<Vec<u8>>, CapabilityError> {
        self.net_read_body_inner(handle, max, None)
    }

    /// [`Self::net_read_body`] with a stop flag: cancelling it drops the
    /// in-flight frame wait, closing the connection (gh #767).
    pub fn net_read_body_until(
        &self,
        handle: u32,
        max: usize,
        stop: &crate::CancelFlag,
    ) -> Result<Option<Vec<u8>>, CapabilityError> {
        self.net_read_body_inner(handle, max, Some(stop))
    }

    fn net_read_body_inner(
        &self,
        handle: u32,
        max: usize,
        stop: Option<&crate::CancelFlag>,
    ) -> Result<Option<Vec<u8>>, CapabilityError> {
        use http_body_util::BodyExt as _;
        let max = max.max(1);
        let Some(mut checkout) = ResponseCheckout::take(&self.handles, handle)? else {
            return Ok(None); // the stream already ended
        };
        let deadline = self.body_read_timeout();

        let mut collected: Vec<u8> = Vec::new();
        let mut failure: Option<String> = None;
        loop {
            if collected.len() >= max {
                break;
            }
            let frame = {
                let Some(body) = checkout.body_mut() else {
                    checkout.release();
                    return Err(CapabilityError::Io(
                        "the response body was already released".to_string(),
                    ));
                };
                // The timeout is constructed where it is polled: inside
                // the runtime `drive` establishes, never before it.
                let pulled = self.drive_cancellable(stop, async {
                    tokio::time::timeout(deadline, body.frame()).await
                });
                match pulled {
                    Ok(Ok(Some(Ok(frame)))) => frame,
                    Ok(Ok(Some(Err(err)))) => {
                        failure = Some(format!("reading the response: {err}"));
                        break;
                    }
                    Ok(Ok(None)) => {
                        checkout.finish(ResponseBody::Finished);
                        if collected.is_empty() {
                            return Ok(None);
                        }
                        self.log_response_body_chunk(handle, &collected);
                        return Ok(Some(collected));
                    }
                    Ok(Err(_elapsed)) => {
                        // A timeout says nothing about the stream: release the
                        // body live so the caller's next read continues. Every
                        // chunk this call read was handed to the caller as it
                        // arrived, so nothing read is lost.
                        checkout.release();
                        return Err(CapabilityError::Timeout(format!(
                            "timed out after {}s waiting for the response body; \
                             the handle is still readable",
                            deadline.as_secs()
                        )));
                    }
                    Err(cancelled) => {
                        // The caller cancelled the turn, not the stream.
                        checkout.release();
                        return Err(cancelled);
                    }
                }
            };
            if let Ok(data) = frame.into_data() {
                collected.extend_from_slice(&data);
                // Return as soon as a data frame arrives so a streaming
                // body (SSE) is delivered incrementally rather than
                // buffered until `max` bytes or EOF (FR-CORE-4's
                // first-token latency).
                if !collected.is_empty() {
                    break;
                }
            }
            // Non-data frames (trailers) carry no body bytes.
        }

        match failure {
            // A frame arrived: the body continues.
            None => checkout.release(),
            // The stream is dead either way; keep the error for the read that
            // follows, or surface it now if nothing was read.
            Some(message) if collected.is_empty() => {
                checkout.finish(ResponseBody::Failed(message.clone()));
                return Err(CapabilityError::Io(message));
            }
            Some(message) => checkout.finish(ResponseBody::Failed(message)),
        }
        if collected.is_empty() {
            Ok(None)
        } else {
            self.log_response_body_chunk(handle, &collected);
            Ok(Some(collected))
        }
    }
}

/// One taken response body, returned to the handle table by `Drop` (gh #629
/// §1).
///
/// `ResponseBody::Busy` exists only between the take and this guard's
/// construction, so the state that refuses every later read cannot outlive a
/// read. The guard is the reason: **every** exit - an early `?`, a
/// cancellation, a panic unwinding through the read - restores a state, and a
/// caller that forgets to name one still gets the body back live rather than a
/// wedged handle.
///
/// The two endings are different on purpose:
///
/// * [`release`](Self::release) puts the body back **live** - a timeout, a
///   cancellation or a delivered chunk leaves the stream intact, so the next
///   read continues;
/// * [`finish`](Self::finish) writes a **terminal** state (EOF, or `Failed`
///   with the stream's own error) and drops the stream.
struct ResponseCheckout<'a> {
    handles: &'a Mutex<HandleTable>,
    id: u32,
    /// The body while this guard owns it; `None` once it has been returned.
    body: Option<Box<hyper::body::Incoming>>,
}

impl<'a> ResponseCheckout<'a> {
    /// Take the body out of the table, or say why it cannot be read.
    ///
    /// `Ok(None)` means the stream already ended (`Finished`) - the caller's
    /// answer is `Ok(None)` - while a `Failed` body reports its recorded error
    /// and a `Busy` body reports the concurrent reader.
    fn take(
        handles: &'a Mutex<HandleTable>,
        id: u32,
    ) -> Result<Option<ResponseCheckout<'a>>, CapabilityError> {
        let mut table = lock(handles);
        let body = match table.entries.get_mut(&id) {
            Some(HandleEntry::Response { body, .. }) => body,
            Some(_) => {
                return Err(CapabilityError::Invalid(format!(
                    "handle {id} is not a response"
                )));
            }
            None => {
                return Err(CapabilityError::NotFound(format!("unknown handle {id}")));
            }
        };
        match std::mem::replace(body, ResponseBody::Busy) {
            ResponseBody::Live(inner) => Ok(Some(ResponseCheckout {
                handles,
                id,
                body: Some(inner),
            })),
            ResponseBody::Failed(message) => {
                *body = ResponseBody::Failed(message.clone());
                Err(CapabilityError::Io(message))
            }
            ResponseBody::Finished => {
                *body = ResponseBody::Finished;
                Ok(None)
            }
            ResponseBody::Busy => {
                // A genuine concurrent reader: the other read still owns the
                // body and will put a state back when it finishes.
                *body = ResponseBody::Busy;
                Err(CapabilityError::Invalid(format!(
                    "handle {id} is being read already"
                )))
            }
        }
    }

    /// The body this guard owns, if it still owns one.
    ///
    /// `None` cannot happen while a caller holds the guard: only `release` and
    /// `finish` clear it, and both consume the guard. It is `Option` rather
    /// than an `expect` because the workspace denies panics in library code -
    /// the single caller turns the impossible arm into an ordinary error.
    fn body_mut(&mut self) -> Option<&mut hyper::body::Incoming> {
        self.body.as_deref_mut()
    }

    /// Put the body back live: the stream is intact and the next read may
    /// continue from here.
    fn release(mut self) {
        self.restore(None);
    }

    /// End the body: EOF, or the stream's own failure.
    fn finish(mut self, state: ResponseBody) {
        self.restore(Some(state));
    }

    fn restore(&mut self, terminal: Option<ResponseBody>) {
        let Some(owned) = self.body.take() else {
            return;
        };
        let mut table = lock(self.handles);
        if let Some(HandleEntry::Response { body, .. }) = table.entries.get_mut(&self.id) {
            // A handle closed mid-read stays closed: the entry is gone, and
            // dropping the body aborts the connection, which is correct.
            *body = match terminal {
                Some(state) => state,
                None => ResponseBody::Live(owned),
            };
        }
    }
}

impl Drop for ResponseCheckout<'_> {
    /// No exit can strand the handle: a body the caller never released goes
    /// back live, so the next read attempts rather than refusing.
    fn drop(&mut self) {
        self.restore(None);
    }
}
