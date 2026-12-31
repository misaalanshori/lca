//! Unit rows for the shared browser-mirror page, HTTP handler, persisted
//! settings, server-side view-only and optional password auth (gh #168).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use webcontrol::Frame;
use webcontrol::http::{
    Backend, FRAME_PATH, KEY_PATH, LOGIN_PATH, LOGOUT_PATH, SETTINGS_PATH, ScreenAccess,
    ScreenError, handle_http,
};
use webcontrol::settings::{PASSWORD_CREDENTIAL, SESSION_COOKIE, SESSION_CREDENTIAL, SETTINGS_KEY};

const BASE_URL: &str = "http://127.0.0.1:8080/sess/webcontrol/";

#[derive(Clone, Default)]
struct FakeBackend {
    frame: Arc<Mutex<Option<Frame>>>,
    error: Arc<Mutex<Option<ScreenError>>>,
    sent: Arc<Mutex<Vec<String>>>,
    state: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    creds: Arc<Mutex<HashMap<String, String>>>,
}

impl FakeBackend {
    fn with_frame(frame: Frame) -> FakeBackend {
        FakeBackend {
            frame: Arc::new(Mutex::new(Some(frame))),
            ..FakeBackend::default()
        }
    }

    fn failing(err: ScreenError) -> FakeBackend {
        FakeBackend {
            error: Arc::new(Mutex::new(Some(err))),
            ..FakeBackend::default()
        }
    }

    fn fresh_from_state(&self) -> FakeBackend {
        FakeBackend {
            state: Arc::new(Mutex::new(self.state.lock().unwrap().clone())),
            creds: Arc::new(Mutex::new(self.creds.lock().unwrap().clone())),
            ..FakeBackend::default()
        }
    }

    fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }

    fn state_bytes(&self, key: &str) -> Option<Vec<u8>> {
        self.state.lock().unwrap().get(key).cloned()
    }

    fn credential(&self, key: &str) -> Option<String> {
        self.creds.lock().unwrap().get(key).cloned()
    }
}

impl ScreenAccess for FakeBackend {
    fn snapshot(&self) -> Result<Option<Frame>, ScreenError> {
        if let Some(err) = self.error.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(self.frame.lock().unwrap().clone())
    }

    fn send_keys(&self, data: &str) -> Result<(), ScreenError> {
        if let Some(err) = self.error.lock().unwrap().clone() {
            return Err(err);
        }
        self.sent.lock().unwrap().push(data.to_string());
        Ok(())
    }
}

impl Backend for FakeBackend {
    fn state_read(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.state_bytes(key))
    }

    fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String> {
        self.state
            .lock()
            .unwrap()
            .insert(key.to_string(), value.to_vec());
        Ok(())
    }

    fn credential_get(&self, key: &str) -> Option<String> {
        self.credential(key)
    }

    fn credential_set(&self, key: &str, value: &str) -> Result<(), String> {
        self.creds
            .lock()
            .unwrap()
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn credential_delete(&self, key: &str) -> Result<(), String> {
        self.creds.lock().unwrap().remove(key);
        Ok(())
    }

    fn now_ms(&self) -> u64 {
        1_700_000_000_000
    }
}

fn call(
    backend: &FakeBackend,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> webcontrol::http::HttpResponse {
    handle_http(backend, BASE_URL, method, path, headers, body)
}

fn body(response: &webcontrol::http::HttpResponse) -> String {
    String::from_utf8_lossy(&response.body).into_owned()
}

fn json(response: &webcontrol::http::HttpResponse) -> serde_json::Value {
    serde_json::from_slice(&response.body).expect("JSON body")
}

fn header<'a>(response: &'a webcontrol::http::HttpResponse, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn cookie_header(token: &str) -> Vec<(String, String)> {
    vec![("cookie".to_string(), format!("{SESSION_COOKIE}={token}"))]
}

fn set_public_settings(backend: &FakeBackend, body: &str) -> webcontrol::http::HttpResponse {
    call(backend, "POST", SETTINGS_PATH, &[], body.as_bytes())
}

fn page_has_no_external_url(page: &str) -> bool {
    !page.contains("http://") && !page.contains("https://") && !page.contains("src=\"//")
}

// Verifies: gh #168 - the page, frame API, key API, favicon, 404 and 405 all
// answer over the shared handler, the page is self-contained with relative
// fetches (no external URL), and the key endpoint posts to the screen seam.
#[test]
fn the_webcontrol_page_serves_the_mirror_page_a_frame_api_and_a_key_api() {
    let frame = Frame {
        cols: 80,
        rows: 2,
        lines: vec![
            "\u{1b}[31mred\u{1b}[39m alert".to_string(),
            "  padded row".to_string(),
        ],
    };
    let screen = FakeBackend::with_frame(frame.clone());

    let html = call(&screen, "GET", "/", &[], b"");
    assert_eq!(html.status, 200);
    assert_eq!(
        header(&html, "content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(header(&html, "cache-control"), Some("no-store"));
    let page = body(&html);
    assert!(page.contains("<!doctype html>"), "{page}");
    assert!(page.contains("id=\"screen\""), "page paints the screen");
    assert!(
        page.contains("fetch(\"frame\"") && page.contains("fetch(\"key\""),
        "relative fetches only: {page}"
    );
    assert!(page_has_no_external_url(&page), "no external URL in page");
    assert_eq!(body(&call(&screen, "GET", "/index.html", &[], b"")), page);
    assert_eq!(call(&screen, "GET", "/favicon.ico", &[], b"").status, 204);

    let frame_response = call(&screen, "GET", FRAME_PATH, &[], b"");
    assert_eq!(frame_response.status, 200);
    assert_eq!(header(&frame_response, "cache-control"), Some("no-store"));
    let value = json(&frame_response);
    assert_eq!(value["cols"], 80);
    assert_eq!(value["rows"], 2);
    assert_eq!(
        value["lines"],
        serde_json::json!(["\u{1b}[31mred\u{1b}[39m alert", "  padded row"])
    );

    let key = call(&screen, "POST", KEY_PATH, &[], br#"{"data":"\u0003"}"#);
    assert_eq!(key.status, 200);
    assert_eq!(json(&key), serde_json::json!({ "ok": true }));
    assert_eq!(screen.sent(), vec!["\u{3}"]);

    assert_eq!(call(&screen, "GET", "/missing", &[], b"").status, 404);
    assert_eq!(call(&screen, "POST", "/", &[], b"").status, 405);
    assert_eq!(call(&screen, "GET", "/index.html?x", &[], b"").status, 404);
    assert_eq!(call(&screen, "GET", KEY_PATH, &[], b"").status, 405);
    assert_eq!(call(&screen, "POST", FRAME_PATH, &[], b"").status, 405);
    assert_eq!(call(&screen, "POST", "/favicon.ico", &[], b"").status, 404);
}

// Verifies: gh #168 - the Termux-style key bar has ESC, TAB, latching CTRL and
// ALT, arrows and | / ~ -, and the view-only toggle is a server-backed setting
// (the page asks `/settings` to flip it instead of keeping local state).
#[test]
fn the_page_key_bar_has_the_required_keys_and_a_server_backed_view_only_toggle() {
    let page = webcontrol::assets::INDEX_HTML;
    for label in [
        "ESC", "TAB", "CTRL", "ALT", "↑", "↓", "←", "→", "|", "/", "~", "-",
    ] {
        assert!(page.contains(label), "key bar has `{label}`");
    }
    assert!(
        page.contains("data-key=\"ctrl\"") && page.contains("data-key=\"alt\""),
        "CTRL and ALT are latching buttons"
    );
    assert!(
        page.contains("latchedCtrl") && page.contains("latchedAlt"),
        "latches compose the next key"
    );
    assert!(
        page.contains("view_only") && page.contains("id=\"view-only\""),
        "view-only toggle exists"
    );
    assert!(
        page.contains("fetch(\"settings\"") && page.contains("POST"),
        "the toggle asks the server for settings"
    );
    assert!(
        page.contains("\\x03") || page.contains("ctrlCode"),
        "Ctrl compose rule exists"
    );
    assert!(
        page.contains("composeChar") && page.contains("composeNamed"),
        "modifier composition is shared across typed keys and key-bar keys"
    );
}

// Verifies: gh #168 - a missing live interface answers the stable empty frame
// shape; capability refusals are honest statuses (403 not-granted, 400 bad
// key, 503 no interface), and malformed key bodies are refused, never ignored.
#[test]
fn the_frame_and_key_endpoints_report_absence_and_refusals_honestly() {
    let empty = FakeBackend::default();
    let response = call(&empty, "GET", FRAME_PATH, &[], b"");
    assert_eq!(response.status, 200);
    assert_eq!(
        json(&response),
        serde_json::json!({ "cols": 0, "rows": 0, "lines": [] })
    );

    for (err, status) in [
        (
            ScreenError::NotGranted("screen is not granted".to_string()),
            403,
        ),
        (ScreenError::Invalid("empty key".to_string()), 400),
        (ScreenError::Io("no live interface".to_string()), 503),
    ] {
        let screen = FakeBackend::failing(err);
        let frame = call(&screen, "GET", FRAME_PATH, &[], b"");
        assert_eq!(frame.status, status, "frame status for {}", body(&frame));
        assert_eq!(json(&frame)["ok"], false);
        let key = call(&screen, "POST", KEY_PATH, &[], br#"{"data":"x"}"#);
        assert_eq!(key.status, status, "key status for {}", body(&key));
        assert_eq!(json(&key)["ok"], false);
        assert!(
            screen.sent().is_empty(),
            "refused keys never reach the seam"
        );
    }

    let screen = FakeBackend::with_frame(Frame::default());
    assert_eq!(
        call(&screen, "POST", KEY_PATH, &[], b"not json").status,
        400
    );
    assert_eq!(call(&screen, "POST", KEY_PATH, &[], b"{}").status, 400);
    assert_eq!(
        call(&screen, "POST", KEY_PATH, &[], br#"{"data":7}"#).status,
        400
    );
    let huge = vec![b'x'; webcontrol::http::MAX_KEY_BODY_BYTES + 1];
    assert_eq!(call(&screen, "POST", KEY_PATH, &[], &huge).status, 413);
    assert!(screen.sent().is_empty());
}

// Verifies: gh #168 slice 2 - POST /settings persists view_only in the state
// bag and a fresh handler/guest instance reads the same setting back.
#[test]
fn the_web_toolbar_settings_persist_view_only_in_the_state_bag_and_survive_a_reload() {
    let first = FakeBackend::default();
    let updated = set_public_settings(&first, r#"{"view_only":true}"#);
    assert_eq!(updated.status, 200, "{}", body(&updated));
    assert_eq!(json(&updated), serde_json::json!({ "ok": true }));

    let stored = first.state_bytes(SETTINGS_KEY).expect("settings in state");
    let stored: serde_json::Value = serde_json::from_slice(&stored).expect("settings JSON");
    assert_eq!(stored["view_only"], true);

    let got = call(&first, "GET", SETTINGS_PATH, &[], b"");
    assert_eq!(got.status, 200);
    assert_eq!(json(&got)["view_only"], true);

    let reloaded = first.fresh_from_state();
    let after = call(&reloaded, "GET", SETTINGS_PATH, &[], b"");
    assert_eq!(after.status, 200);
    assert_eq!(
        json(&after),
        serde_json::json!({
            "view_only": true,
            "auth_enabled": false,
            "username": "",
            "view_only_requires_password": true,
        })
    );
}

// Verifies: gh #168 slice 2 - view_only is enforced by the server: POST /key
// answers 403 JSON naming view_only and no key reaches the screen seam.
#[test]
fn view_only_refuses_key_posts_server_side_by_name() {
    let screen = FakeBackend::with_frame(Frame::default());
    assert_eq!(
        set_public_settings(&screen, r#"{"view_only":true}"#).status,
        200
    );

    let response = call(&screen, "POST", KEY_PATH, &[], br#"{"data":"x"}"#);
    assert_eq!(response.status, 403, "{}", body(&response));
    let value = json(&response);
    assert_eq!(value["ok"], false);
    let error = value["error"].as_str().expect("error message");
    assert!(error.contains("view_only"), "names view_only: {error}");
    assert!(screen.sent().is_empty(), "no key reached the screen seam");

    // The mirror frame still works while view-only is on.
    assert_eq!(call(&screen, "GET", FRAME_PATH, &[], b"").status, 200);

    // Flipping it off through the settings route restores key injection.
    assert_eq!(
        set_public_settings(&screen, r#"{"view_only":false}"#).status,
        200
    );
    let key = call(&screen, "POST", KEY_PATH, &[], br#"{"data":"y"}"#);
    assert_eq!(key.status, 200, "{}", body(&key));
    assert_eq!(screen.sent(), vec!["y"]);
}

// Verifies: gh #168 slice 2 - auth_enabled requires a stored username and
// password, and refuses by name otherwise.
#[test]
fn auth_cannot_be_enabled_without_a_stored_username_and_password() {
    let backend = FakeBackend::default();
    for request_body in [
        r#"{"auth_enabled":true}"#,
        r#"{"auth_enabled":true,"username":"alice"}"#,
        r#"{"auth_enabled":true,"password":"secret"}"#,
        r#"{"auth_enabled":true,"username":"","password":"secret"}"#,
    ] {
        let response = set_public_settings(&backend, request_body);
        assert_eq!(
            response.status,
            400,
            "request {request_body}: {}",
            body(&response)
        );
        let value = json(&response);
        assert_eq!(value["ok"], false);
        let error = value["error"].as_str().expect("error message");
        assert!(
            error.contains("auth_enabled")
                && error.contains("username")
                && error.contains("password"),
            "named refusal: {error}"
        );
        let got = call(&backend, "GET", SETTINGS_PATH, &[], b"");
        assert_eq!(json(&got)["auth_enabled"], false);
    }
}

// Verifies: gh #168 slice 2 - auth gates every mirror route; a good login sets
// the HttpOnly SameSite=Strict session cookie; wrong credentials set none.
#[test]
fn auth_enabled_requires_sign_in_for_every_route_and_a_good_login_sets_the_session_cookie() {
    let screen = FakeBackend::with_frame(Frame {
        cols: 80,
        rows: 1,
        lines: vec!["ready".to_string()],
    });
    let configured = set_public_settings(
        &screen,
        r#"{"username":"alice","password":"correct horse","auth_enabled":true}"#,
    );
    assert_eq!(configured.status, 200, "{}", body(&configured));

    for (method, path, expected) in [
        ("GET", "/", 302),
        ("GET", "/index.html", 302),
        ("GET", FRAME_PATH, 401),
        ("POST", KEY_PATH, 401),
        ("GET", SETTINGS_PATH, 401),
        ("POST", SETTINGS_PATH, 401),
        ("POST", LOGOUT_PATH, 401),
    ] {
        let response = call(&screen, method, path, &[], b"");
        assert_eq!(
            response.status,
            expected,
            "{method} {path}: {}",
            body(&response)
        );
        if response.status == 302 {
            assert_eq!(header(&response, "location"), Some("login"));
        }
    }
    assert_eq!(
        call(&screen, "GET", LOGIN_PATH, &[], b"").status,
        200,
        "the login page is reachable"
    );

    let wrong_password = call(
        &screen,
        "POST",
        LOGIN_PATH,
        &[],
        br#"{"username":"alice","password":"wrong"}"#,
    );
    assert_eq!(wrong_password.status, 401);
    assert_eq!(header(&wrong_password, "set-cookie"), None);
    let wrong_user = call(
        &screen,
        "POST",
        LOGIN_PATH,
        &[],
        br#"{"username":"mallory","password":"correct horse"}"#,
    );
    assert_eq!(wrong_user.status, 401);
    assert_eq!(header(&wrong_user, "set-cookie"), None);

    let good = call(
        &screen,
        "POST",
        LOGIN_PATH,
        &[],
        br#"{"username":"alice","password":"correct horse"}"#,
    );
    assert_eq!(good.status, 200, "{}", body(&good));
    let cookie = header(&good, "set-cookie").expect("login sets a cookie");
    assert!(
        cookie.starts_with(&format!("{SESSION_COOKIE}=")),
        "distinct guest cookie: {cookie}"
    );
    assert!(cookie.contains("HttpOnly"), "{cookie}");
    assert!(cookie.contains("SameSite=Strict"), "{cookie}");
    let token = cookie
        .split(';')
        .next()
        .and_then(|pair| pair.split_once('='))
        .map(|(_, value)| value.to_string())
        .expect("cookie value");
    assert_ne!(token, "correct horse", "never the password");
    let auth_headers = cookie_header(&token);

    assert_eq!(call(&screen, "GET", "/", &auth_headers, b"").status, 200);
    assert_eq!(
        call(&screen, "GET", FRAME_PATH, &auth_headers, b"").status,
        200
    );
    assert_eq!(
        call(&screen, "GET", SETTINGS_PATH, &auth_headers, b"").status,
        200
    );
    let toggled = call(
        &screen,
        "POST",
        SETTINGS_PATH,
        &auth_headers,
        br#"{"view_only":true}"#,
    );
    assert_eq!(toggled.status, 200, "{}", body(&toggled));
    let key = call(&screen, "POST", KEY_PATH, &auth_headers, br#"{"data":"x"}"#);
    assert_eq!(key.status, 403, "{}", body(&key));
    assert!(screen.sent().is_empty());

    // Turn view-only off while signed in, then key injection works.
    let off = call(
        &screen,
        "POST",
        SETTINGS_PATH,
        &auth_headers,
        br#"{"view_only":false}"#,
    );
    assert_eq!(off.status, 200, "{}", body(&off));
    let key = call(&screen, "POST", KEY_PATH, &auth_headers, br#"{"data":"x"}"#);
    assert_eq!(key.status, 200, "{}", body(&key));
    assert_eq!(screen.sent(), vec!["x"]);

    let logout = call(&screen, "POST", LOGOUT_PATH, &auth_headers, b"");
    assert_eq!(logout.status, 200, "{}", body(&logout));
    let cleared = header(&logout, "set-cookie").expect("logout clears cookie");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    assert_eq!(
        call(&screen, "GET", FRAME_PATH, &auth_headers, b"").status,
        401,
        "the deleted session token no longer authenticates"
    );
}

// Verifies: gh #168 slice 2 - view_only_requires_password=false allows a
// read-only viewer without sign-in, but still refuses key and settings POSTs.
#[test]
fn view_only_without_password_requirement_serves_read_only_routes_only() {
    let screen = FakeBackend::with_frame(Frame::default());
    let configured = set_public_settings(
        &screen,
        r#"{"username":"alice","password":"secret","auth_enabled":true,"view_only":true,"view_only_requires_password":false}"#,
    );
    assert_eq!(configured.status, 200, "{}", body(&configured));
    assert_eq!(call(&screen, "GET", "/", &[], b"").status, 200);
    assert_eq!(call(&screen, "GET", FRAME_PATH, &[], b"").status, 200);
    assert_eq!(call(&screen, "GET", SETTINGS_PATH, &[], b"").status, 200);
    assert_eq!(
        call(&screen, "POST", KEY_PATH, &[], br#"{"data":"x"}"#).status,
        401,
        "an unauthenticated viewer cannot inject keys"
    );
    assert_eq!(
        call(
            &screen,
            "POST",
            SETTINGS_PATH,
            &[],
            br#"{"view_only":false}"#
        )
        .status,
        401
    );
    assert!(screen.sent().is_empty());
}

// Verifies: gh #168 slice 2 - the password is stored only as a salted hash in
// credentials, never in the state bag, and never echoed in any response.
#[test]
fn the_password_lives_in_credentials_not_state_and_is_not_echoed() {
    let screen = FakeBackend::default();
    let password = "hunter2-super-secret";
    let configured = set_public_settings(
        &screen,
        &format!(r#"{{"username":"alice","password":"{password}","auth_enabled":true}}"#),
    );
    assert_eq!(configured.status, 200, "{}", body(&configured));

    let state = screen.state_bytes(SETTINGS_KEY).expect("settings state");
    let state_text = String::from_utf8_lossy(&state);
    assert!(
        !state_text.contains(password),
        "plaintext in state: {state_text}"
    );
    assert!(
        !state_text.to_lowercase().contains("sha256"),
        "hash in state: {state_text}"
    );
    let state_json: serde_json::Value = serde_json::from_slice(&state).expect("state JSON");
    assert_eq!(state_json["username"], "alice");
    assert_eq!(state_json["auth_enabled"], true);

    let stored_record = screen
        .credential(PASSWORD_CREDENTIAL)
        .expect("password hash in credentials");
    assert!(stored_record.starts_with("sha256$"), "{stored_record}");
    assert!(
        !stored_record.contains(password),
        "plaintext in credentials"
    );
    let record = webcontrol::settings::PasswordRecord::parse(&stored_record)
        .expect("credential is a password record");
    assert!(!record.hash.is_empty());
    assert!(!record.salt.is_empty());
    assert!(record.matches(password));
    assert!(!record.matches("wrong"));

    let login = call(
        &screen,
        "POST",
        LOGIN_PATH,
        &[],
        format!(r#"{{"username":"alice","password":"{password}"}}"#).as_bytes(),
    );
    assert_eq!(login.status, 200, "{}", body(&login));
    let cookie = header(&login, "set-cookie").expect("login cookie");
    let token = cookie
        .split(';')
        .next()
        .and_then(|pair| pair.split_once('='))
        .map(|(_, value)| value.to_string())
        .expect("token");
    assert!(screen.credential(SESSION_CREDENTIAL).is_some());

    for response in [
        call(&screen, "GET", SETTINGS_PATH, &[], b""),
        call(
            &screen,
            "POST",
            LOGIN_PATH,
            &[],
            br#"{"username":"alice","password":"wrong"}"#,
        ),
        login,
        call(&screen, "GET", SETTINGS_PATH, &cookie_header(&token), b""),
        call(
            &screen,
            "POST",
            SETTINGS_PATH,
            &cookie_header(&token),
            br#"{"view_only":true}"#,
        ),
    ] {
        let text = body(&response);
        assert!(!text.contains(password), "password echoed: {text}");
        let lower = text.to_lowercase();
        assert!(!lower.contains("sha256$"), "hash echoed: {text}");
    }
    let text = body(&call(
        &screen,
        "GET",
        SETTINGS_PATH,
        &cookie_header(&token),
        b"",
    ));
    assert!(text.contains("alice"));
    assert!(!text.contains(password));
    assert!(!text.contains("sha256$"));
}

// Verifies: gh #168 slice 2 - the embedded page has no external URL and shows
// the toolbar with view-only and auth controls; the login page is self-contained.
#[test]
fn the_page_script_has_no_external_urls_and_shows_the_toolbar() {
    let page = webcontrol::assets::INDEX_HTML;
    assert!(page_has_no_external_url(page), "mirror page external URL");
    assert!(page.contains("id=\"toolbar\""), "toolbar exists");
    assert!(
        page.contains("id=\"view-only\""),
        "view-only toggle in toolbar"
    );
    assert!(
        page.contains("id=\"auth-controls\""),
        "auth controls in toolbar"
    );
    assert!(
        page.contains("fetch(\"settings\""),
        "page reads/writes settings"
    );
    assert!(page.contains("fetch(\"logout\""), "page signs out");
    assert!(page.contains("Sign in") && page.contains("Sign out"));
    assert!(page.contains("fetch(\"frame\"") && page.contains("fetch(\"key\""));

    let login = webcontrol::assets::LOGIN_HTML;
    assert!(page_has_no_external_url(login), "login page external URL");
    assert!(login.contains("id=\"login-form\""));
    assert!(login.contains("type=\"password\""));
    assert!(login.contains("fetch(\"login\""));
}

// Verifies: gh #168 - the page has a toolbar auth setup form (username,
// password with new-password autocomplete, both checkboxes, Save), a hidden
// typing textarea for touch keyboards, and modified arrow/Home/End sequences.
#[test]
fn the_page_has_auth_setup_touch_typing_and_modified_named_keys() {
    let page = webcontrol::assets::INDEX_HTML;
    for needle in [
        "<details id=\"auth-settings\"",
        "type=\"password\"",
        "autocomplete=\"new-password\"",
        "require sign-in",
        "view-only visitors must sign in",
        "Save",
        "auth_enabled:",
        "view_only_requires_password",
        "<textarea id=\"typing\"",
        "autocapitalize=\"off\"",
        "autocomplete=\"off\"",
        "autocorrect=\"off\"",
        "spellcheck=\"false\"",
        "\\x1b[1;5",
        "\\x1b[1;3",
        "\\x1b[1;7",
        "keyChain",
        "window.location = \"login\"",
        "AUTH_PASSWORD.value !== \"\"",
    ] {
        assert!(page.contains(needle), "page lacks `{needle}`");
    }
    assert!(
        page.contains("TYPING.focus()") && page.contains("addEventListener(\"input\""),
        "a tap focuses the typing textarea and its input event sends the text"
    );
}

// Verifies: gh #168 - GET settings includes view_only_requires_password so the
// toolbar auth form reflects the persisted choice.
#[test]
fn the_public_settings_include_view_only_requires_password() {
    let backend = FakeBackend::default();
    let updated = set_public_settings(
        &backend,
        r#"{"username":"alice","password":"secret","auth_enabled":true,"view_only_requires_password":false}"#,
    );
    assert_eq!(updated.status, 200, "{}", body(&updated));
    let got = call(&backend, "GET", SETTINGS_PATH, &[], b"");
    assert_eq!(got.status, 200);
    assert_eq!(json(&got)["view_only_requires_password"], false);
}
