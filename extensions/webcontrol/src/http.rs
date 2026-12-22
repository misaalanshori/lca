//! The host-invoked HTTP handler (gh #168): the embedded mirror page, the
//! polled frame JSON, and the key POST.
//!
//! `path` arrives already stripped of `/<session-id>/<extension-name>` by the
//! host listener, so the page fetches relative paths (`frame`, `key`) and works
//! under any mount. The world answers one request to one response, so the page
//! polls; no SSE or WebSocket stream exists in this slice.

use serde_json::{Value, json};

use crate::assets;

/// The frame JSON endpoint, relative to the extension's mount root.
pub const FRAME_PATH: &str = "/frame";
/// The key injection endpoint, relative to the extension's mount root.
pub const KEY_PATH: &str = "/key";
/// The page's polling cadence in milliseconds.
pub const POLL_MS: u32 = 200;
/// Cap on one key POST body before JSON parsing: key events are tiny.
pub const MAX_KEY_BODY_BYTES: usize = 64 * 1024;

/// One rendered frame delivered by the screen capability, or an honest refusal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Frame {
    /// Terminal columns.
    pub cols: u16,
    /// Terminal rows.
    pub rows: u16,
    /// Rendered rows with ANSI SGR kept.
    pub lines: Vec<String>,
}

/// A screen capability refusal mapped to an HTTP-honest status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenError {
    /// The manifest did not grant `screen`.
    NotGranted(String),
    /// Empty or oversized key data.
    Invalid(String),
    /// No live interface or a full key queue.
    Io(String),
}

/// What the HTTP handler needs from the screen capability: the same shape the
/// WASM `lca:host/screen` import and the native capability engine both adapt to.
pub trait ScreenAccess {
    /// The latest rendered frame, or `None` when no live interface is attached.
    ///
    /// # Errors
    ///
    /// A [`ScreenError`] naming why the capability refused the read.
    fn snapshot(&self) -> Result<Option<Frame>, ScreenError>;
    /// Queue raw terminal key bytes into the live interface's input path.
    ///
    /// # Errors
    ///
    /// A [`ScreenError`] naming why the capability refused the key.
    fn send_keys(&self, data: &str) -> Result<(), ScreenError>;
}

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

    fn json(status: u16, body: Value) -> HttpResponse {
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

    fn empty(status: u16) -> HttpResponse {
        HttpResponse {
            status,
            headers: vec![("cache-control".to_string(), "no-store".to_string())],
            body: Vec::new(),
        }
    }

    fn error(status: u16, message: impl Into<String>) -> HttpResponse {
        HttpResponse::json(status, json!({ "ok": false, "error": message.into() }))
    }
}

fn error_status(err: &ScreenError) -> u16 {
    match err {
        ScreenError::NotGranted(_) => 403,
        ScreenError::Invalid(_) => 400,
        ScreenError::Io(_) => 503,
    }
}

fn error_text(err: ScreenError) -> String {
    match err {
        ScreenError::NotGranted(reason)
        | ScreenError::Invalid(reason)
        | ScreenError::Io(reason) => reason,
    }
}

fn frame_response(screen: &dyn ScreenAccess) -> HttpResponse {
    match screen.snapshot() {
        Ok(Some(frame)) => HttpResponse::json(
            200,
            json!({
                "cols": frame.cols,
                "rows": frame.rows,
                "lines": frame.lines,
            }),
        ),
        // No live interface (headless): the shape stays stable with an empty
        // frame so the page can show its no-screen state rather than break.
        Ok(None) => HttpResponse::json(200, json!({ "cols": 0, "rows": 0, "lines": [] })),
        Err(err) => {
            let status = error_status(&err);
            HttpResponse::error(status, error_text(err))
        }
    }
}

fn key_response(screen: &dyn ScreenAccess, body: &[u8]) -> HttpResponse {
    if body.len() > MAX_KEY_BODY_BYTES {
        return HttpResponse::error(
            413,
            format!(
                "key body is {} bytes; the bound is {MAX_KEY_BODY_BYTES}",
                body.len()
            ),
        );
    }
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(err) => {
            return HttpResponse::error(400, format!("key body is not JSON: {err}"));
        }
    };
    let Some(data) = value.get("data").and_then(Value::as_str) else {
        return HttpResponse::error(400, "key body must be JSON {\"data\": \"...\"}");
    };
    match screen.send_keys(data) {
        Ok(()) => HttpResponse::json(200, json!({ "ok": true })),
        Err(err) => {
            let status = error_status(&err);
            HttpResponse::error(status, error_text(err))
        }
    }
}

/// Answer one request for the extension's mounted namespace.
pub fn handle_http(
    screen: &dyn ScreenAccess,
    method: &str,
    path: &str,
    body: &[u8],
) -> HttpResponse {
    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => HttpResponse::html(200, assets::INDEX_HTML),
        ("GET", FRAME_PATH) => frame_response(screen),
        ("POST", KEY_PATH) => key_response(screen, body),
        ("GET", "/favicon.ico") => HttpResponse::empty(204),
        (_, "/") | (_, "/index.html") | (_, FRAME_PATH) | (_, KEY_PATH) => {
            HttpResponse::error(405, format!("method {method} is not allowed on {path}"))
        }
        _ => HttpResponse::error(404, format!("no webcontrol route for {path}")),
    }
}
