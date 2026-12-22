//! The host-invoked HTTP handler (gh #168): the embedded mirror page, the
//! polled frame JSON, key injection, persisted settings, and optional
//! password auth.
//!
//! `path` arrives already stripped of `/<session-id>/<extension-name>` by the
//! host listener, so the page fetches relative paths (`frame`, `key`,
//! `settings`, `login`, `logout`) and works under any mount. The world answers
//! one request to one response, so the page polls; no SSE or WebSocket stream
//! exists in this slice.

use serde_json::{Value, json};

use crate::assets;
use crate::settings::{
    self, PASSWORD_CREDENTIAL, PasswordRecord, SESSION_COOKIE, SESSION_COOKIE_ATTRIBUTES,
    SESSION_CREDENTIAL, Settings, constant_time_eq, cookie_value, session_token,
};

/// The frame JSON endpoint, relative to the extension's mount root.
pub const FRAME_PATH: &str = "/frame";
/// The key injection endpoint, relative to the extension's mount root.
pub const KEY_PATH: &str = "/key";
/// The persisted settings JSON endpoint.
pub const SETTINGS_PATH: &str = "/settings";
/// The sign-in page and login POST endpoint.
pub const LOGIN_PATH: &str = "/login";
/// The sign-out POST endpoint.
pub const LOGOUT_PATH: &str = "/logout";
/// The page's polling cadence in milliseconds.
pub const POLL_MS: u32 = 200;
/// Cap on one key POST body before JSON parsing: key events are tiny.
pub const MAX_KEY_BODY_BYTES: usize = 64 * 1024;
/// Cap on one settings or login POST body before JSON parsing.
pub const MAX_SETTINGS_BODY_BYTES: usize = 64 * 1024;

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

/// What the HTTP handler needs from the screen seam: the same shape the WASM
/// `lca:host/screen` import and the native capability engine both adapt to.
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

/// The capability surface the handler needs: screen plus the extension's own
/// state bag, credentials namespace and host clock.
pub trait Backend: ScreenAccess {
    /// Read one key from the extension's state bag.
    ///
    /// # Errors
    ///
    /// A string naming the capability failure.
    fn state_read(&self, key: &str) -> Result<Option<Vec<u8>>, String>;
    /// Write one key to the extension's state bag.
    ///
    /// # Errors
    ///
    /// A string naming the capability failure.
    fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String>;
    /// Read one key from the extension's credentials namespace.
    fn credential_get(&self, key: &str) -> Option<String>;
    /// Write one key to the extension's credentials namespace.
    ///
    /// # Errors
    ///
    /// A string naming the capability failure.
    fn credential_set(&self, key: &str, value: &str) -> Result<(), String>;
    /// Delete one key from the extension's credentials namespace.
    ///
    /// # Errors
    ///
    /// A string naming the capability failure.
    fn credential_delete(&self, key: &str) -> Result<(), String>;
    /// The host wall clock in Unix milliseconds.
    fn now_ms(&self) -> u64;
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

    fn with_header(mut self, name: &str, value: impl Into<String>) -> HttpResponse {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    fn redirect(location: &str) -> HttpResponse {
        HttpResponse::empty(302).with_header("location", location)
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

fn key_response(screen: &dyn ScreenAccess, settings: &Settings, body: &[u8]) -> HttpResponse {
    if settings.view_only {
        return HttpResponse::error(
            403,
            "view_only: key input is disabled by the webcontrol settings",
        );
    }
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

fn is_authenticated(host: &dyn Backend, headers: &[(String, String)]) -> bool {
    let Some(candidate) = cookie_value(headers, SESSION_COOKIE) else {
        return false;
    };
    let Some(stored) = host.credential_get(SESSION_CREDENTIAL) else {
        return false;
    };
    if stored.is_empty() {
        return false;
    }
    constant_time_eq(candidate.as_bytes(), stored.as_bytes())
}

fn json_body(body: &[u8], label: &str) -> Result<Value, HttpResponse> {
    if body.len() > MAX_SETTINGS_BODY_BYTES {
        return Err(HttpResponse::error(
            413,
            format!(
                "{label} body is {} bytes; the bound is {MAX_SETTINGS_BODY_BYTES}",
                body.len()
            ),
        ));
    }
    serde_json::from_slice(body)
        .map_err(|err| HttpResponse::error(400, format!("{label} body is not JSON: {err}")))
}

fn login_response(
    host: &dyn Backend,
    settings: &Settings,
    base_url: &str,
    body: &[u8],
) -> HttpResponse {
    if !settings.auth_enabled {
        return HttpResponse::error(400, "login refused: auth_enabled is false");
    }
    let value = match json_body(body, "login") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let username = match value.get("username").and_then(Value::as_str) {
        Some(username) if !username.is_empty() => username,
        _ => return HttpResponse::error(400, "login body needs a non-empty username"),
    };
    let password = match value.get("password").and_then(Value::as_str) {
        Some(password) if !password.is_empty() => password,
        _ => return HttpResponse::error(400, "login body needs a non-empty password"),
    };
    let Some(record_raw) = host.credential_get(PASSWORD_CREDENTIAL) else {
        return HttpResponse::error(401, "invalid username or password");
    };
    let Some(record) = PasswordRecord::parse(&record_raw) else {
        return HttpResponse::error(401, "invalid username or password");
    };
    let user_ok = constant_time_eq(username.as_bytes(), settings.username.as_bytes());
    let pass_ok = record.matches(password);
    if !(user_ok && pass_ok) {
        return HttpResponse::error(401, "invalid username or password");
    }

    let mut next = settings.clone();
    next.counter = next.counter.wrapping_add(1);
    if let Err(err) = settings::save_settings(host, &next) {
        return HttpResponse::error(500, err);
    }
    let token = session_token(host.now_ms(), next.counter, record_raw.trim(), base_url);
    if let Err(err) = host.credential_set(SESSION_CREDENTIAL, &token) {
        return HttpResponse::error(500, err);
    }
    HttpResponse::json(200, json!({ "ok": true })).with_header(
        "set-cookie",
        format!("{SESSION_COOKIE}={token}; {SESSION_COOKIE_ATTRIBUTES}"),
    )
}

fn logout_response(host: &dyn Backend) -> HttpResponse {
    if let Err(err) = host.credential_delete(SESSION_CREDENTIAL) {
        return HttpResponse::error(500, err);
    }
    HttpResponse::json(200, json!({ "ok": true })).with_header(
        "set-cookie",
        format!("{SESSION_COOKIE}=; {SESSION_COOKIE_ATTRIBUTES}; Max-Age=0"),
    )
}

fn settings_post(host: &dyn Backend, settings: &Settings, body: &[u8]) -> HttpResponse {
    let value = match json_body(body, "settings") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let Some(object) = value.as_object() else {
        return HttpResponse::error(400, "settings body must be a JSON object");
    };
    let mut next = settings.clone();
    let mut pending_password: Option<String> = None;
    let mut password_changed = false;

    if let Some(field) = object.get("view_only") {
        let Some(flag) = field.as_bool() else {
            return HttpResponse::error(400, "settings.view_only must be a boolean");
        };
        next.view_only = flag;
    }
    if let Some(field) = object.get("auth_enabled") {
        let Some(flag) = field.as_bool() else {
            return HttpResponse::error(400, "settings.auth_enabled must be a boolean");
        };
        next.auth_enabled = flag;
    }
    if let Some(field) = object.get("view_only_requires_password") {
        let Some(flag) = field.as_bool() else {
            return HttpResponse::error(
                400,
                "settings.view_only_requires_password must be a boolean",
            );
        };
        next.view_only_requires_password = flag;
    }
    if let Some(field) = object.get("username") {
        let Some(username) = field.as_str() else {
            return HttpResponse::error(400, "settings.username must be a string");
        };
        next.username = username.trim().to_string();
    }
    if let Some(field) = object.get("password") {
        let Some(password) = field.as_str() else {
            return HttpResponse::error(400, "settings.password must be a string");
        };
        if password.is_empty() {
            return HttpResponse::error(400, "settings.password must not be empty");
        }
        next.counter = next.counter.wrapping_add(1);
        let seed = format!("{}:{}:{}", host.now_ms(), next.counter, next.username);
        let record = PasswordRecord::create(password, &seed);
        pending_password = Some(record.encode());
        password_changed = true;
    }

    if next.auth_enabled {
        let has_password = pending_password.is_some()
            || host
                .credential_get(PASSWORD_CREDENTIAL)
                .as_deref()
                .and_then(PasswordRecord::parse)
                .is_some();
        if next.username.is_empty() || !has_password {
            return HttpResponse::error(
                400,
                "auth_enabled requires a non-empty username and a stored password; set username and password first",
            );
        }
    }

    if let Some(encoded) = pending_password
        && let Err(err) = host.credential_set(PASSWORD_CREDENTIAL, &encoded)
    {
        return HttpResponse::error(500, err);
    }
    if (password_changed || (settings.auth_enabled && !next.auth_enabled))
        && let Err(err) = host.credential_delete(SESSION_CREDENTIAL)
    {
        return HttpResponse::error(500, err);
    }
    if let Err(err) = settings::save_settings(host, &next) {
        return HttpResponse::error(500, err);
    }
    HttpResponse::json(200, json!({ "ok": true }))
}

/// Answer one request for the extension's mounted namespace.
pub fn handle_http(
    host: &dyn Backend,
    base_url: &str,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> HttpResponse {
    let settings = match settings::load_settings(host) {
        Ok(settings) => settings,
        Err(err) => return HttpResponse::error(500, err),
    };

    // Login endpoints and the page's favicon are reachable without a session;
    // `/` redirects to `login` when the gate is active.
    match (method, path) {
        ("GET", LOGIN_PATH) => return HttpResponse::html(200, assets::LOGIN_HTML),
        ("POST", LOGIN_PATH) => {
            return login_response(host, &settings, base_url, body);
        }
        ("GET", "/favicon.ico") => return HttpResponse::empty(204),
        _ => {}
    }

    let authenticated = is_authenticated(host, headers);
    let view_only_open =
        settings.auth_enabled && settings.view_only && !settings.view_only_requires_password;
    let read_without_auth = view_only_open
        && matches!(
            (method, path),
            ("GET", "/") | ("GET", "/index.html") | ("GET", FRAME_PATH) | ("GET", SETTINGS_PATH)
        );
    if settings.auth_enabled && !authenticated && !read_without_auth {
        if method == "GET" && (path == "/" || path == "/index.html") {
            return HttpResponse::redirect("login");
        }
        return HttpResponse::error(
            401,
            "sign in required: authentication is enabled for this webcontrol session",
        );
    }

    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => HttpResponse::html(200, assets::INDEX_HTML),
        ("GET", FRAME_PATH) => frame_response(host),
        ("POST", KEY_PATH) => key_response(host, &settings, body),
        ("GET", SETTINGS_PATH) => HttpResponse::json(200, settings.public_json()),
        ("POST", SETTINGS_PATH) => settings_post(host, &settings, body),
        ("POST", LOGOUT_PATH) => logout_response(host),
        (_, "/")
        | (_, "/index.html")
        | (_, FRAME_PATH)
        | (_, KEY_PATH)
        | (_, SETTINGS_PATH)
        | (_, LOGIN_PATH)
        | (_, LOGOUT_PATH) => {
            HttpResponse::error(405, format!("method {method} is not allowed on {path}"))
        }
        _ => HttpResponse::error(404, format!("no webcontrol route for {path}")),
    }
}
