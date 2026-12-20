//! The host-invoked HTTP handler (`gh #364`): the embedded single-page board
//! plus a small JSON API over the same [`crate::board::run_action`] the tool
//! uses.
//!
//! `path` arrives already stripped of `/<session-id>/<extension-name>` by the
//! host listener, so the page fetches relative paths (`api/board`) and works
//! under any mount. The serve-http world is one request to one response, so
//! the page polls every [`POLL_INTERVAL_MS`] and refreshes right after its own
//! writes; there is no SSE or WebSocket stream.

use crate::assets;
use crate::board::{self, KanbanFs, POLL_INTERVAL_MS};

/// The JSON API path, relative to the extension's mount root.
pub const API_PATH: &str = "/api/board";

/// One response returned by the shared handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response headers as `(name, value)`.
    pub headers: Vec<(String, String)>,
    /// Response body bytes.
    pub body: Vec<u8>,
}

impl HttpResponse {
    fn html(status: u16, body: impl Into<String>) -> HttpResponse {
        HttpResponse {
            status,
            headers: vec![
                (
                    "content-type".to_string(),
                    "text/html; charset=utf-8".to_string(),
                ),
                ("cache-control".to_string(), "no-store".to_string()),
                ("x-content-type-options".to_string(), "nosniff".to_string()),
            ],
            body: body.into().into_bytes(),
        }
    }

    fn json(status: u16, body: serde_json::Value) -> HttpResponse {
        HttpResponse {
            status,
            headers: vec![
                ("content-type".to_string(), "application/json".to_string()),
                ("cache-control".to_string(), "no-store".to_string()),
                ("x-content-type-options".to_string(), "nosniff".to_string()),
            ],
            body: body.to_string().into_bytes(),
        }
    }

    fn error(status: u16, message: impl Into<String>) -> HttpResponse {
        HttpResponse::json(
            status,
            serde_json::json!({ "ok": false, "error": message.into() }),
        )
    }
}

fn get_board(fs: &dyn KanbanFs) -> HttpResponse {
    match board::load_board_at(fs, board::BOARD_PATH) {
        Ok(board) => match serde_json::to_value(&board) {
            Ok(value) => HttpResponse::json(200, value),
            Err(err) => HttpResponse::error(500, format!("cannot serialize the board: {err}")),
        },
        Err(reason) => HttpResponse::error(500, reason),
    }
}

fn post_board(fs: &dyn KanbanFs, body: &[u8], now: u64) -> HttpResponse {
    let text = match std::str::from_utf8(body) {
        Ok(text) => text,
        Err(err) => return HttpResponse::error(400, format!("request body is not UTF-8: {err}")),
    };
    let action = match board::parse_kanban_args(text) {
        Ok(action) => action,
        Err(reason) => return HttpResponse::error(400, reason),
    };
    match board::run_action(fs, &action, now) {
        Ok(result) => HttpResponse::json(200, serde_json::json!({ "ok": true, "result": result })),
        Err(reason) => HttpResponse::error(400, reason),
    }
}

/// Answer one request for the extension's mounted namespace.
///
/// `base_url` is accepted so the native and WASM adapters share one signature;
/// the page uses relative fetches and does not need the mount point echoed.
pub fn handle_http(
    fs: &dyn KanbanFs,
    method: &str,
    path: &str,
    body: &[u8],
    now: u64,
) -> HttpResponse {
    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => HttpResponse::html(200, assets::INDEX_HTML),
        ("GET", API_PATH) => get_board(fs),
        ("POST", API_PATH) => post_board(fs, body, now),
        ("GET", "/favicon.ico") => HttpResponse {
            status: 204,
            headers: Vec::new(),
            body: Vec::new(),
        },
        (_, "/") | (_, "/index.html") | (_, API_PATH) => {
            HttpResponse::error(405, format!("method {method} is not allowed on {path}"))
        }
        _ => HttpResponse::error(404, format!("no kanban route for {path}")),
    }
}

/// The page's polling cadence, re-exported so tests and docs share one number.
pub const POLL_MS: u32 = POLL_INTERVAL_MS;
