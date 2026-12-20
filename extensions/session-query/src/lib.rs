//! Cross-session query (gh #5): one tool, `session_query`, over the
//! `session-query` capability's prior-session archive.
//!
//! The model asks for one of three actions:
//!
//! * `list` - this project's prior sessions, newest first, with id, a bounded
//!   title preview, last-updated time, and message count;
//! * `read` - one prior session's stripped dialogue (role + text turns, most
//!   recent turns first kept, the host's turn/text caps applied);
//! * `search` - a bounded case-insensitive substring search across prior
//!   sessions' display text, with session, turn, role, and a short snippet.
//!
//! **No raw log noise.** The tool never returns JSONL, record fields, usage,
//! ids inside tool calls, or model reasoning. Its answer is compact plain text
//! for the model to read: role-prefixed dialogue and one-line rows.
//!
//! **Scope and caps.** The host reads the same project's sessions only (the
//! `/resume` picker's current-folder scope), excludes the current session from
//! listing and search, and bounds every answer: 50 listing rows, 20 search hits,
//! 32 sessions scanned, 128 KiB of message text per searched session, at most
//! 200 turns / 4 KiB per message / 256 KiB total for a read. The extension
//! refuses a request that asks beyond a cap and names it; the host clamps too,
//! because a bound belongs at the trust boundary.
//!
//! **Ids are looked up, never used as paths.** A session id is passed to the
//! host's archive, which validates it (`valid_session_id`) and resolves it
//! inside this project; a malformed or unknown id is refused by name.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the module
//! holds the allowance.

#![deny(unsafe_code)]

/// The manifest this form ships with (single source for tests).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// Local mirrors of the host's archive ceilings, so the extension can refuse
/// an over-cap request by name before crossing the boundary. A native test
/// pins each mirror to `lca_tools`'s constant.
pub const MAX_LIST: u32 = 50;
/// The host's search-hit ceiling (`lca_tools::MAX_ARCHIVE_HITS`).
pub const MAX_HITS: u32 = 20;
/// The host's read turn ceiling (`lca_tools::MAX_TURNS`).
pub const MAX_READ_TURNS: u32 = 200;

/// The grants this form's manifest declares: only `session-query`.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used)] // the manifest's own literal is valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        session_query: true,
        ..Default::default()
    }
}

/// One prior-session listing row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    /// Session id.
    pub id: String,
    /// Bounded single-line title/first-prompt preview.
    pub title: String,
    /// Last activity, epoch milliseconds.
    pub updated_ms: u64,
    /// Message count.
    pub messages: u32,
}

/// One display message, stripped to its role and text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRow {
    /// Who wrote it: `user`, `assistant`, `tool`, or `system`.
    pub role: String,
    /// The message's text (never reasoning).
    pub text: String,
}

/// One search hit, stripped to its location and snippet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitRow {
    /// The session the match was found in.
    pub session_id: String,
    /// The matching message's role.
    pub role: String,
    /// The 1-based turn number within that session.
    pub turn: u32,
    /// Bounded single-line preview around the match.
    pub snippet: String,
}

/// What the tool needs from the host's `session-archive` import. One trait so
/// the native twin and the WASM guest run the same formatting and cap checks.
pub trait ArchiveHost {
    /// Prior sessions, newest first.
    fn list_sessions(&self, limit: u32) -> Result<Vec<SessionRow>, String>;
    /// One prior session's display messages.
    fn read_session(&self, session_id: &str, max_turns: u32) -> Result<Vec<MessageRow>, String>;
    /// Bounded substring search across prior sessions.
    fn search_sessions(&self, query: &str, limit: u32) -> Result<Vec<HitRow>, String>;
}

/// Parse and run one `session_query` call, returning the compact tool text.
///
/// Arguments are JSON: `action` (`list` | `read` | `search`) plus `session_id`
/// for `read`, `query` for `search`, and optional `limit` / `max_turns`.
pub fn run_query<H: ArchiveHost>(host: &H, arguments: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(arguments).map_err(|err| format!("arguments are not JSON: {err}"))?;
    let action = value
        .get("action")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "session_query needs an `action`: list, read, or search".to_string())?;
    match action {
        "list" => {
            let limit = requested_limit(&value, "limit", MAX_LIST)?;
            let rows = host.list_sessions(limit)?;
            Ok(format_list(&rows))
        }
        "read" => {
            let id = required_string(
                &value,
                "session_id",
                "action=read needs `session_id` from a list or search result",
            )?;
            let max_turns = match value.get("max_turns").and_then(serde_json::Value::as_u64) {
                Some(requested) => {
                    if requested > u64::from(MAX_READ_TURNS) {
                        return Err(format!(
                            "max_turns {requested} exceeds the session_query cap of {MAX_READ_TURNS} turns"
                        ));
                    }
                    u32::try_from(requested).unwrap_or(MAX_READ_TURNS)
                }
                None => MAX_READ_TURNS,
            };
            let messages = host.read_session(id, max_turns)?;
            Ok(format_read(id, &messages))
        }
        "search" => {
            let query = required_string(
                &value,
                "query",
                "action=search needs a non-empty `query` (the text to find)",
            )?;
            if query.trim().is_empty() {
                return Err(
                    "action=search needs a non-empty `query` (the text to find)".to_string()
                );
            }
            let limit = requested_limit(&value, "limit", MAX_HITS)?;
            let hits = host.search_sessions(query, limit)?;
            Ok(format_search(query, &hits))
        }
        other => Err(format!(
            "unknown session_query action `{other}`; use list, read, or search"
        )),
    }
}

fn required_string<'a>(
    value: &'a serde_json::Value,
    key: &str,
    missing: &str,
) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| missing.to_string())
}

fn requested_limit(value: &serde_json::Value, key: &str, cap: u32) -> Result<u32, String> {
    match value.get(key).and_then(serde_json::Value::as_u64) {
        Some(requested) => {
            if requested > u64::from(cap) {
                return Err(format!(
                    "{key} {requested} exceeds the session_query cap of {cap}"
                ));
            }
            Ok(u32::try_from(requested).unwrap_or(cap))
        }
        None => Ok(cap),
    }
}

/// Compact listing: one line per session, newest first, or a plain empty line.
fn format_list(rows: &[SessionRow]) -> String {
    if rows.is_empty() {
        return "no prior sessions in this project".to_string();
    }
    let mut out = format!("{} prior session(s):", rows.len());
    for row in rows {
        out.push_str(&format!(
            "\n- {} | {} | {} messages | {}",
            row.id,
            format_utc(row.updated_ms),
            row.messages,
            row.title
        ));
    }
    out
}

/// Stripped dialogue: `[role] text` blocks, compact, no metadata.
fn format_read(session_id: &str, messages: &[MessageRow]) -> String {
    let mut out = format!("session {session_id}:");
    let mut printed = 0usize;
    for message in messages {
        let text = message.text.trim();
        if text.is_empty() {
            continue;
        }
        out.push_str(&format!("\n[{}] {}", message.role, text));
        printed += 1;
    }
    if printed == 0 {
        return format!("session {session_id} has no text dialogue in its display history");
    }
    out
}

/// Compact search result: one line per hit with session, turn, role, snippet.
fn format_search(query: &str, hits: &[HitRow]) -> String {
    if hits.is_empty() {
        return format!("no matches for \"{query}\" in prior sessions");
    }
    let mut out = format!("{} match(es) for \"{query}\":", hits.len());
    for hit in hits {
        out.push_str(&format!(
            "\n- {} turn {} [{}]: {}",
            hit.session_id, hit.turn, hit.role, hit.snippet
        ));
    }
    out
}

/// Epoch milliseconds as `YYYY-MM-DD HH:MM UTC` (civil date from days since the
/// epoch, no dependency, so the WASM guest stays tiny).
pub fn format_utc(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// The `session_query` tool spec the model sees (shared by both modes).
pub fn session_query_tool_spec() -> lca_protocol::ToolSpec {
    lca_protocol::ToolSpec {
        name: "session_query".to_string(),
        description: "Query this project's prior sessions (the ones /resume lists, except the current session). Actions: `list` prior sessions newest first; `read` one session's stripped dialogue by `session_id`; `search` prior sessions' conversation text for a case-insensitive substring. Returns compact role-and-text dialogue, never raw session logs or JSON schemas."
            .to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "read", "search"],
                    "description": "Which operation: list prior sessions, read one prior session, or search across prior sessions."
                },
                "session_id": {
                    "type": "string",
                    "description": "For action=read: the session id from a list or search result."
                },
                "query": {
                    "type": "string",
                    "description": "For action=search: case-insensitive substring to find in prior sessions' conversation text."
                },
                "limit": {
                    "type": "integer",
                    "description": "Optional row cap for list (max 50) or hit cap for search (max 20)."
                },
                "max_turns": {
                    "type": "integer",
                    "description": "For action=read: how many of the most recent turns to return (max 200)."
                }
            },
            "required": ["action"]
        }),
        output_schema: None,
        exposure: lca_protocol::ToolExposure::Direct,
        namespace: None,
        annotations: None,
        extras: Default::default(),
    }
}

// ---------------------------------------------------------------------------
// Native delivery mode
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::sync::Arc;

    use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
    use lca_protocol::DispatchError;
    use lca_tools::Capabilities;

    fn role_text(role: lca_protocol::MessageRole) -> String {
        role.as_str().to_string()
    }

    struct CapHost {
        cap: Arc<Capabilities>,
    }

    impl ArchiveHost for CapHost {
        fn list_sessions(&self, limit: u32) -> Result<Vec<SessionRow>, String> {
            let rows = self.cap.session_archive_list(limit);
            if !self.cap.session_query_granted() {
                return Err(
                    "not granted: the manifest does not declare the session-query capability"
                        .to_string(),
                );
            }
            Ok(rows
                .into_iter()
                .map(|row| SessionRow {
                    id: row.id,
                    title: row.title,
                    updated_ms: row.updated_ms,
                    messages: row.messages,
                })
                .collect())
        }

        fn read_session(
            &self,
            session_id: &str,
            max_turns: u32,
        ) -> Result<Vec<MessageRow>, String> {
            self.cap
                .session_archive_read(session_id, max_turns)
                .map(|messages| {
                    messages
                        .into_iter()
                        .map(|message| MessageRow {
                            role: role_text(message.role),
                            text: message.text,
                        })
                        .collect()
                })
                .map_err(|err| err.to_string())
        }

        fn search_sessions(&self, query: &str, limit: u32) -> Result<Vec<HitRow>, String> {
            self.cap
                .session_archive_search(query, limit)
                .map(|hits| {
                    hits.into_iter()
                        .map(|hit| HitRow {
                            session_id: hit.session_id,
                            role: role_text(hit.role),
                            turn: hit.turn,
                            snippet: hit.snippet,
                        })
                        .collect()
                })
                .map_err(|err| err.to_string())
        }
    }

    /// The native handle.
    pub struct SessionQuery {
        cap: Arc<Capabilities>,
    }

    impl SessionQuery {
        /// Build from the capability engine whose manifest grants
        /// `session-query`.
        pub fn new(cap: Arc<Capabilities>) -> SessionQuery {
            SessionQuery { cap }
        }

        /// Run one call against the native capability engine.
        pub fn run(&self, arguments: &str) -> Result<String, String> {
            run_query(
                &CapHost {
                    cap: self.cap.clone(),
                },
                arguments,
            )
        }
    }

    impl ExtensionDispatch for SessionQuery {
        fn name(&self) -> &str {
            "session-query"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::Tool]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Ok(vec![session_query_tool_spec()])
        }

        fn execute_tool<'a>(
            &'a self,
            call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            let arguments = call.arguments.clone();
            let call_id = call.call_id.clone();
            let outcome = self.run(&arguments);
            Box::pin(async move {
                let (status, content) = match outcome {
                    Ok(report) => (lca_protocol::ToolResultStatus::Ok, report),
                    Err(reason) => (lca_protocol::ToolResultStatus::Error, reason),
                };
                Ok(lca_protocol::ToolResult {
                    call_id,
                    status,
                    content,
                    truncated: false,
                    exit_code: None,
                    full_output_path: None,
                    nested: Vec::new(),
                    duration_ms: None,
                    images: Vec::new(),
                    extras: Default::default(),
                })
            })
        }

        fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
            Ok(Vec::new())
        }

        fn invoke_command(
            &self,
            _name: &str,
            _argument: &str,
        ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
            Ok(vec![lca_protocol::CommandEffect::None])
        }

        fn transform_messages(
            &self,
            _messages: Vec<lca_protocol::ChatMessage>,
        ) -> DispatchFuture<
            'static,
            Result<Result<Vec<lca_protocol::ChatMessage>, String>, DispatchError>,
        > {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "session-query".to_string(),
                world: "context-transform",
            })))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::SessionQuery;

// ---------------------------------------------------------------------------
// WASM delivery mode: the `tool` world over the host session-archive import
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "tool",
        export_macro_name: "export_session_query",
        with: {
            "lca:host/log@0.7.0": generate,
            "lca:host/resources@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
            "lca:host/fs@0.7.0": generate,
            "lca:host/process@0.7.0": generate,
            "lca:host/pty@0.7.0": generate,
            "lca:host/ui-dialogs@0.7.0": generate,
            "lca:host/tools@0.7.0": generate,
            "lca:host/net@0.7.0": generate,
            "lca:host/session-archive@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
        },
    });

    use exports::lca::ext::execute::{Guest as ExecuteTrait, ToolResult as WasmResult};
    use exports::lca::ext::tool_schema::{Guest as SchemaGuest, Schema};
    use lca::ext::types::{ToolCall, ToolStatus};
    use lca::host::session_archive;
    use lca::host::types::MessageRole;

    fn role_text(role: MessageRole) -> String {
        match role {
            MessageRole::System => "system",
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::Tool => "tool",
        }
        .to_string()
    }

    fn archive_error(err: session_archive::Error) -> String {
        match err {
            session_archive::Error::NotGranted(detail) => format!("not granted: {detail}"),
            session_archive::Error::Invalid(detail) => format!("invalid: {detail}"),
            session_archive::Error::Io(detail) => format!("io: {detail}"),
        }
    }

    struct WasmHost;

    impl super::ArchiveHost for WasmHost {
        fn list_sessions(&self, limit: u32) -> Result<Vec<super::SessionRow>, String> {
            Ok(session_archive::list_sessions(limit)
                .into_iter()
                .map(|row| super::SessionRow {
                    id: row.id,
                    title: row.title,
                    updated_ms: row.updated_ms,
                    messages: row.messages,
                })
                .collect())
        }

        fn read_session(
            &self,
            session_id: &str,
            max_turns: u32,
        ) -> Result<Vec<super::MessageRow>, String> {
            session_archive::read_session(session_id, max_turns)
                .map(|messages| {
                    messages
                        .into_iter()
                        .map(|message| super::MessageRow {
                            role: role_text(message.role),
                            text: message.content,
                        })
                        .collect()
                })
                .map_err(archive_error)
        }

        fn search_sessions(&self, query: &str, limit: u32) -> Result<Vec<super::HitRow>, String> {
            session_archive::search_sessions(query, limit)
                .map(|hits| {
                    hits.into_iter()
                        .map(|hit| super::HitRow {
                            session_id: hit.session_id,
                            role: role_text(hit.role),
                            turn: hit.turn,
                            snippet: hit.snippet,
                        })
                        .collect()
                })
                .map_err(archive_error)
        }
    }

    pub struct SessionQueryWasm;

    impl SchemaGuest for SessionQueryWasm {
        fn get_schema() -> Schema {
            let spec = super::session_query_tool_spec();
            Schema {
                name: spec.name,
                description: spec.description,
                parameters: spec.parameters.to_string(),
                output_schema: None,
                extras: Vec::new(),
            }
        }
    }

    impl ExecuteTrait for SessionQueryWasm {
        fn run(call: ToolCall) -> WasmResult {
            let fail = |content: String| WasmResult {
                call_id: call.call_id.clone(),
                status: ToolStatus::Error,
                content: Some(content),
                truncated: false,
                extras: Vec::new(),
            };
            match super::run_query(&WasmHost, &call.arguments) {
                Ok(report) => WasmResult {
                    call_id: call.call_id,
                    status: ToolStatus::Ok,
                    content: Some(report),
                    truncated: false,
                    extras: Vec::new(),
                },
                Err(reason) => fail(reason),
            }
        }
    }

    export_session_query!(SessionQueryWasm);
}
