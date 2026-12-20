//! The capability engine's vocabulary and its free helpers: what a refusal
//! (`Denial`) is, what a grant set covers, the browser opener, the resource
//! source and its size caps, the mutex helper, and the path/address helpers the
//! engine calls.
//!
//! Split out of `mod.rs` for gate 11's 1,200-line ceiling (gh #570). The
//! `Capabilities` state and its methods stay in `mod.rs`, so a reader asking
//! *what a refusal is* or *what a grant covers* finds it here without walking
//! the engine.
//!
//! Every item is re-exported from `mod.rs` under the name it had, so no caller
//! or extension path changed.

use std::net::{IpAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lca_permissions::ScopeGrant;

use super::errors::BrowserError;
use lca_protocol::CapabilityError;

/// Lock a mutex, recovering a poisoned guard rather than panicking.
///
/// A panic while another thread held the lock leaves it poisoned; refusing
/// to recover would take the whole agent down with a lock that is still
/// perfectly usable (S3: one poison-tolerant style everywhere).
pub(crate) fn lock<T: ?Sized>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One recorded attempt: identity, what was tried, and why it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denial {
    /// The capability family: `fs`, `process`, or `pty`.
    pub capability: String,
    /// The parameter the guest supplied.
    pub parameter: String,
    /// Why it was refused.
    pub reason: String,
}

/// What one extension's manifest declared (FR-PERM-1), resolved into the
/// grants the engine enforces. Phase5's install flow intersects this with
/// user approval; until then the declared set is the granted set.
#[derive(Debug, Clone, Default)]
pub struct CapabilityGrants {
    /// Approved `fs` scopes and modes.
    pub fs: Vec<ScopeGrant>,
    /// The `fs` capability was declared at all (FR-PERM-1). An empty
    /// `[capabilities.fs]` table is the consent-first shape for an extension
    /// that only ever uses user-attached path grants (gh #5): it declares the
    /// capability, holds no fixed scope, and can reach nothing until the user
    /// attaches a path.
    pub fs_declared: bool,
    /// Ad hoc filesystem path grants attached by the user in the grant store
    /// (gh #5), never produced by a manifest. Live attachments are read from
    /// the store per call; this snapshot carries ones a caller installed
    /// directly (tests and native wiring).
    pub adhoc_fs: Vec<lca_permissions::FsPathGrant>,
    /// The `process` capability was declared.
    pub process: bool,
    /// The programs a manifest named for `process` (gh #645). Empty means the
    /// manifest did not narrow the capability; a non-empty list is an allowlist
    /// enforced at spawn, so the install consent can name the command instead
    /// of saying "some command".
    pub process_programs: Vec<String>,
    /// The `pty` capability was declared.
    pub pty: bool,
    /// The `net` (or `net-local`) capability was declared at all (gh
    /// #302). An empty declared host list is the *normal* shape for an
    /// extension whose hosts arrive by consent - webfetch ships
    /// `[capabilities.net] hosts = []` on purpose - so without this flag
    /// "declared, no hosts yet" is indistinguishable from "never
    /// declared", and the first real request died on the wrong gate with
    /// "no network capability declared".
    pub net_declared: bool,
    /// `net` patterns: internet hosts, HTTPS only (ADR-0011).
    pub net: Vec<lca_permissions::NetPattern>,
    /// `net-local` patterns: local ranges, HTTP allowed (ADR-0011).
    pub net_local: Vec<lca_permissions::LocalPattern>,
    /// User-attached hosts outside the manifest's vocabulary
    /// (FR-PERM-16); consent text names the exact host.
    pub adhoc_net: Vec<lca_permissions::NetPattern>,
    /// The loopback OAuth flow, when declared (FR-PROV-3).
    pub oauth: Option<lca_permissions::OAuthSettings>,
    /// The credentials capability, when declared (FR-PERM-6): the
    /// namespace is always `self.name`, never guest input.
    pub credentials: bool,
    /// The `completion` capability, when declared (ADR-0015): ask the
    /// host for a response from the active provider.
    pub completion: bool,
    /// The `tools` capability, when declared (gh #77): call other
    /// tools through the host.
    pub tools: bool,
    /// The `cli` capability, when declared (gh #171): run the extension's
    /// `cli` world as a host command with the process's argv, stdio and exit
    /// status. The `cli` world is opt-in too; the loader refuses the world
    /// without this grant at link time.
    pub cli: bool,
    /// The `session-control` capability, when declared (gh #135): drive the
    /// active session through `lca:host/session-control`. The world is opt-in
    /// too; the loader refuses the world without this grant at link time.
    pub session_control: bool,
    /// The `autocomplete.trigger` capability, when declared (gh #408): own
    /// trigger prefixes in the prompt editor and answer completion queries
    /// through the `autocomplete-trigger` world. The world is opt-in too; the
    /// loader refuses the world without this grant at link time.
    pub autocomplete_trigger: bool,
    /// The `stream-guard` capability, when declared (gh #194): inspect the
    /// live model stream and cancel it with a corrective reminder through the
    /// `hooks-stream-guard` world. The world is opt-in too; the loader refuses
    /// the world without this grant at link time.
    pub stream_guard: bool,
    /// The `session-query` capability, when declared (gh #5): list, read and
    /// search this project's prior sessions through `lca:host/session-archive`.
    /// The interface is imported by the `tool` world additively; the grant
    /// gates every call (an ungranted call is a recorded `not-granted`
    /// refusal, never data).
    pub session_query: bool,
    /// The `serve-http` capability's parameters (gh #363, ADR-0049), when
    /// declared. The listener is the host's; this is what the extension
    /// claimed, and its `Some(..)` is also "may be mounted on the port".
    pub serve_http: Option<lca_permissions::ServeHttpSettings>,
}

/// A browser launcher override for `Capabilities::set_browser_opener`.
/// The default is the platform launcher (`xdg-open`/`open`/`cmd start`).
pub type BrowserOpener = Arc<dyn Fn(&str) -> Result<(), BrowserError> + Send + Sync>;

/// Where an extension's read-only `resources/` bag lives (ADR-0030,
/// ADR-0032). The engine seam is identical for both delivery modes: an
/// installed package reads its files, a compiled-in extension serves an
/// `include_bytes!` table, and a caller with no bag uses `None`.
#[derive(Debug, Clone, Default)]
pub enum ResourceSource {
    /// The extension has no resource bag.
    #[default]
    None,
    /// An installed package's `resources/` directory.
    Dir(PathBuf),
    /// A compiled-in extension's embedded table: `(relative path, bytes)`.
    Embedded(&'static [(&'static str, &'static [u8])]),
}

/// Per-file size cap for one resource (ADR-0030's suggested 1 MB).
pub const RESOURCE_FILE_MAX_BYTES: u64 = 1024 * 1024;
/// Per-call read cap: a hostile package cannot pull the host into memory
/// games. A single read is one file, so it equals the file cap.
pub const RESOURCE_READ_MAX_BYTES: u64 = RESOURCE_FILE_MAX_BYTES;
/// Per-package size cap (ADR-0030's suggested 32 MB), enforced at install.
pub const RESOURCE_PACKAGE_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// How many turns `get-recent-turns` will ever answer (gh #354, ADR-0052).
///
/// A request, clamped here rather than trusted: the guest asks, the host
/// decides, so a guest asking `u32::MAX` gets 200 and cannot pull an unbounded
/// document out of the session it is already inside.
///
/// **How 200 was chosen** - measured, and the measurement decided something
/// other than what was expected. On a synthetic 2,000-turn session (one user
/// message, one assistant reply and a 4 KiB tool result per turn; 9.9 MB,
/// 8,002 records) the *read* dominates everything: reading the display view took
/// 1.6 s (release) and is the session reader's cost, paid by the turn loop
/// anyway. Building the feed for 200 turns took **13 ms** and for all 2,000
/// turns 10.5 ms - the same order, because both walk the same records. So this
/// number is **not** a clock: it is the size of the document a handoff should
/// be. 200 turns is past the point where a summary stops learning anything (the
/// in-tree `/handoff` summariser's own transcript budget is 12,000 characters,
/// roughly 20-40 turns), and it is the largest count whose answer still reads as
/// a conversation rather than a dump. The bytes are bounded separately, below.
pub const MAX_TURNS: u32 = 200;

/// How much text one message of the feed carries, head and tail (gh #354).
///
/// Without this a single 10 MB tool result would occupy the whole feed while
/// saying one thing. 4 KiB is about three screenfuls, and the cut keeps both
/// ends because a result's *conclusion* (`exit 0`, the failing assertion, the
/// summary line) is on the opposite end from its opening.
pub const MAX_TURN_TEXT: usize = 4096;

/// How much message text one **answer** carries, across every message (gh #354).
///
/// The bound that makes "a guest cannot pull an unbounded document" literally
/// true: [`MAX_TURNS`] bounds the turn count but not the messages inside a turn
/// (one turn can hold a hundred tool calls), so without this the answer would be
/// bounded only by the session's own size - 8.1 MB on the 2,000-turn session
/// above, which is a dump rather than a handoff.
///
/// 256 KiB is 21x the in-tree summariser's 12,000-character transcript budget:
/// enough that a guest with a larger appetite is not starved, small enough that
/// one `/handoff` cannot copy a session into a widget. Budgets are spent from
/// the **newest** end, so what survives is the tail the next session continues
/// from.
pub const MAX_FEED_TEXT: usize = 256 * 1024;

/// The session's own turns, resolved through the **display view** (gh #354,
/// ADR-0052).
///
/// Implemented by the host that owns the store (over the very read the
/// transcript uses), installed into every extension's capability engine at the
/// command seam. The engine above it clamps what a guest may ask for; this
/// trait answers what an honest host has.
pub trait TurnSource: Send + Sync {
    /// The most recent `max_turns` display turns, oldest first, each turn a list
    /// of messages oldest first. `max_turns` is already clamped to
    /// [`MAX_TURNS`] by the caller.
    ///
    /// Turns rather than one flat list because the engine's byte budget
    /// ([`MAX_FEED_TEXT`]) must be spent on **whole** turns: a feed that began
    /// halfway through one would open with a tool result whose question was cut
    /// off, in a document whose whole purpose is to be read by someone who was
    /// not there.
    fn recent_turns(&self, max_turns: usize) -> Vec<Vec<TurnMessage>>;
}

/// The session's branch-scoped **UI state** (gh #407 §4.7): what an extension's
/// widget persists into the session log, read back for the active branch.
///
/// The peer of [`TurnSource`] for the `ui` capability: implemented by the host
/// that owns the store (over the same store the transcript reads), installed
/// into every extension's capability engine when the registry is built. The
/// engine above the trait validates keys and values; this trait answers what an
/// honest host has.
pub trait UiStateSource: Send + Sync {
    /// The active branch's value for `key` as `extension` wrote it, or `None`
    /// when it has none (never written, or cleared by a tombstone).
    fn read(&self, extension: &str, key: &str) -> Option<String>;
    /// Append `extension`'s write of `key` to the active session. `None` is a
    /// tombstone that clears the key.
    ///
    /// # Errors
    ///
    /// A sentence naming why the write could not land (no session open, the
    /// store refused the append).
    fn write(&self, extension: &str, key: &str, value: Option<&str>) -> Result<(), String>;
}

/// A [`UiStateSource`] behind a type-free boundary, the way [`SharedTurns`] is:
/// the extension-dispatch trait cannot name this crate, so the host wraps the
/// `Arc` in this sized carrier and the capability engine downcasts it back.
#[derive(Clone)]
pub struct SharedUiState(pub Arc<dyn UiStateSource>);

/// The active session's live record, answered by the host that owns the
/// interface (gh #135). Every optional field is `None` where the host has no
/// session or no honest value; `turn_running` is `false` when no turn runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionInfo {
    /// The active session id.
    pub session_id: Option<String>,
    /// The active provider label (the extension or login preset serving it).
    pub provider: Option<String>,
    /// The active model id.
    pub model: Option<String>,
    /// Prompt tokens used by the last model call (input plus cache read and
    /// cache write), the footer's context figure.
    pub context_used: Option<u64>,
    /// The active model's context window, when known.
    pub context_limit: Option<u64>,
    /// Whether a turn is currently running.
    pub turn_running: bool,
}

/// The session-control seam (gh #135): the host implements it over the live
/// interface session; the capability engine gates and records every call.
///
/// The actions are queued, not performed inline: the host import runs on a
/// blocking thread (or the extension driver thread while the interface waits
/// for a command's plan), so a source that waited on the interface loop would
/// deadlock. `submit_prompt`/`switch_session` return once queued;
/// `session_info` reads the snapshot the loop publishes each iteration.
pub trait SessionControlSource: Send + Sync {
    /// Queue a user prompt into the active session (a follow-up while a turn
    /// runs; a turn on the next iteration when idle).
    ///
    /// # Errors
    ///
    /// A [`CapabilityError::Invalid`] or [`CapabilityError::Io`] naming why the
    /// host refused to queue it.
    fn submit_prompt(&self, text: &str) -> Result<(), CapabilityError>;
    /// Cancel the in-flight turn.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::Invalid`] when no turn is running.
    fn abort_turn(&self) -> Result<(), CapabilityError>;
    /// The host's live session record.
    fn session_info(&self) -> SessionInfo;
    /// Switch the active session to an existing id.
    ///
    /// # Errors
    ///
    /// [`CapabilityError::Invalid`] for an unknown id or while a turn runs.
    fn switch_session(&self, id: &str) -> Result<(), CapabilityError>;
}

/// A [`SessionControlSource`] behind the type-free dispatch boundary, the way
/// [`SharedTurns`] is: the dispatch trait cannot name this crate, so the host
/// wraps the `Arc` in this carrier and the capability engine downcasts it back.
#[derive(Clone)]
pub struct SharedSessionControl(pub Arc<dyn SessionControlSource>);

/// One message of the turn feed: the session's own, flattened the way the ABI's
/// `lca:host/types.message` record carries it (one text string, the tool calls,
/// the call this answers).
///
/// Flattened here rather than at the ABI crossing for one reason: the text
/// ceiling ([`MAX_TURN_TEXT`]) is the *host's* promise, and the host is the
/// engine, not the binding. A source that handed back blocks would put the cut
/// on the far side of the promise.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnMessage {
    /// Who wrote it: the protocol's own enum (gh #149), so the feed cannot
    /// invent a fifth role and the host's `lca:host/types` crossing has nothing
    /// to parse.
    pub role: lca_protocol::MessageRole,
    /// The message's text. Reasoning blocks never reach this field (ADR-0052).
    pub text: String,
    /// The calls an assistant message asked for.
    pub tool_calls: Vec<lca_protocol::ToolCall>,
    /// The call this message answers, for a `tool` message.
    pub tool_call_id: Option<String>,
}

impl Default for TurnMessage {
    /// What a builder that fills only some fields gets: no text, no calls, and
    /// the role of a message nobody attributed - user input. (`MessageRole`
    /// itself has no default on purpose: every real message states its role.)
    fn default() -> Self {
        Self {
            role: lca_protocol::MessageRole::User,
            text: String::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }
}

/// A [`TurnSource`] behind a type-free boundary, the way [`SharedBackend`] is:
/// the extension-dispatch trait cannot name this crate without dragging it into
/// the contract crate, so the host wraps the `Arc` in this sized carrier and the
/// capability engine downcasts it back.
///
/// [`SharedBackend`]: super::SharedBackend
#[derive(Clone)]
pub struct SharedTurns(pub Arc<dyn TurnSource>);

// ---------------------------------------------------------------------------
// The session-archive capability (gh #5): prior sessions of the same project
// ---------------------------------------------------------------------------

/// The most rows `list-sessions` returns (gh #5).
///
/// A request is clamped here rather than trusted: a guest asking for
/// `u32::MAX` rows gets this many. Fifty is the picker's practical list length
/// enough to find the session you want by title and time, small enough that
/// one answer is a screen of rows rather than a dump.
pub const MAX_ARCHIVE_LIST: u32 = 50;

/// The longest title/first-prompt preview one listing row carries (gh #5),
/// in characters. The same 80-column budget the `/resume` row label uses: a
/// preview is for recognition, not for reproducing the message.
pub const MAX_ARCHIVE_TITLE_CHARS: usize = 80;

/// The most search hits `search-sessions` returns (gh #5).
pub const MAX_ARCHIVE_HITS: u32 = 20;

/// The most sessions one `search-sessions` call scans (gh #5), newest first.
///
/// Bounds the I/O a single search can cause: the oldest sessions beyond this
/// window are reachable by `list-sessions` + `read-session`, but a broad query
/// cannot walk the whole archive.
pub const MAX_ARCHIVE_SCAN_SESSIONS: usize = 32;

/// How many bytes of message text one session contributes to a search (gh
/// #5), spent from the **newest** turn backwards. Matches the `/resume`
/// picker's index cap: the newest text is what a query is looking for, and one
/// session cannot make every keystroke scan a huge log.
pub const MAX_ARCHIVE_SESSION_TEXT_BYTES: usize = 128 * 1024;

/// The longest search snippet one hit carries (gh #5), in characters, after
/// whitespace collapse and any ellipses.
pub const MAX_ARCHIVE_SNIPPET_CHARS: usize = 160;

/// The longest `search-sessions` query accepted (gh #5), in characters.
pub const MAX_ARCHIVE_QUERY_CHARS: usize = 512;

/// One prior session's listing row (gh #5): what `list-sessions` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveSession {
    /// The session directory name (a valid session id).
    pub id: String,
    /// A bounded, single-line, control-free title/first-prompt preview.
    pub title: String,
    /// Last activity, epoch milliseconds.
    pub updated_ms: u64,
    /// User and assistant message count, as the session listing counts it.
    pub messages: u32,
}

/// One search hit inside a prior session's display text (gh #5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveHit {
    /// The session the match was found in.
    pub session_id: String,
    /// The role of the message that matched.
    pub role: lca_protocol::MessageRole,
    /// The 1-based turn number within that session.
    pub turn: u32,
    /// A bounded preview of the text around the first match in that message.
    pub snippet: String,
}

/// The session archive seam (gh #5): the host implements it over the session
/// store of the workspace's project; the capability engine gates and bounds
/// every call.
///
/// The engine above this trait owns the guest-facing caps ([`MAX_ARCHIVE_LIST`],
/// [`MAX_ARCHIVE_HITS`], [`MAX_ARCHIVE_QUERY_CHARS`], the bounds passed to the
/// source) and the grant check; the source owns the scope (this project's
/// sessions, current session excluded), id validation, and the display-view
/// projection.
pub trait SessionArchiveSource: Send + Sync {
    /// Prior sessions of this project, newest first, current session excluded,
    /// at most `limit` rows. Rows the store's listing would hide (no messages)
    /// are left out.
    fn list(&self, limit: usize) -> Vec<ArchiveSession>;
    /// One session's display turns, most recent `max_turns`, oldest first, the
    /// same projection `session-turns` uses. The returned turns are held to
    /// `max_turns` by the engine as well.
    ///
    /// # Errors
    ///
    /// An invalid or unknown session id is named ([`CapabilityError::Invalid`]);
    /// a log that cannot be read is [`CapabilityError::Io`].
    fn read_turns(
        &self,
        session_id: &str,
        max_turns: usize,
    ) -> Result<Vec<Vec<TurnMessage>>, CapabilityError>;
    /// Case-insensitive substring hits across prior sessions' display text,
    /// newest session and newest turn first, at most `limit`.
    ///
    /// # Errors
    ///
    /// An empty or oversized query is named ([`CapabilityError::Invalid`]).
    fn search(&self, query: &str, limit: usize) -> Result<Vec<ArchiveHit>, CapabilityError>;
}

/// A [`SessionArchiveSource`] behind a type-free boundary, the way
/// [`SharedTurns`] is: the extension-dispatch trait cannot name this crate, so
/// the host wraps the `Arc` in this carrier and the capability engine
/// downcasts it back.
#[derive(Clone)]
pub struct SharedSessionArchive(pub Arc<dyn SessionArchiveSource>);

/// Per-value cap for one `state` entry (ADR-0030's "few MB").
pub const STATE_VALUE_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Per-namespace cap for the whole `state` bag.
pub const STATE_TOTAL_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// The most hosts one OAuth flow may hold at once (gh #290 design point 5).
///
/// One OAuth flow's identity: what `Capabilities::oauth_begin` hands back, and
/// what every per-flow call takes (gh #629's path/state identity, extended to the
/// credential side by gh #632).
///
/// A **scoped** operation that is not an interactive flow (a token refresh, a
/// discovery probe) gets its own id from `Capabilities::oauth_host_scope`, so it
/// attaches hosts for the length of its own work and cannot inherit - or clear -
/// another flow's.
pub type FlowId = u32;

/// A metadata document is attacker-influenced input, so an unbounded host list
/// would let "grant the IdP" become "grant whatever the server listed". The
/// number lives here because this is the layer that enforces it;
/// `lca-mcp::oauth::MAX_FLOW_HOSTS` is the documented mirror a caller reads, and
/// a row pins the two equal so neither can drift alone.
pub const MAX_OAUTH_FLOW_HOSTS: usize = 8;

/// Validate a resource path: relative, no `..`, no NUL, no absolute.
pub(crate) fn resource_relative(path: &str) -> Result<String, CapabilityError> {
    if path.contains('\0') {
        return Err(CapabilityError::Invalid(
            "resource path contains NUL".into(),
        ));
    }
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Err(CapabilityError::Permission(format!(
            "resource path `{path}` is absolute"
        )));
    }
    let mut parts = Vec::new();
    for component in candidate.components() {
        match component {
            std::path::Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            std::path::Component::CurDir => {}
            _ => {
                return Err(CapabilityError::Permission(format!(
                    "resource path `{path}` leaves the extension's resource tree"
                )));
            }
        }
    }
    Ok(parts.join("/"))
}

/// Whether a relative `path` is under a relative `prefix`.
pub(crate) fn resource_under(path: &str, prefix: &str) -> bool {
    prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/"))
}

/// Collect a directory tree's files as `(relative path, size)`.
pub(crate) fn collect_resources(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, u64)>,
) -> Result<(), CapabilityError> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = entry.metadata()?;
        if meta.is_dir() {
            collect_resources(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            out.push((rel, meta.len()));
        }
    }
    Ok(())
}

/// The host's generic User-Agent (V2, ADR-0031): `lca/<version> (<os>;
/// <arch>; abi-<line>)`. Set at the net gate when the caller sets none, so
/// every extension is covered in one place and an endpoint can identify and
/// rate-limit the agent correctly.
pub fn default_user_agent() -> String {
    format!(
        "lca/{} ({}; {}; abi-{})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        lca_ext_abi::ABI_VERSION,
    )
}

/// Resolve a host:port to addresses with the blocking resolver (capability
/// calls run off the runtime's poll path, ADR-0014).
pub(crate) fn resolve_addrs(host: &str, port: u16) -> Result<Vec<IpAddr>, CapabilityError> {
    use std::net::SocketAddr;
    (host, port)
        .to_socket_addrs()
        .map(|iter| iter.map(|addr: SocketAddr| addr.ip()).collect())
        .map_err(|err| CapabilityError::Io(format!("cannot resolve {host}: {err}")))
}

/// Cut one feed message's text to `limit` bytes, keeping **both ends** and
/// naming that it was cut (gh #354).
///
/// Head and tail rather than head-only: a tool result's conclusion (`exit 0`,
/// the failing assertion, the summary line) is on the other end from its
/// invocation, and a summariser that sees only the opening of `cargo test`
/// output learns nothing. Never splits a UTF-8 sequence: both cuts walk back to
/// a char boundary, and the middle is replaced by a marker.
pub(crate) fn clamp_turn_text(text: &str, limit: usize) -> String {
    const MARKER: &str = "\n[... truncated]\n";
    if text.len() <= limit {
        return text.to_string();
    }
    // Guard the degenerate limit: without room for two halves and the marker,
    // the marker would exceed the ceiling it exists to enforce.
    if limit <= MARKER.len() + 2 {
        return text.chars().take(limit).collect();
    }
    let keep = limit - MARKER.len();
    let mut head_end = (keep / 2).min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len() - (keep - head_end);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!("{}{MARKER}{}", &text[..head_end], &text[tail_start..])
}

#[cfg(test)]
mod turn_text_tests {
    use super::clamp_turn_text;

    // Verifies: gh #354 - the feed's per-message ceiling keeps both ends, stays
    // inside its own limit, and never splits a character.
    #[test]
    fn a_long_message_keeps_its_opening_and_its_conclusion() {
        let text = format!("OPENING{}CONCLUSION", "x".repeat(10_000));
        let out = clamp_turn_text(&text, 4_096);
        assert!(out.starts_with("OPENING"), "{out:.60}");
        assert!(out.ends_with("CONCLUSION"), "{:60}", &out[out.len() - 60..]);
        assert!(out.len() <= 4_096, "{} > 4096", out.len());
        assert!(out.contains("truncated"));
    }

    #[test]
    fn a_short_message_is_untouched() {
        assert_eq!(clamp_turn_text("short", 4_096), "short");
    }

    #[test]
    fn a_multibyte_message_is_cut_on_a_character_boundary() {
        // Three bytes per char, an odd limit, and a length past the limit: the
        // cut must land on a boundary or the format! would panic.
        let text = "é".repeat(5_000);
        let out = clamp_turn_text(&text, 1_000);
        assert!(out.len() <= 1_000);
        assert!(out.starts_with('é') && out.ends_with('é'));
    }
}
