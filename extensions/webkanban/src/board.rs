//! The workspace board (`gh #364`): one human-readable JSON file at
//! [`.lca/kanban/board.json`](BOARD_PATH), shared by the `kanban` tool and the
//! web API.
//!
//! Both mutation paths re-read the file immediately before applying one action
//! and write the whole document in one host `fs.write` call. The host's `fs`
//! capability has no cross-instance lock, so two mutations that overlap across
//! the tool world and the serve-http world can still lose one update; the
//! window is one read-modify-write and every call sees the latest committed
//! document.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Workspace-relative path of the board this extension owns.
pub const BOARD_PATH: &str = ".lca/kanban/board.json";

/// The columns a new board starts with.
pub const DEFAULT_COLUMNS: &[&str] = &["todo", "in_progress", "done"];

/// The board schema version written by this extension.
pub const BOARD_VERSION: u32 = 1;

/// How often the web page polls `GET api/board` (milliseconds).
///
/// The serve-http world answers one request with one response, so SSE and
/// WebSocket streams are not expressible; polling is the honest transport.
pub const POLL_INTERVAL_MS: u32 = 2000;

/// Current wall-clock time in Unix seconds, or `0` when the clock is
/// unavailable. A missing clock never prevents a board mutation.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

/// The narrow filesystem surface both delivery modes provide through the
/// host's `fs` capability. Paths are relative to the `workspace` scope.
pub trait KanbanFs {
    /// Read one workspace file; `Ok(None)` means the file does not exist.
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String>;
    /// Replace or create one workspace file, including its parent directory.
    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String>;
}

/// Card priority. Serialized lowercase in the board file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    /// Low priority.
    Low,
    /// Medium priority: the default for a new card.
    Medium,
    /// High priority.
    High,
    /// Urgent priority.
    Urgent,
}

impl Priority {
    /// Parse a user-supplied priority name, case-insensitively.
    pub fn parse(text: &str) -> Result<Priority, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "low" => Ok(Priority::Low),
            "medium" => Ok(Priority::Medium),
            "high" => Ok(Priority::High),
            "urgent" => Ok(Priority::Urgent),
            other => Err(format!(
                "unknown priority `{other}`; expected one of low, medium, high, urgent"
            )),
        }
    }

    /// The lowercase name written to JSON and shown in the compact table.
    pub fn as_str(self) -> &'static str {
        match self {
            Priority::Low => "low",
            Priority::Medium => "medium",
            Priority::High => "high",
            Priority::Urgent => "urgent",
        }
    }
}

/// One card on the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Stable id such as `TASK-1`.
    pub id: String,
    /// Short title shown on the card and in the compact table.
    pub title: String,
    /// Markdown body shown in the card detail view.
    #[serde(default)]
    pub description: String,
    /// Column this card belongs to.
    pub column: String,
    /// Priority badge.
    pub priority: Priority,
    /// Tags shown as chips on the card.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Creation time, Unix seconds.
    #[serde(default)]
    pub created_at: u64,
    /// Last mutation time, Unix seconds.
    #[serde(default)]
    pub updated_at: u64,
}

/// The whole persistent board document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    /// Schema version; a future version is refused rather than overwritten.
    pub version: u32,
    /// Display order of the columns.
    pub columns: Vec<String>,
    /// Cards in board order.
    pub items: Vec<Item>,
    /// Next numeric id suffix; kept monotonic across deletions.
    #[serde(default)]
    pub next_id: u64,
}

impl Board {
    /// A fresh empty board with the default columns.
    pub fn empty() -> Board {
        Board {
            version: BOARD_VERSION,
            columns: DEFAULT_COLUMNS
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
            items: Vec::new(),
            next_id: 1,
        }
    }

    /// Ensure a named column exists, appending custom columns at the end.
    fn ensure_column(&mut self, column: &str) {
        if !self.columns.iter().any(|existing| existing == column) {
            self.columns.push(column.to_string());
        }
    }
}

/// The raw arguments accepted by both the `kanban` tool and `POST api/board`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KanbanAction {
    /// One of `create`, `update`, `move`, `delete`, `list`, `search`.
    pub action: String,
    /// Target card id for update/move/delete.
    pub item_id: Option<String>,
    /// Card title for create/update.
    pub title: Option<String>,
    /// Markdown description for create/update.
    pub description: Option<String>,
    /// Column name for create/update/move.
    pub column: Option<String>,
    /// Priority name for create/update.
    pub priority: Option<String>,
    /// Tags for create/update.
    pub tags: Option<Vec<String>>,
    /// Search text for `search`.
    pub query: Option<String>,
}

fn opt_string(value: &serde_json::Value, name: &str) -> Result<Option<String>, String> {
    match value.get(name) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("`{name}` must be a string")),
    }
}

/// Parse the shared tool/API argument object.
pub fn parse_kanban_args(json: &str) -> Result<KanbanAction, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| format!("arguments are not JSON: {err}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "the kanban arguments must be a JSON object".to_string())?;
    let action = object
        .get("action")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            "the kanban tool needs an `action` string: create, update, move, delete, list, or search"
                .to_string()
        })?
        .trim()
        .to_ascii_lowercase();
    if !matches!(
        action.as_str(),
        "create" | "update" | "move" | "delete" | "list" | "search"
    ) {
        return Err(format!(
            "unknown kanban action `{action}`; expected one of create, update, move, delete, list, search"
        ));
    }
    let tags = match object.get("tags") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Array(entries)) => {
            let mut out = Vec::with_capacity(entries.len());
            for entry in entries {
                let Some(text) = entry.as_str() else {
                    return Err("`tags` must be an array of strings".to_string());
                };
                out.push(text.to_string());
            }
            Some(out)
        }
        Some(_) => return Err("`tags` must be an array of strings".to_string()),
    };
    Ok(KanbanAction {
        action,
        item_id: opt_string(&value, "item_id")?,
        title: opt_string(&value, "title")?,
        description: opt_string(&value, "description")?,
        column: opt_string(&value, "column")?,
        priority: opt_string(&value, "priority")?,
        tags,
        query: opt_string(&value, "query")?,
    })
}

fn clean_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let text = tag.trim();
        if !text.is_empty() && !out.iter().any(|existing| existing == text) {
            out.push(text.to_string());
        }
    }
    out
}

fn clean_title(title: &str) -> Result<String, String> {
    let text = title.trim();
    if text.is_empty() {
        return Err("a kanban card needs a non-empty `title`".to_string());
    }
    Ok(text.to_string())
}

fn clean_column(column: &str) -> Result<String, String> {
    let text = column.trim();
    if text.is_empty() {
        return Err("a kanban column name must not be empty".to_string());
    }
    Ok(text.to_string())
}

/// Refuse a board path that leaves the workspace.
///
/// The host's scope resolution refuses these too, but checking before any
/// `fs` call gives the caller the rule in the extension's own words and keeps a
/// poisoned path from costing a denied call.
pub fn validate_board_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("a kanban board path is required".to_string());
    }
    if path.contains('\0') {
        return Err(format!(
            "kanban board path `{path}` contains a NUL byte; refused"
        ));
    }
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if path.starts_with('/') || path.starts_with('\\') || drive {
        return Err(format!(
            "kanban board path `{path}` is absolute; refused - the board must stay inside the workspace"
        ));
    }
    if path.split(['/', '\\']).any(|segment| segment == "..") {
        return Err(format!(
            "kanban board path `{path}` contains `..`; refused - the board must stay inside the workspace"
        ));
    }
    Ok(())
}

fn parse_task_number(id: &str) -> Option<u64> {
    id.strip_prefix("TASK-")
        .and_then(|digits| digits.parse().ok())
}

/// Load and validate the board at `path`.
///
/// A missing file is an empty board; an unreadable or corrupt file is a named
/// refusal, never an empty board that a later write would overwrite.
pub fn load_board_at(fs: &dyn KanbanFs, path: &str) -> Result<Board, String> {
    validate_board_path(path)?;
    let bytes = fs
        .read(path)
        .map_err(|err| format!("cannot read the kanban board at `{path}`: {err}"))?;
    let Some(bytes) = bytes else {
        return Ok(Board::empty());
    };
    let text = std::str::from_utf8(&bytes).map_err(|err| {
        format!(
            "the kanban board at `{path}` is corrupt (not UTF-8: {err}); refusing to overwrite it - repair or remove the file"
        )
    })?;
    let mut board: Board = serde_json::from_str(text).map_err(|err| {
        format!(
            "the kanban board at `{path}` is corrupt: {err}; refusing to overwrite it - repair or remove the file"
        )
    })?;
    if board.version != BOARD_VERSION {
        return Err(format!(
            "the kanban board at `{path}` is version {}; this extension reads version {BOARD_VERSION}; refusing to overwrite it",
            board.version
        ));
    }
    if board.columns.is_empty() {
        board.columns = DEFAULT_COLUMNS
            .iter()
            .map(|name| (*name).to_string())
            .collect();
    }
    let highest = board
        .items
        .iter()
        .filter_map(|item| parse_task_number(&item.id))
        .max()
        .unwrap_or(0);
    if board.next_id <= highest {
        board.next_id = highest + 1;
    }
    Ok(board)
}

/// Serialize the board as human-readable JSON with a trailing newline.
pub fn board_to_json(board: &Board) -> Result<String, String> {
    let mut text = serde_json::to_string_pretty(board)
        .map_err(|err| format!("cannot serialize the kanban board: {err}"))?;
    text.push('\n');
    Ok(text)
}

/// Validate the path and write the board in one host `fs.write` call.
///
/// `shortcut: no cross-world lock, overlapping mutations from the tool and web
/// worlds can lose one update; upgrade if the host grows a file lock or rename.`
pub fn save_board_at(fs: &dyn KanbanFs, path: &str, board: &Board) -> Result<(), String> {
    validate_board_path(path)?;
    let text = board_to_json(board)?;
    fs.write(path, text.as_bytes())
        .map_err(|err| format!("cannot write the kanban board at `{path}`: {err}"))
}

fn one_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ").replace('|', "\\|")
}

fn render_table(items: &[&Item]) -> String {
    if items.is_empty() {
        return "no items".to_string();
    }
    let mut out = String::from("id | title | column | priority\n");
    for item in items {
        out.push_str(&format!(
            "{} | {} | {} | {}\n",
            item.id,
            one_line(&item.title),
            item.column,
            item.priority.as_str()
        ));
    }
    out.pop();
    out
}

fn find_index(board: &Board, item_id: &str) -> Result<usize, String> {
    board
        .items
        .iter()
        .position(|item| item.id == item_id)
        .ok_or_else(|| {
            format!("unknown kanban item id `{item_id}`; use action `list` to see the current ids")
        })
}

fn require<'a>(value: &'a Option<String>, name: &str, action: &str) -> Result<&'a str, String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("action `{action}` needs a non-empty `{name}`"))
}

fn apply_action(board: &mut Board, action: &KanbanAction, now: u64) -> Result<String, String> {
    match action.action.as_str() {
        "create" => {
            let title = clean_title(require(&action.title, "title", "create")?)?;
            let column = clean_column(
                action
                    .column
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .unwrap_or("todo"),
            )?;
            let priority = match action.priority.as_deref() {
                Some(text) => Priority::parse(text)?,
                None => Priority::Medium,
            };
            let id = format!("TASK-{}", board.next_id);
            board.next_id += 1;
            board.ensure_column(&column);
            board.items.push(Item {
                id: id.clone(),
                title,
                description: action.description.clone().unwrap_or_default(),
                column,
                priority,
                tags: action.tags.as_deref().map(clean_tags).unwrap_or_default(),
                created_at: now,
                updated_at: now,
            });
            Ok(id)
        }
        "update" => {
            let item_id = require(&action.item_id, "item_id", "update")?;
            let index = find_index(board, item_id)?;
            if action.title.is_none()
                && action.description.is_none()
                && action.column.is_none()
                && action.priority.is_none()
                && action.tags.is_none()
            {
                return Err(
                    "action `update` needs at least one of title, description, column, priority, or tags"
                        .to_string(),
                );
            }
            let mut next_title = None;
            if let Some(title) = &action.title {
                next_title = Some(clean_title(title)?);
            }
            let mut next_column = None;
            if let Some(column) = &action.column {
                next_column = Some(clean_column(column)?);
            }
            let mut next_priority = None;
            if let Some(priority) = &action.priority {
                next_priority = Some(Priority::parse(priority)?);
            }
            let mut next_tags = None;
            if let Some(tags) = &action.tags {
                next_tags = Some(clean_tags(tags));
            }
            if let Some(column) = &next_column {
                board.ensure_column(column);
            }
            let item = &mut board.items[index];
            if let Some(title) = next_title {
                item.title = title;
            }
            if let Some(description) = &action.description {
                item.description = description.clone();
            }
            if let Some(column) = next_column {
                item.column = column;
            }
            if let Some(priority) = next_priority {
                item.priority = priority;
            }
            if let Some(tags) = next_tags {
                item.tags = tags;
            }
            item.updated_at = now;
            Ok(format!("updated {item_id}"))
        }
        "move" => {
            let item_id = require(&action.item_id, "item_id", "move")?;
            let column = clean_column(require(&action.column, "column", "move")?)?;
            let index = find_index(board, item_id)?;
            board.ensure_column(&column);
            let item = &mut board.items[index];
            item.column = column;
            item.updated_at = now;
            Ok(format!("moved {item_id} to {}", board.items[index].column))
        }
        "delete" => {
            let item_id = require(&action.item_id, "item_id", "delete")?;
            let index = find_index(board, item_id)?;
            board.items.remove(index);
            Ok(format!("deleted {item_id}"))
        }
        other => Err(format!("`{other}` is not a mutating kanban action")),
    }
}

/// Run one tool/API action against the workspace board.
///
/// `list` and `search` never write; a missing board answers an empty table.
/// Every mutation re-reads the board first, applies the action, then writes the
/// whole document before returning.
pub fn run_action(fs: &dyn KanbanFs, action: &KanbanAction, now: u64) -> Result<String, String> {
    match action.action.as_str() {
        "list" => {
            let board = load_board_at(fs, BOARD_PATH)?;
            let items: Vec<&Item> = board.items.iter().collect();
            Ok(render_table(&items))
        }
        "search" => {
            let query = require(&action.query, "query", "search")?.to_ascii_lowercase();
            let board = load_board_at(fs, BOARD_PATH)?;
            let items: Vec<&Item> = board
                .items
                .iter()
                .filter(|item| {
                    item.id.to_ascii_lowercase().contains(&query)
                        || item.title.to_ascii_lowercase().contains(&query)
                        || item.description.to_ascii_lowercase().contains(&query)
                        || item.column.to_ascii_lowercase().contains(&query)
                        || item.priority.as_str().contains(&query)
                        || item
                            .tags
                            .iter()
                            .any(|tag| tag.to_ascii_lowercase().contains(&query))
                })
                .collect();
            Ok(render_table(&items))
        }
        _ => {
            let mut board = load_board_at(fs, BOARD_PATH)?;
            let report = apply_action(&mut board, action, now)?;
            save_board_at(fs, BOARD_PATH, &board)?;
            Ok(report)
        }
    }
}

/// The `kanban` tool spec shared by native and WASM delivery.
pub fn kanban_tool_spec() -> lca_protocol::ToolSpec {
    lca_protocol::ToolSpec {
        name: "kanban".to_string(),
        description: "Manage the workspace Kanban board stored at .lca/kanban/board.json. Use one action per call: create (title, optional column/priority/description/tags; returns TASK-n), update (item_id plus fields), move (item_id, column), delete (item_id), list (compact id/title/column/priority), or search (query)."
            .to_string(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["create", "update", "move", "delete", "list", "search"],
                    "description": "The operation to perform."
                },
                "item_id": {
                    "type": "string",
                    "description": "Card id such as TASK-1; required for update, move, and delete."
                },
                "title": {
                    "type": "string",
                    "description": "Card title; required for create."
                },
                "description": {
                    "type": "string",
                    "description": "Markdown card description."
                },
                "column": {
                    "type": "string",
                    "description": "Column name; defaults to todo on create. A new name adds a custom column."
                },
                "priority": {
                    "type": "string",
                    "enum": ["low", "medium", "high", "urgent"],
                    "description": "Card priority; defaults to medium on create."
                },
                "tags": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Card tags."
                },
                "query": {
                    "type": "string",
                    "description": "Search text for the search action."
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
