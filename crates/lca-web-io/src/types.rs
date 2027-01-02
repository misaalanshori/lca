//! The plain Rust halves of the `lca:embed` WIT types (gh #690), so the
//! reactor and its native tests never mention generated bindings.

/// One outbound HTTP request after the capability gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    /// The HTTP method.
    pub method: String,
    /// The URL to send.
    pub url: String,
    /// Header name/value pairs in caller order.
    pub headers: Vec<(String, String)>,
    /// Request body bytes, when present.
    pub body: Option<Vec<u8>>,
}

/// A response head; its request id then names the open body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpHead {
    /// The HTTP status code.
    pub status: u16,
    /// Response header name/value pairs as received.
    pub headers: Vec<(String, String)>,
}

/// One command the embedder's runner executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecRequest {
    /// The command text the model asked to run.
    pub command: String,
    /// The workspace directory it runs in.
    pub cwd: String,
    /// Environment pairs to overlay on the runner's own.
    pub env: Vec<(String, String)>,
    /// The timeout in effect, when the caller set one.
    pub timeout_ms: Option<u32>,
}

/// How a host command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecEnd {
    /// Exited with this status code.
    Exited(i32),
    /// Exceeded its timeout.
    TimedOut,
    /// Cut short by cancellation.
    Cancelled,
}

/// One answer to a permission question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Allow this call only.
    Once,
    /// Allow this call and persist its pattern.
    Always,
    /// Refuse the call.
    Deny,
}

/// One operation the agent submits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// Start an HTTP request; completes with [`Outcome::HttpHead`].
    HttpStart(HttpRequest),
    /// Read the next chunk of an open body, by body/request id.
    HttpRead {
        /// The id `http-start` returned and the host now names the body by.
        body: u64,
        /// Maximum bytes to return in this chunk.
        max: u32,
    },
    /// Ask the human through the page.
    AskPermission(String),
    /// Run a command through the page.
    Exec(ExecRequest),
}

/// What a completed request answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// An HTTP response head.
    HttpHead(HttpHead),
    /// One body chunk; `None` ends the body.
    HttpChunk(Option<Vec<u8>>),
    /// A permission answer.
    Decided(Decision),
    /// A command's end.
    ExecEnded(ExecEnd),
    /// The request failed with this message.
    Failed(String),
}

/// Everything the host delivers from `wait`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A submitted request completed with its outcome.
    Completed(u64, Outcome),
    /// Live command output bytes for one request.
    ExecOutput(u64, Vec<u8>),
    /// One frame from a sibling module.
    SiblingMessage(u32, Vec<u8>),
    /// A sibling module exited with this reason.
    SiblingExited(u32, String),
    /// Terminal input text (used by #701).
    Input(String),
    /// Terminal resize (columns, rows), used by #701.
    Resize(u16, u16),
    /// An opaque control message, used by #701.
    Control(String),
    /// Cancel the turn with this number.
    Cancel(u32),
}
