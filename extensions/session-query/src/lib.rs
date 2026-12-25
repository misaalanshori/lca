//! Cross-session query over a user-attached path scope (gh #5): one tool,
//! `session_query`, that reads session logs as ordinary files through the
//! generic `lca:host/fs` capability.
//!
//! **The grant is the user's.** The manifest declares `[capabilities.fs]` with
//! no fixed scopes, so the extension reaches nothing until the user attaches an
//! exact directory under the scope name [`SCOPE`] (`sessions`):
//!
//! ```sh
//! lca ext grant-path session-query sessions ~/.lca/sessions
//! ```
//!
//! Until then every action fails with that instruction and reads nothing. The
//! attached root is the whole scope boundary: the guest lists and reads files
//! inside it and calls no write or delete function. The host's `fs` engine
//! confines resolution to the attached root (no traversal, no symlink escape),
//! and a directory inside the agent state directory is reachable only because
//! the user attached that exact path.
//!
//! **What it parses.** Session directories are `<attached>/<project>/<id>/`
//! holding `meta.json` and `log.jsonl` (or a project directory attached
//! directly, one level up from the session folders). The guest parses the
//! JSONL itself, per `docs/session-log-format.md`, and keeps only `user` text
//! and `assistant` text content blocks - no reasoning, tool-call arguments, tool
//! results, usage or record metadata ever reaches the tool output.
//!
//! **Honest projection limits.** Because the guest reads raw files and has no
//! host session identity or store reader it does **not** replay fork ancestry
//! (a fork log holds only its own records plus a `fork-point`), compaction
//! summaries, context edits, or branch navigation; it reads each log linearly
//! in file order, stopping at the first line it cannot parse (as the store's
//! reader does). The current session cannot be identified, so if the attached
//! directory contains it, it appears as just another session. Attach a single
//! project directory to limit the view to that project.
//!
//! **Caps.** 50 list rows (80-character single-line preview), 20 search hits,
//! 32 sessions scanned for search (64 candidates for list), 128 KiB of
//! message text examined per searched session from the newest turn backwards,
//! 160-character snippets, a 512-character non-empty query, and read ceilings
//! of 200 turns, 4 KiB per message (head-and-tail) and 256 KiB per answer.
//! A log over 8 MiB is skipped by list/search and refused by read with its
//! size named; over-cap requests are refused naming the cap.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the module
//! holds the allowance.

#![deny(unsafe_code)]

/// The manifest this form ships with (single source for tests).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The fs scope name the extension calls; the user attaches one path to this
/// extension under this name.
pub const SCOPE: &str = "sessions";

/// Listing row cap.
pub const MAX_LIST: u32 = 50;
/// Search hit cap.
pub const MAX_HITS: u32 = 20;
/// Read turn cap.
pub const MAX_READ_TURNS: u32 = 200;
/// Sessions a search scans, newest first.
pub const MAX_SCAN_SESSIONS: usize = 32;
/// Session candidates a list examines, newest first.
pub const MAX_LIST_CANDIDATES: usize = 64;
/// Message-text bytes examined per session in a search, from the newest turn.
pub const MAX_SESSION_TEXT_BYTES: usize = 128 * 1024;
/// Snippet length cap in characters.
pub const MAX_SNIPPET_CHARS: usize = 160;
/// Title preview cap in characters.
pub const MAX_TITLE_CHARS: usize = 80;
/// Query length cap in characters.
pub const MAX_QUERY_CHARS: usize = 512;
/// Per-message read cap in bytes (head-and-tail).
pub const MAX_TURN_TEXT: usize = 4096;
/// Per-answer read budget in bytes, spent newest-first over whole turns.
pub const MAX_FEED_TEXT: usize = 256 * 1024;
/// Largest `log.jsonl` the guest will read into memory.
pub const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

/// The grants this form's manifest declares: `fs`, with no fixed scopes. Ad
/// hoc path grants come from the user's grant store at call time.
#[cfg(not(target_arch = "wasm32"))]
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        fs_declared: true,
        ..Default::default()
    }
}

/// The tiny filesystem view the session logic needs: list, stat, and read
/// inside the attached scope. One trait so native and WASM delivery modes run
/// the exact same discovery, parsing, caps and formatting.
pub trait FsView {
    /// Directory entry names under `path` (relative to [`SCOPE`]).
    fn list_entries(&self, path: &str) -> Result<Vec<String>, FsFailure>;
    /// Whether `path` is a directory and its byte length.
    fn stat(&self, path: &str) -> Result<FileInfo, FsFailure>;
    /// File bytes at `path`.
    fn read(&self, path: &str) -> Result<Vec<u8>, FsFailure>;
}

/// What `stat` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileInfo {
    /// Whether the path is a directory.
    pub is_dir: bool,
    /// Length in bytes (0 for a directory where the host reports 0).
    pub len: u64,
}

/// The three failures the session logic distinguishes: a refusal (no grant,
/// wrong mode, escape, or undeclared fs), a missing path, or anything else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsFailure {
    /// Permission/grant refusal; mapped to the attach instruction.
    Refused(String),
    /// The path does not exist.
    Missing(String),
    /// Any other filesystem error (io, invalid argument).
    Other(String),
}

/// The instruction shown when the scope is not attached (or otherwise refused):
/// names the exact command and scope, and reads nothing.
#[must_use]
pub fn attach_hint() -> String {
    format!(
        "session_query has no attached path grant for fs scope `{SCOPE}`: run \
         `lca ext grant-path session-query {SCOPE} <sessions-dir>` (read-only by \
         default; add --read-write to allow writes), then retry. Attach the \
         directory holding your session folders (for example ~/.lca/sessions)."
    )
}

fn failure(err: FsFailure) -> String {
    match err {
        FsFailure::Refused(_) => attach_hint(),
        FsFailure::Missing(detail) => format!("session_query: {detail}"),
        FsFailure::Other(detail) => format!("session_query: {detail}"),
    }
}

/// One parsed message, role + text only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRow {
    /// `user` or `assistant`.
    pub role: &'static str,
    /// Text only (reasoning/tool blocks excluded).
    pub text: String,
}

/// One session discovered under the attached scope.
#[derive(Debug, Clone)]
struct SessionRef {
    id: String,
    dir: String,
}

/// One listed session row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    /// Session id (its directory name).
    pub id: String,
    /// Bounded single-line title/first-prompt preview.
    pub title: String,
    /// Last activity, epoch milliseconds.
    pub updated_ms: u64,
    /// User + assistant message count.
    pub messages: u32,
}

/// One search hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitRow {
    /// Session id.
    pub session_id: String,
    /// Matching message role.
    pub role: &'static str,
    /// 1-based turn number within the session.
    pub turn: u32,
    /// Bounded preview around the match.
    pub snippet: String,
}

/// Parse and run one `session_query` call, returning the compact tool text.
pub fn run_query(fs: &dyn FsView, arguments: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(arguments).map_err(|err| format!("arguments are not JSON: {err}"))?;
    let action = value
        .get("action")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "session_query needs an `action`: list, read, or search".to_string())?;
    match action {
        "list" => {
            let limit = requested_limit(&value, "limit", MAX_LIST)?;
            let rows = list_sessions(fs, limit)?;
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
            let messages = read_session(fs, id, max_turns)?;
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
            let chars = query.chars().count();
            if chars > MAX_QUERY_CHARS {
                return Err(format!(
                    "query is {chars} characters; the cap is {MAX_QUERY_CHARS}"
                ));
            }
            let limit = requested_limit(&value, "limit", MAX_HITS)?;
            let hits = search_sessions(fs, query, limit)?;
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

/// Same rule as `lca_session::valid_session_id`: letters, numbers, `.`, `_`,
/// `-`, starting and ending alphanumeric.
fn valid_session_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let edge = |byte: &u8| byte.is_ascii_alphanumeric();
    edge(&bytes[0])
        && edge(&bytes[bytes.len() - 1])
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Find session directories under the attached scope, newest-first by id.
fn discover(fs: &dyn FsView) -> Result<Vec<SessionRef>, String> {
    let root = fs.list_entries(".").map_err(failure)?;
    let mut found = Vec::new();
    for entry in root {
        let first = entry.clone();
        if has_log(fs, &first)? {
            found.push(SessionRef {
                id: leaf(&first),
                dir: first,
            });
            continue;
        }
        let children = match fs.list_entries(&first) {
            Ok(children) => children,
            Err(FsFailure::Refused(_)) => return Err(attach_hint()),
            Err(_) => continue,
        };
        for child in children {
            let path = format!("{first}/{child}");
            if has_log(fs, &path)? {
                found.push(SessionRef {
                    id: leaf(&path),
                    dir: path,
                });
            }
        }
    }
    found.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(found)
}

fn leaf(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

fn has_log(fs: &dyn FsView, dir: &str) -> Result<bool, String> {
    let log = format!("{dir}/log.jsonl");
    match fs.stat(&log) {
        Ok(info) => Ok(!info.is_dir),
        Err(FsFailure::Refused(_)) => Err(attach_hint()),
        Err(FsFailure::Missing(_)) | Err(FsFailure::Other(_)) => Ok(false),
    }
}

enum LoadError {
    TooLarge(u64),
    Missing,
    Other(String),
    Refused,
}

struct SessionData {
    id: String,
    title: String,
    updated_ms: u64,
    messages: u32,
    turns: Vec<Vec<MessageRow>>,
}

struct MetaInfo {
    title: Option<String>,
    created_ms: u64,
}

fn load_meta(fs: &dyn FsView, dir: &str) -> Result<Option<MetaInfo>, LoadError> {
    let path = format!("{dir}/meta.json");
    let bytes = match fs.read(&path) {
        Ok(bytes) => bytes,
        Err(FsFailure::Missing(_)) => return Ok(None),
        Err(FsFailure::Refused(_)) => return Err(LoadError::Refused),
        Err(FsFailure::Other(detail)) => return Err(LoadError::Other(detail)),
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Ok(None);
    };
    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let created_ms = value
        .get("created_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    Ok(Some(MetaInfo { title, created_ms }))
}

fn load_session(fs: &dyn FsView, sref: &SessionRef) -> Result<SessionData, LoadError> {
    let meta = load_meta(fs, &sref.dir)?;
    let log_path = format!("{}/log.jsonl", sref.dir);
    let info = match fs.stat(&log_path) {
        Ok(info) => info,
        Err(FsFailure::Missing(_)) => return Err(LoadError::Missing),
        Err(FsFailure::Refused(_)) => return Err(LoadError::Refused),
        Err(FsFailure::Other(detail)) => return Err(LoadError::Other(detail)),
    };
    if info.len > MAX_LOG_BYTES {
        return Err(LoadError::TooLarge(info.len));
    }
    let bytes = match fs.read(&log_path) {
        Ok(bytes) => bytes,
        Err(FsFailure::Missing(_)) => return Err(LoadError::Missing),
        Err(FsFailure::Refused(_)) => return Err(LoadError::Refused),
        Err(FsFailure::Other(detail)) => return Err(LoadError::Other(detail)),
    };
    let text = String::from_utf8_lossy(&bytes);
    let parsed = parse_log(&text);
    let title = match meta.as_ref().and_then(|m| m.title.as_deref()) {
        Some(title) if !title.trim().is_empty() && title != lca_session_default_title() => {
            title.to_string()
        }
        _ => parsed
            .first_user
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| sref.id.clone()),
    };
    let created_ms = meta.as_ref().map(|m| m.created_ms).unwrap_or(0);
    Ok(SessionData {
        id: sref.id.clone(),
        title: single_line(&title, MAX_TITLE_CHARS),
        updated_ms: if parsed.updated_ms > 0 {
            parsed.updated_ms
        } else {
            created_ms
        },
        messages: parsed.messages,
        turns: parsed.turns,
    })
}

/// The default title a fresh session carries (`docs/session-log-format.md`:
/// shown as the first prompt while a session still has it).
fn lca_session_default_title() -> &'static str {
    "session"
}

struct ParsedLog {
    turns: Vec<Vec<MessageRow>>,
    messages: u32,
    updated_ms: u64,
    first_user: Option<String>,
}

/// Parse the session JSONL in the guest: only `user` text and `assistant` text
/// content blocks, linear log order, stopping at the first unparseable line.
fn parse_log(text: &str) -> ParsedLog {
    let mut turns: Vec<Vec<MessageRow>> = Vec::new();
    let mut messages = 0u32;
    let mut updated_ms = 0u64;
    let mut first_user: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            break;
        };
        if let Some(version) = value.get("v").and_then(serde_json::Value::as_u64)
            && version > 1
        {
            continue;
        }
        let kind = value
            .get("t")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if matches!(kind, "user" | "assistant" | "tool-call" | "tool-result")
            && let Some(ts) = value.get("ts").and_then(serde_json::Value::as_u64)
        {
            updated_ms = updated_ms.max(ts);
        }
        match kind {
            "user" => {
                let Some(content) = value.get("content").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                if first_user.is_none() {
                    first_user = Some(content.to_string());
                }
                messages = messages.saturating_add(1);
                turns.push(vec![MessageRow {
                    role: "user",
                    text: content.to_string(),
                }]);
            }
            "assistant" => {
                let text = assistant_text(&value);
                messages = messages.saturating_add(1);
                if text.trim().is_empty() {
                    continue;
                }
                if turns.is_empty() || turns.last().is_some_and(Vec::is_empty) {
                    turns.push(Vec::new());
                }
                if let Some(turn) = turns.last_mut() {
                    turn.push(MessageRow {
                        role: "assistant",
                        text,
                    });
                }
            }
            _ => {}
        }
    }
    ParsedLog {
        turns,
        messages,
        updated_ms,
        first_user,
    }
}

/// Concatenate only `text` content blocks; reasoning, tool calls and images
/// are skipped by type.
fn assistant_text(record: &serde_json::Value) -> String {
    let mut parts = Vec::new();
    if let Some(blocks) = record.get("content").and_then(serde_json::Value::as_array) {
        for block in blocks {
            if block.get("type").and_then(serde_json::Value::as_str) == Some("text")
                && let Some(text) = block.get("text").and_then(serde_json::Value::as_str)
            {
                parts.push(text);
            }
        }
    }
    parts.join("\n")
}

fn list_sessions(fs: &dyn FsView, limit: u32) -> Result<Vec<SessionRow>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let refs = discover(fs)?;
    let mut rows = Vec::new();
    for sref in refs.into_iter().take(MAX_LIST_CANDIDATES) {
        if rows.len() >= limit as usize {
            break;
        }
        let session = match load_session(fs, &sref) {
            Ok(session) => session,
            Err(LoadError::Refused) => return Err(attach_hint()),
            Err(LoadError::TooLarge(_)) | Err(LoadError::Missing) | Err(LoadError::Other(_)) => {
                continue;
            }
        };
        if session.messages == 0 {
            continue;
        }
        rows.push(SessionRow {
            id: session.id,
            title: session.title,
            updated_ms: session.updated_ms,
            messages: session.messages,
        });
    }
    Ok(rows)
}

fn read_session(
    fs: &dyn FsView,
    session_id: &str,
    max_turns: u32,
) -> Result<Vec<MessageRow>, String> {
    if !valid_session_id(session_id) {
        return Err(format!(
            "invalid session id `{session_id}`: use letters, numbers, `.`, `_`, `-`"
        ));
    }
    let refs = discover(fs)?;
    let sref = refs
        .iter()
        .find(|sref| sref.id == session_id)
        .ok_or_else(|| format!("unknown session `{session_id}` in the attached sessions scope"))?;
    let session = match load_session(fs, sref) {
        Ok(session) => session,
        Err(LoadError::Refused) => return Err(attach_hint()),
        Err(LoadError::TooLarge(bytes)) => {
            return Err(format!(
                "session `{session_id}` log is {bytes} bytes; the cap is {MAX_LOG_BYTES} bytes"
            ));
        }
        Err(LoadError::Missing) => {
            return Err(format!(
                "session `{session_id}` has no readable log.jsonl in the attached scope"
            ));
        }
        Err(LoadError::Other(detail)) => {
            return Err(format!("cannot read session `{session_id}`: {detail}"));
        }
    };
    if max_turns == 0 {
        return Ok(Vec::new());
    }
    let turns = &session.turns;
    let keep_from = turns.len().saturating_sub(max_turns as usize);
    let clamped: Vec<Vec<MessageRow>> = turns[keep_from..]
        .iter()
        .map(|turn| {
            turn.iter()
                .map(|message| MessageRow {
                    role: message.role,
                    text: clamp_turn_text(&message.text, MAX_TURN_TEXT),
                })
                .collect()
        })
        .collect();
    Ok(bound_turn_feed(clamped))
}

fn search_sessions(fs: &dyn FsView, query: &str, limit: u32) -> Result<Vec<HitRow>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let needle: Vec<char> = query.to_lowercase().chars().collect();
    if needle.is_empty() {
        return Ok(Vec::new());
    }
    let refs = discover(fs)?;
    let mut hits = Vec::new();
    for (scanned, sref) in refs.into_iter().enumerate() {
        if hits.len() >= limit as usize || scanned >= MAX_SCAN_SESSIONS {
            break;
        }
        let session = match load_session(fs, &sref) {
            Ok(session) => session,
            Err(LoadError::Refused) => return Err(attach_hint()),
            Err(LoadError::TooLarge(_)) | Err(LoadError::Missing) | Err(LoadError::Other(_)) => {
                continue;
            }
        };
        let mut budget = MAX_SESSION_TEXT_BYTES;
        'turns: for (index, turn) in session.turns.iter().enumerate().rev() {
            for message in turn.iter().rev() {
                if budget == 0 || hits.len() >= limit as usize {
                    break 'turns;
                }
                let mut take = message.text.len().min(budget);
                while take > 0 && !message.text.is_char_boundary(take) {
                    take -= 1;
                }
                budget -= take;
                let window = &message.text[..take];
                if let Some(at) = find_ci(window, &needle) {
                    hits.push(HitRow {
                        session_id: session.id.clone(),
                        role: message.role,
                        turn: u32::try_from(index + 1).unwrap_or(u32::MAX),
                        snippet: snippet_around(window, at),
                    });
                }
            }
        }
    }
    Ok(hits)
}

// --- formatting ------------------------------------------------------------

fn format_list(rows: &[SessionRow]) -> String {
    if rows.is_empty() {
        return "no prior sessions in the attached sessions scope".to_string();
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

/// Epoch milliseconds as `YYYY-MM-DD HH:MM UTC`, no dependency.
#[must_use]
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

/// Collapse control/whitespace to spaces and cut to `cap` characters with an
/// ellipsis that counts toward the cap.
fn single_line(text: &str, cap: usize) -> String {
    let mut collapsed = String::new();
    let mut last_space = false;
    for ch in text.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !last_space && !collapsed.is_empty() {
                collapsed.push(' ');
                last_space = true;
            }
        } else {
            collapsed.push(ch);
            last_space = false;
        }
    }
    let trimmed = collapsed.trim_end();
    if trimmed.chars().count() <= cap {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(cap.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Cut one message's text head-and-tail to `limit` bytes, keeping both ends
/// and never splitting a character (same rule as the host's turn feed).
fn clamp_turn_text(text: &str, limit: usize) -> String {
    const MARKER: &str = "\n[... truncated]\n";
    if text.len() <= limit {
        return text.to_string();
    }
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

/// Spend the read byte budget from the newest end and keep whole turns,
/// flattening in conversation order.
fn bound_turn_feed(mut turns: Vec<Vec<MessageRow>>) -> Vec<MessageRow> {
    let mut kept: Vec<Vec<MessageRow>> = Vec::new();
    let mut total = 0usize;
    for mut turn in turns.drain(..).rev() {
        let size: usize = turn.iter().map(|message| message.text.len()).sum();
        if total + size > MAX_FEED_TEXT {
            if kept.is_empty() {
                let mut partial: Vec<MessageRow> = Vec::new();
                let mut part = 0usize;
                for message in turn.drain(..).rev() {
                    if !partial.is_empty() && part + message.text.len() > MAX_FEED_TEXT {
                        break;
                    }
                    part += message.text.len();
                    partial.push(message);
                }
                partial.reverse();
                kept.push(partial);
            }
            break;
        }
        total += size;
        kept.push(turn);
    }
    kept.reverse();
    kept.into_iter().flatten().collect()
}

fn find_ci(hay: &str, needle: &[char]) -> Option<usize> {
    let &first = needle.first()?;
    for (at, ch) in hay.char_indices() {
        if !ch.to_lowercase().next().is_some_and(|lower| lower == first) {
            continue;
        }
        let mut expanded = hay[at..].chars().flat_map(char::to_lowercase);
        if needle.iter().all(|want| expanded.next() == Some(*want)) {
            return Some(at);
        }
    }
    None
}

fn snippet_around(hay: &str, at: usize) -> String {
    let chars: Vec<char> = hay.chars().collect();
    let match_char = hay[..at].chars().count();
    let total = chars.len();
    let inner = MAX_SNIPPET_CHARS.saturating_sub(2);
    let before = 40usize.min(match_char);
    let start = match_char - before;
    let end = (start + inner).min(total);
    let prefix = start > 0;
    let suffix = end < total;
    let raw: String = chars[start..end].iter().collect();
    let collapsed = single_line(&raw, MAX_SNIPPET_CHARS);
    let mut out = String::new();
    if prefix {
        out.push('…');
    }
    let room = MAX_SNIPPET_CHARS.saturating_sub(usize::from(prefix) + usize::from(suffix));
    out.extend(collapsed.chars().take(room));
    if suffix {
        out.push('…');
    }
    out
}

/// The `session_query` tool spec the model sees (shared by both modes).
pub fn session_query_tool_spec() -> lca_protocol::ToolSpec {
    lca_protocol::ToolSpec {
        name: "session_query".to_string(),
        description: format!(
            "Query prior session logs read through the user-attached fs scope `{SCOPE}`. \
             Actions: `list` prior sessions newest first; `read` one session's stripped \
             dialogue by `session_id`; `search` prior sessions' conversation text for a \
             case-insensitive substring. Parses the session JSONL in the guest and returns \
             compact role-and-text dialogue, never raw logs, reasoning, tool schema or \
             usage metadata. Requires the user to attach one sessions directory to this \
             extension; without it every action refuses and names the attach command. \
             Caps: {MAX_LIST} rows, {MAX_HITS} hits, {MAX_READ_TURNS} turns per read, \
             {MAX_QUERY_CHARS}-character query."
        ),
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
    use lca_protocol::{CapabilityError, DispatchError};
    use lca_tools::Capabilities;

    fn cap_failure(err: CapabilityError) -> FsFailure {
        match err {
            CapabilityError::NotGranted(detail) | CapabilityError::Permission(detail) => {
                FsFailure::Refused(detail)
            }
            CapabilityError::NotFound(detail) => FsFailure::Missing(detail),
            other => FsFailure::Other(other.to_string()),
        }
    }

    struct CapHost {
        cap: Arc<Capabilities>,
    }

    impl FsView for CapHost {
        fn list_entries(&self, path: &str) -> Result<Vec<String>, FsFailure> {
            self.cap.fs_list(SCOPE, path).map_err(cap_failure)
        }

        fn stat(&self, path: &str) -> Result<FileInfo, FsFailure> {
            self.cap
                .fs_stat(SCOPE, path)
                .map(|(is_dir, len)| FileInfo { is_dir, len })
                .map_err(cap_failure)
        }

        fn read(&self, path: &str) -> Result<Vec<u8>, FsFailure> {
            self.cap.fs_read(SCOPE, path).map_err(cap_failure)
        }
    }

    /// The native handle.
    pub struct SessionQuery {
        cap: Arc<Capabilities>,
    }

    impl SessionQuery {
        /// Build from the capability engine whose grants carry `fs` (empty
        /// fixed scopes plus whatever path the user attached for this project).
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
// WASM delivery mode: the `tool` world over the host's fs path scope
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "tool",
        export_macro_name: "export_session_query",
        with: {
            "lca:host/session-turns@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
            "lca:host/log@0.7.0": generate,
            "lca:host/resources@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
            "lca:host/fs@0.7.0": generate,
            "lca:host/process@0.7.0": generate,
            "lca:host/pty@0.7.0": generate,
            "lca:host/ui-dialogs@0.7.0": generate,
            "lca:host/tools@0.7.0": generate,
            "lca:host/net@0.7.0": generate,
            "lca:host/trust@0.7.0": generate,
    },
    });

    use exports::lca::ext::execute::{Guest as ExecuteTrait, ToolResult as WasmResult};
    use exports::lca::ext::tool_schema::{Guest as SchemaGuest, Schema};
    use lca::ext::types::{ToolCall, ToolStatus};
    use lca::host::fs;

    fn fs_failure(err: fs::Error) -> super::FsFailure {
        use fs::Error as E;
        match err {
            E::NotGranted(detail) | E::Permission(detail) => super::FsFailure::Refused(detail),
            E::NotFound(detail) => super::FsFailure::Missing(detail),
            E::Io(detail) | E::Invalid(detail) => super::FsFailure::Other(detail),
        }
    }

    struct WasmFs;

    impl super::FsView for WasmFs {
        fn list_entries(&self, path: &str) -> Result<Vec<String>, super::FsFailure> {
            fs::list_entries(super::SCOPE, path).map_err(fs_failure)
        }

        fn stat(&self, path: &str) -> Result<super::FileInfo, super::FsFailure> {
            fs::stat(super::SCOPE, path)
                .map(|info| super::FileInfo {
                    is_dir: info.is_dir,
                    len: info.len,
                })
                .map_err(fs_failure)
        }

        fn read(&self, path: &str) -> Result<Vec<u8>, super::FsFailure> {
            fs::read(super::SCOPE, path).map_err(fs_failure)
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
                images: Vec::new(),
                extras: Vec::new(),
            };
            match super::run_query(&WasmFs, &call.arguments) {
                Ok(report) => WasmResult {
                    call_id: call.call_id,
                    status: ToolStatus::Ok,
                    content: Some(report),
                    truncated: false,
                    images: Vec::new(),
                    extras: Vec::new(),
                },
                Err(reason) => fail(reason),
            }
        }
    }

    export_session_query!(SessionQueryWasm);
}
