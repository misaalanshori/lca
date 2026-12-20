//! Unit rows for the shared board, tool actions and HTTP handler (gh #364).
//!
//! Every row drives an in-memory `KanbanFs` so the exact persisted bytes, the
//! corrupt-board refusal and the path checks are observable without a WASM
//! runtime.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::BTreeMap;
use std::sync::Mutex;

use webkanban::board::{
    BOARD_PATH, Board, KanbanFs, board_to_json, kanban_tool_spec, load_board_at, now_unix,
    parse_kanban_args, run_action, save_board_at,
};
use webkanban::http::{API_PATH, handle_http};

#[derive(Default)]
struct MemState {
    files: BTreeMap<String, Vec<u8>>,
    reads: usize,
    writes: usize,
    read_error: Option<String>,
    write_error: Option<String>,
}

struct MemFs {
    state: Mutex<MemState>,
}

impl MemFs {
    fn new() -> MemFs {
        MemFs {
            state: Mutex::new(MemState::default()),
        }
    }

    fn seed(&self, path: &str, text: &str) {
        self.state
            .lock()
            .unwrap()
            .files
            .insert(path.to_string(), text.as_bytes().to_vec());
    }

    fn text(&self, path: &str) -> Option<String> {
        self.state
            .lock()
            .unwrap()
            .files
            .get(path)
            .map(|bytes| String::from_utf8(bytes.clone()).unwrap())
    }

    fn read_error(&self, message: &str) {
        self.state.lock().unwrap().read_error = Some(message.to_string());
    }

    fn counts(&self) -> (usize, usize) {
        let state = self.state.lock().unwrap();
        (state.reads, state.writes)
    }
}

impl KanbanFs for MemFs {
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
        let mut state = self.state.lock().unwrap();
        state.reads += 1;
        if let Some(err) = &state.read_error {
            return Err(err.clone());
        }
        Ok(state.files.get(path).cloned())
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.writes += 1;
        if let Some(err) = &state.write_error {
            return Err(err.clone());
        }
        state.files.insert(path.to_string(), bytes.to_vec());
        Ok(())
    }
}

fn action(json: serde_json::Value) -> webkanban::KanbanAction {
    parse_kanban_args(&json.to_string()).expect("arguments parse")
}

fn run(fs: &MemFs, json: serde_json::Value, now: u64) -> Result<String, String> {
    run_action(fs, &action(json), now)
}

// Verifies: gh #364 AC1 - one `kanban` tool with create/list/search/update/move/delete,
// TASK-n ids, compact list/search output, custom columns, and unknown-id refusals.
#[test]
fn the_kanban_tool_creates_lists_searches_updates_and_moves_cards() {
    let fs = MemFs::new();
    let spec = kanban_tool_spec();
    assert_eq!(spec.name, "kanban");
    assert_eq!(
        spec.parameters["properties"]["action"]["enum"],
        serde_json::json!(["create", "update", "move", "delete", "list", "search"])
    );

    let created = run(
        &fs,
        serde_json::json!({
            "action": "create",
            "title": "Write board tests",
            "description": "SECRET_VERBOSE_DESCRIPTION",
            "priority": "high",
            "tags": ["backend", "backend", " test "]
        }),
        1000,
    )
    .expect("create works");
    assert_eq!(created, "TASK-1");

    let second = run(
        &fs,
        serde_json::json!({
            "action": "create",
            "title": "Fix browser bug",
            "column": "in_progress",
            "priority": "urgent",
            "description": "only search should see this body",
            "tags": ["frontend"]
        }),
        1001,
    )
    .expect("second create works");
    assert_eq!(second, "TASK-2");

    let custom = run(
        &fs,
        serde_json::json!({
            "action": "create",
            "title": "Review copy",
            "column": "review",
            "priority": "low"
        }),
        1002,
    )
    .expect("custom column create works");
    assert_eq!(custom, "TASK-3");
    let board_now = load_board_at(&fs, BOARD_PATH).expect("board loads");
    assert_eq!(
        board_now.columns,
        vec!["todo", "in_progress", "done", "review"]
    );
    assert_eq!(board_now.items[0].tags, vec!["backend", "test"]);

    let list = run(&fs, serde_json::json!({"action": "list"}), 1003).expect("list works");
    assert!(list.contains("id | title | column | priority"), "{list}");
    assert!(
        list.contains("TASK-1 | Write board tests | todo | high"),
        "{list}"
    );
    assert!(
        list.contains("TASK-2 | Fix browser bug | in_progress | urgent"),
        "{list}"
    );
    assert!(
        list.contains("TASK-3 | Review copy | review | low"),
        "{list}"
    );
    assert!(
        !list.contains("SECRET_VERBOSE_DESCRIPTION"),
        "list stays compact and omits descriptions: {list}"
    );

    let by_query = run(
        &fs,
        serde_json::json!({"action": "search", "query": "BUG"}),
        1004,
    )
    .expect("search works");
    assert!(by_query.contains("TASK-2"), "{by_query}");
    assert!(!by_query.contains("TASK-1"), "{by_query}");

    let by_tag = run(
        &fs,
        serde_json::json!({"action": "search", "query": "backend"}),
        1005,
    )
    .expect("tag search works");
    assert!(by_tag.contains("TASK-1"), "{by_tag}");
    assert!(!by_tag.contains("TASK-2"), "{by_tag}");

    let updated = run(
        &fs,
        serde_json::json!({
            "action": "update",
            "item_id": "TASK-1",
            "title": "Write board tests thoroughly",
            "description": "updated body",
            "priority": "medium",
            "tags": ["done"]
        }),
        1006,
    )
    .expect("update works");
    assert_eq!(updated, "updated TASK-1");
    let board_now = load_board_at(&fs, BOARD_PATH).expect("board loads");
    let first = &board_now.items[0];
    assert_eq!(first.title, "Write board tests thoroughly");
    assert_eq!(first.description, "updated body");
    assert_eq!(first.priority.as_str(), "medium");
    assert_eq!(first.tags, vec!["done"]);
    assert_eq!(first.updated_at, 1006);

    let moved = run(
        &fs,
        serde_json::json!({"action": "move", "item_id": "TASK-1", "column": "done"}),
        1007,
    )
    .expect("move works");
    assert_eq!(moved, "moved TASK-1 to done");
    let list = run(&fs, serde_json::json!({"action": "list"}), 1008).expect("list works");
    assert!(
        list.contains("TASK-1 | Write board tests thoroughly | done | medium"),
        "{list}"
    );

    let deleted = run(
        &fs,
        serde_json::json!({"action": "delete", "item_id": "TASK-3"}),
        1009,
    )
    .expect("delete works");
    assert_eq!(deleted, "deleted TASK-3");
    let list = run(&fs, serde_json::json!({"action": "list"}), 1010).expect("list works");
    assert!(!list.contains("TASK-3"), "{list}");

    for (json, needle) in [
        (
            serde_json::json!({"action": "move", "item_id": "TASK-99", "column": "done"}),
            "TASK-99",
        ),
        (
            serde_json::json!({"action": "update", "item_id": "TASK-99", "title": "x"}),
            "TASK-99",
        ),
        (
            serde_json::json!({"action": "delete", "item_id": "TASK-99"}),
            "TASK-99",
        ),
    ] {
        let err = run(&fs, json, 1011).expect_err("unknown id refuses");
        assert!(err.contains("unknown") && err.contains(needle), "{err}");
    }

    let err = run(
        &fs,
        serde_json::json!({"action": "create", "title": "x", "priority": "critical"}),
        1012,
    )
    .expect_err("bad priority refuses");
    assert!(
        err.contains("unknown priority") && err.contains("critical"),
        "{err}"
    );
}

// Verifies: gh #364 AC2 - a mutation writes the exact human-readable board JSON
// to `.lca/kanban/board.json`, and a fresh read from disk sees it back.
#[test]
fn a_kanban_mutation_persists_to_the_workspace_board_json() {
    let fs = MemFs::new();
    let id = run(
        &fs,
        serde_json::json!({
            "action": "create",
            "title": "Persist me",
            "description": "Remember **this**.",
            "priority": "high",
            "tags": ["storage", "test"]
        }),
        1_700_000_000,
    )
    .expect("create persists");
    assert_eq!(id, "TASK-1");
    let expected = concat!(
        "{\n",
        "  \"version\": 1,\n",
        "  \"columns\": [\n",
        "    \"todo\",\n",
        "    \"in_progress\",\n",
        "    \"done\"\n",
        "  ],\n",
        "  \"items\": [\n",
        "    {\n",
        "      \"id\": \"TASK-1\",\n",
        "      \"title\": \"Persist me\",\n",
        "      \"description\": \"Remember **this**.\",\n",
        "      \"column\": \"todo\",\n",
        "      \"priority\": \"high\",\n",
        "      \"tags\": [\n",
        "        \"storage\",\n",
        "        \"test\"\n",
        "      ],\n",
        "      \"created_at\": 1700000000,\n",
        "      \"updated_at\": 1700000000\n",
        "    }\n",
        "  ],\n",
        "  \"next_id\": 2\n",
        "}\n"
    );
    assert_eq!(fs.text(BOARD_PATH).expect("board file exists"), expected);

    let reloaded = MemFs::new();
    reloaded.seed(BOARD_PATH, expected);
    let list = run(
        &reloaded,
        serde_json::json!({"action": "list"}),
        1_700_000_001,
    )
    .expect("reloaded board lists");
    assert!(list.contains("TASK-1 | Persist me | todo | high"), "{list}");
    let next = run(
        &reloaded,
        serde_json::json!({"action": "create", "title": "Next"}),
        1_700_000_002,
    )
    .expect("next id continues");
    assert_eq!(next, "TASK-2");
}

// Verifies: gh #364 AC3/AC4/AC5 - GET / serves the embedded self-contained SPA
// with no external URLs, and GET /api/board returns the current persisted state.
#[test]
fn the_web_board_serves_the_embedded_page_and_the_current_board_state() {
    let fs = MemFs::new();
    run(
        &fs,
        serde_json::json!({
            "action": "create",
            "title": "Shown in browser",
            "column": "in_progress",
            "priority": "urgent",
            "tags": ["web"]
        }),
        2_000,
    )
    .expect("seed card");

    let page = handle_http(&fs, "GET", "/", &[], 2_001);
    assert_eq!(page.status, 200);
    let html = String::from_utf8(page.body).expect("html is UTF-8");
    assert!(html.contains("<!doctype html>"), "serves the SPA document");
    assert!(
        html.contains("api/board"),
        "page calls its relative API path"
    );
    assert!(
        html.contains("POLL_MS = 2000"),
        "poll interval is stated in the page"
    );
    assert!(
        !html.contains("http://") && !html.contains("https://"),
        "page carries no external URL"
    );
    assert!(
        !html.contains("<script src=") && !html.contains("<link "),
        "CSS and JS are inline, not external sub-resources"
    );
    assert!(
        page.headers
            .iter()
            .any(|(name, value)| name == "content-type" && value.contains("text/html")),
        "page has an HTML content type: {:?}",
        page.headers
    );
    let same = handle_http(&fs, "GET", "/index.html", &[], 2_002);
    assert_eq!(same.status, 200);
    assert_eq!(String::from_utf8(same.body).unwrap(), html);

    let state = handle_http(&fs, "GET", API_PATH, &[], 2_003);
    assert_eq!(state.status, 200);
    let json: serde_json::Value = serde_json::from_slice(&state.body).expect("state is JSON");
    assert_eq!(json["items"][0]["id"], "TASK-1");
    assert_eq!(json["items"][0]["title"], "Shown in browser");
    assert_eq!(json["items"][0]["column"], "in_progress");
    assert_eq!(json["items"][0]["priority"], "urgent");
    assert_eq!(
        json["columns"],
        serde_json::json!(["todo", "in_progress", "done"])
    );

    let empty_fs = MemFs::new();
    let empty = handle_http(&empty_fs, "GET", API_PATH, &[], 2_004);
    assert_eq!(empty.status, 200);
    let json: serde_json::Value = serde_json::from_slice(&empty.body).unwrap();
    assert_eq!(json["items"], serde_json::json!([]));
    assert_eq!(
        json["columns"],
        serde_json::json!(["todo", "in_progress", "done"])
    );

    let wrong_method = handle_http(&fs, "PUT", API_PATH, b"{}", 2_005);
    assert_eq!(wrong_method.status, 405);
    let missing = handle_http(&fs, "GET", "/nope", &[], 2_006);
    assert_eq!(missing.status, 404);
}

// Verifies: gh #364 AC4 - a human POST through the web API is visible to the
// next agent `list`, and an agent mutation is visible in the web state JSON.
#[test]
fn a_human_edit_through_the_web_api_is_visible_to_the_next_agent_list() {
    let fs = MemFs::new();
    let response = handle_http(
        &fs,
        "POST",
        API_PATH,
        serde_json::json!({
            "action": "create",
            "title": "From browser",
            "column": "in_progress",
            "priority": "urgent",
            "tags": ["human"]
        })
        .to_string()
        .as_bytes(),
        3_000,
    );
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    let json: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["result"], "TASK-1");

    let list = run(&fs, serde_json::json!({"action": "list"}), 3_001).expect("agent lists");
    assert!(
        list.contains("TASK-1 | From browser | in_progress | urgent"),
        "{list}"
    );

    let agent_id = run(
        &fs,
        serde_json::json!({
            "action": "create",
            "title": "From agent",
            "column": "todo",
            "priority": "high"
        }),
        3_002,
    )
    .expect("agent creates");
    assert_eq!(agent_id, "TASK-2");

    let state = handle_http(&fs, "GET", API_PATH, &[], 3_003);
    let json: serde_json::Value = serde_json::from_slice(&state.body).unwrap();
    let titles: Vec<&str> = json["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, vec!["From browser", "From agent"]);

    let moved = handle_http(
        &fs,
        "POST",
        API_PATH,
        serde_json::json!({"action": "move", "item_id": "TASK-2", "column": "done"})
            .to_string()
            .as_bytes(),
        3_004,
    );
    assert_eq!(moved.status, 200);
    let updated = handle_http(
        &fs,
        "POST",
        API_PATH,
        serde_json::json!({
            "action": "update",
            "item_id": "TASK-2",
            "description": "human edited notes"
        })
        .to_string()
        .as_bytes(),
        3_005,
    );
    assert_eq!(updated.status, 200);

    let search = run(
        &fs,
        serde_json::json!({"action": "search", "query": "human edited"}),
        3_006,
    )
    .expect("agent sees human edit");
    assert!(
        search.contains("TASK-2 | From agent | done | high"),
        "{search}"
    );

    let bad = handle_http(
        &fs,
        "POST",
        API_PATH,
        b"{\"action\":\"delete\",\"item_id\":\"TASK-404\"}",
        3_007,
    );
    assert_eq!(bad.status, 400);
    let json: serde_json::Value = serde_json::from_slice(&bad.body).unwrap();
    assert_eq!(json["ok"], false);
    assert!(json["error"].as_str().unwrap().contains("TASK-404"));
}

// Verifies: gh #364 AC2 - a corrupt or unreadable board refuses by name and is
// never overwritten by a later mutation.
#[test]
fn a_corrupt_or_unreadable_board_is_refused_by_name_and_not_overwritten() {
    let corrupt = "{ this is not json";
    let fs = MemFs::new();
    fs.seed(BOARD_PATH, corrupt);
    let err = run(
        &fs,
        serde_json::json!({"action": "create", "title": "x"}),
        4_000,
    )
    .expect_err("corrupt board refuses");
    assert!(err.contains("corrupt"), "{err}");
    assert!(err.contains(BOARD_PATH), "{err}");
    assert!(err.contains("refusing to overwrite"), "{err}");
    assert_eq!(fs.text(BOARD_PATH).unwrap(), corrupt);
    assert_eq!(fs.counts().1, 0, "no write happened on the corrupt refusal");

    let page = handle_http(&fs, "GET", API_PATH, &[], 4_001);
    assert_eq!(page.status, 500);
    let body = String::from_utf8_lossy(&page.body);
    assert!(body.contains("corrupt"), "{body}");

    let versioned = MemFs::new();
    versioned.seed(
        BOARD_PATH,
        r#"{"version":99,"columns":["todo"],"items":[]}"#,
    );
    let err = run(&versioned, serde_json::json!({"action": "list"}), 4_002)
        .expect_err("future version refuses");
    assert!(
        err.contains("version 99") && err.contains(BOARD_PATH),
        "{err}"
    );
    assert_eq!(versioned.counts().1, 0);

    let unreadable = MemFs::new();
    unreadable.seed(BOARD_PATH, "ORIGINAL_BYTES");
    unreadable.read_error("permission denied: simulated unreadable board");
    let err = run(
        &unreadable,
        serde_json::json!({"action": "create", "title": "x"}),
        4_003,
    )
    .expect_err("unreadable board refuses");
    assert!(
        err.contains("cannot read") && err.contains(BOARD_PATH),
        "{err}"
    );
    assert!(err.contains("permission denied"), "{err}");
    assert_eq!(unreadable.text(BOARD_PATH).unwrap(), "ORIGINAL_BYTES");
    assert_eq!(unreadable.counts().1, 0, "unreadable board was not written");

    let page = handle_http(&unreadable, "GET", API_PATH, &[], 4_004);
    assert_eq!(page.status, 500);
    let body = String::from_utf8_lossy(&page.body);
    assert!(
        body.contains("cannot read") && body.contains("permission denied"),
        "{body}"
    );
}

// Verifies: gh #364 AC2 and safety - absolute, drive-letter, traversal, and NUL
// board paths are refused before any filesystem call, naming the rule.
#[test]
fn a_board_path_escape_is_refused_by_name() {
    for (path, needle) in [
        ("/etc/passwd", "absolute"),
        ("C:\\Windows\\board.json", "absolute"),
        ("\\\\server\\share\\board.json", "absolute"),
        ("../outside.json", "`..`"),
        (".lca/kanban/../../escape.json", "`..`"),
        ("a\\..\\b.json", "`..`"),
        ("bad\0.json", "NUL"),
        ("", "required"),
    ] {
        let fs = MemFs::new();
        let load = load_board_at(&fs, path).expect_err("escape load refuses");
        assert!(load.contains(needle), "{path}: {load}");
        let save = save_board_at(&fs, path, &Board::empty()).expect_err("escape save refuses");
        assert!(save.contains(needle), "{path}: {save}");
        assert_eq!(fs.counts(), (0, 0), "{path}: no fs call happened");
    }
    let ok = MemFs::new();
    load_board_at(&ok, BOARD_PATH).expect("the real board path is valid");
}

// Verifies: a small sanity check that helper exports stay usable by the
// delivery tests and docs (now_unix is monotonic enough to be non-zero on a
// real machine; the deterministic rows pass explicit times).
#[test]
fn the_public_board_helpers_are_consistent() {
    let board = Board::empty();
    let json = board_to_json(&board).expect("empty board serializes");
    assert!(json.ends_with('\n'));
    let parsed: Board = serde_json::from_str(&json).expect("empty board parses");
    assert_eq!(parsed, board);
    assert_eq!(now_unix(), now_unix().max(now_unix()));
    assert_eq!(webkanban::board::BOARD_VERSION, 1);
}
