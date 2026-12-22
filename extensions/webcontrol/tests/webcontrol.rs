//! Unit rows for the shared browser-mirror page and HTTP handler (gh #168).
//!
//! Every row drives an in-memory `ScreenAccess` so the status mapping, the
//! frame JSON shape with ANSI SGR kept, and the key forwarding are observable
//! without a WASM runtime.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::Mutex;

use webcontrol::Frame;
use webcontrol::http::{FRAME_PATH, KEY_PATH, ScreenAccess, ScreenError, handle_http};

#[derive(Default)]
struct FakeScreen {
    frame: Mutex<Option<Frame>>,
    error: Mutex<Option<ScreenError>>,
    sent: Mutex<Vec<String>>,
}

impl FakeScreen {
    fn with_frame(frame: Frame) -> FakeScreen {
        FakeScreen {
            frame: Mutex::new(Some(frame)),
            error: Mutex::new(None),
            sent: Mutex::new(Vec::new()),
        }
    }

    fn failing(err: ScreenError) -> FakeScreen {
        FakeScreen {
            frame: Mutex::new(None),
            error: Mutex::new(Some(err)),
            sent: Mutex::new(Vec::new()),
        }
    }

    fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }
}

impl ScreenAccess for FakeScreen {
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

fn body(response: &webcontrol::http::HttpResponse) -> String {
    String::from_utf8_lossy(&response.body).into_owned()
}

fn json(response: &webcontrol::http::HttpResponse) -> serde_json::Value {
    serde_json::from_slice(&response.body).expect("JSON body")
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
    let screen = FakeScreen::with_frame(frame.clone());

    let html = handle_http(&screen, "GET", "/", b"");
    assert_eq!(html.status, 200);
    assert_eq!(
        html.headers
            .iter()
            .find(|(name, _)| name == "content-type")
            .map(|(_, value)| value.as_str()),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(
        html.headers
            .iter()
            .find(|(name, _)| name == "cache-control")
            .map(|(_, value)| value.as_str()),
        Some("no-store")
    );
    let page = body(&html);
    assert!(page.contains("<!doctype html>"), "{page}");
    assert!(page.contains("id=\"screen\""), "page paints the screen");
    assert!(
        page.contains("fetch(\"frame\"") && page.contains("fetch(\"key\""),
        "relative fetches only: {page}"
    );
    assert!(page_has_no_external_url(&page), "no external URL in page");
    assert_eq!(body(&handle_http(&screen, "GET", "/index.html", b"")), page);
    assert_eq!(handle_http(&screen, "GET", "/favicon.ico", b"").status, 204);

    let frame_response = handle_http(&screen, "GET", FRAME_PATH, b"");
    assert_eq!(frame_response.status, 200);
    assert_eq!(
        frame_response
            .headers
            .iter()
            .find(|(name, _)| name == "cache-control")
            .map(|(_, value)| value.as_str()),
        Some("no-store")
    );
    let value = json(&frame_response);
    assert_eq!(value["cols"], 80);
    assert_eq!(value["rows"], 2);
    assert_eq!(
        value["lines"],
        serde_json::json!(["\u{1b}[31mred\u{1b}[39m alert", "  padded row"])
    );

    let key = handle_http(&screen, "POST", KEY_PATH, br#"{"data":"\u0003"}"#);
    assert_eq!(key.status, 200);
    assert_eq!(json(&key), serde_json::json!({ "ok": true }));
    assert_eq!(screen.sent(), vec!["\u{3}"]);

    assert_eq!(handle_http(&screen, "GET", "/missing", b"").status, 404);
    assert_eq!(handle_http(&screen, "POST", "/", b"").status, 405);
    assert_eq!(
        handle_http(&screen, "GET", "/index.html?x", b"").status,
        404
    );
    assert_eq!(handle_http(&screen, "GET", KEY_PATH, b"").status, 405);
    assert_eq!(handle_http(&screen, "POST", FRAME_PATH, b"").status, 405);
    assert_eq!(
        handle_http(&screen, "POST", "/favicon.ico", b"").status,
        404
    );
}

// Verifies: gh #168 - the Termux-style key bar has ESC, TAB, latching CTRL and
// ALT, arrows and | / ~ -, and the page-level view-only gate stops key POSTs
// (defaulting from the `view_only` query parameter) without any server state.
#[test]
fn the_page_key_bar_has_the_required_keys_and_a_view_only_gate() {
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
        "view-only toggle exists and reads the view_only param"
    );
    let gate = page
        .find("if (!data || VIEW_ONLY.checked) {")
        .expect("postKey checks the view-only flag before any fetch");
    let fetch = page.find("fetch(\"key\"").expect("key POST fetch exists");
    assert!(gate < fetch, "the view-only gate runs before the key POST");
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
    let empty = FakeScreen::default();
    let response = handle_http(&empty, "GET", FRAME_PATH, b"");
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
        let screen = FakeScreen::failing(err);
        let frame = handle_http(&screen, "GET", FRAME_PATH, b"");
        assert_eq!(frame.status, status, "frame status for {}", body(&frame));
        assert_eq!(json(&frame)["ok"], false);
        let key = handle_http(&screen, "POST", KEY_PATH, br#"{"data":"x"}"#);
        assert_eq!(key.status, status, "key status for {}", body(&key));
        assert_eq!(json(&key)["ok"], false);
        assert!(
            screen.sent().is_empty(),
            "refused keys never reach the seam"
        );
    }

    let screen = FakeScreen::with_frame(Frame::default());
    assert_eq!(
        handle_http(&screen, "POST", KEY_PATH, b"not json").status,
        400
    );
    assert_eq!(handle_http(&screen, "POST", KEY_PATH, b"{}").status, 400);
    assert_eq!(
        handle_http(&screen, "POST", KEY_PATH, br#"{"data":7}"#).status,
        400
    );
    let huge = vec![b'x'; webcontrol::http::MAX_KEY_BODY_BYTES + 1];
    assert_eq!(handle_http(&screen, "POST", KEY_PATH, &huge).status, 413);
    assert!(screen.sent().is_empty());
}
