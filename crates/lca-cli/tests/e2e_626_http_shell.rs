//! Gh #626: the built-in web interface **in a real pane, driven like a browser**.
//!
//! Two defects, one run, because they share the surface a user actually touches:
//!
//! - the notice prints `http://127.0.0.1:<port>/?token=…`, and `/` used to answer
//!   `404` while a page's CSS/JS answered `401` - so the product's own link opened
//!   nothing;
//! - the listener mounted a **snapshot** of the registry and the session taken at
//!   startup, so `/clone` (or `/resume`, `/fork`, `/new`, `/reload`, an `/ext`
//!   disable) left it serving `404` for the session the user was in, and stale
//!   WASM instances for the ones it had.
//!
//! The rows below the pane assert the same properties directly
//! (`session_http::live_mount_rows`); this one is the receipt: the real binary,
//! the real notice, the real extension, and HTTP requests made the way a browser
//! makes them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failing assertion.
mod common;

#[cfg(unix)]
use common::*;

/// One HTTP GET on loopback, the shape a browser sends after the shell set the
/// cookie: no token in the URL, the cookie on the request.
#[cfg(unix)]
fn get(port: u16, path: &str, cookie: Option<&str>) -> (u16, String, String) {
    use std::io::{Read as _, Write as _};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .expect("timeout");
    let cookie_line = cookie
        .map(|value| format!("Cookie: {value}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{cookie_line}Connection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).expect("write");
    stream.flush().expect("flush");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read");
    let (head, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_string(), body.to_string())
}

/// The `set-cookie` value in a response head.
#[cfg(unix)]
fn set_cookie(head: &str) -> Option<String> {
    head.lines()
        .find(|line| line.to_ascii_lowercase().starts_with("set-cookie:"))
        .map(|line| line.split_once(':').expect("a header").1.trim().to_string())
}

/// The `(port, token)` the pane's notice printed.
#[cfg(unix)]
fn endpoint(pane: &str) -> (u16, String) {
    let at = pane
        .find("Web interface on http://127.0.0.1:")
        .unwrap_or_else(|| panic!("the notice is in the pane:\n{pane}"));
    let rest = &pane[at + "Web interface on http://127.0.0.1:".len()..];
    let port: u16 = rest[..rest.find('/').expect("a port ends at the slash")]
        .parse()
        .expect("a port");
    let token = rest
        .split_once("?token=")
        .expect("the notice carries the token")
        .1
        .split(|c: char| !c.is_ascii_hexdigit())
        .next()
        .expect("a token")
        .to_string();
    (port, token)
}

/// The mount path the shell lists for `extension` in session `session`.
#[cfg(unix)]
fn shell_lists(body: &str, session: &str, extension: &str) -> bool {
    body.contains(&format!("href=\"/{session}/{extension}/\""))
}

/// The session id of the first **mount** link the shell lists.
///
/// The shell links its own assets first (`/assets/...`), so a plain "first href"
/// answers `assets` - which is how this row failed its first time.
#[cfg(unix)]
fn mount_session(shell: &str) -> Option<String> {
    shell
        .split("href=\"/")
        // The first element is the text *before* the first `href`, not a link.
        .skip(1)
        .filter(|rest| !rest.starts_with("assets/"))
        .find_map(|rest| rest.split('/').next())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

// Verifies: gh #626 defects 3 and 4, end to end - **the notice's URL opens a
// page, the page loads its own assets, and a session switch is served without a
// restart.**
//
// The extension is the conformance probe (the only in-tree one that declares
// `serve-http`), so the mount is real and its answer names the **stripped** path
// it received: a host that passed the prefix through would fail here rather than
// in a unit test.
#[cfg(unix)]
#[test]
fn the_web_interface_serves_its_shell_and_follows_a_session_switch() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text_with_usage(
        "hello", 20, 0,
    ))]));
    let sandbox = sandbox("http-shell-626");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component(
        "conformance",
        include_str!("../../../extensions/conformance/extension.toml"),
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm"),
    );

    let session = Tmux::new("http-shell");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    // One turn first: a session is *pending* until a record lands, and `/clone`
    // duplicates a log - so the switch this row needs a directory for is only
    // possible after the first message.
    session.send(&["say hello", "Enter"]);
    session.wait_for("hello", std::time::Duration::from_secs(30));
    // The turn must *settle*: a switch while one runs is refused by design
    // ("finish or cancel it before switching"), which is what `/clone` below hit.
    session.wait_settled_for("done", std::time::Duration::from_secs(25));
    let pane = session.wait_for(
        "Web interface on http://127.0.0.1:",
        std::time::Duration::from_secs(30),
    );
    let (port, token) = endpoint(&pane);

    // (1) The URL the notice prints, opened the way a browser opens it.
    let (status, head, shell) = get(port, &format!("/?token={token}"), None);
    assert_eq!(status, 200, "the shell is served: {shell}");
    // The shell's own assets: no token in their URLs, the cookie on the request.
    let cookie = set_cookie(&head).expect("the shell sets the token cookie");
    for asset in ["/assets/shell.css", "/assets/shell.js"] {
        let (status, _, _) = get(port, asset, Some(&cookie));
        assert_eq!(status, 200, "{asset} loads with the cookie alone");
        let (status, _, _) = get(port, asset, None);
        assert_eq!(status, 401, "{asset} without the cookie is unauthorized");
    }
    // The shell lists the mounted namespace, and the session id comes from it.
    let listed = mount_session(&shell).expect("the shell links to the mount");
    assert!(
        shell_lists(&shell, &listed, "conformance"),
        "the shell lists {listed}/conformance/: {shell}"
    );

    // (2) The extension's own page, with the cookie only.
    let page = format!("/{listed}/conformance/index.html");
    let (status, _, body) = get(port, &page, Some(&cookie));
    assert_eq!(status, 200, "the mounted page answers: {body}");
    assert!(
        body.contains("stripped=/index.html"),
        "the handler saw the stripped path: {body}"
    );

    // (3) A session switch - `/clone` duplicates the tip and switches - must be
    // served on the next request, with no restart and no stale 404.
    session.send(&["/clone web-626", "Enter"]);
    session.wait_settled_for("done", std::time::Duration::from_secs(20));
    // Poll the shell until it lists a *different* session: the switch is the
    // event, so the wait is on the observable, not on a sleep.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let fresh = loop {
        let (status, _, shell) = get(port, &format!("/?token={token}"), None);
        let id = mount_session(&shell);
        if status == 200
            && let Some(id) = id
            && id != listed
        {
            break id;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the shell lists the new session after /clone:\n{}",
            session.capture_with_history()
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let (status, _, body) = get(
        port,
        &format!("/{fresh}/conformance/index.html"),
        Some(&cookie),
    );
    assert_eq!(
        status, 200,
        "the new session's route is served without a restart: {body}"
    );
    let (status, _, _) = get(port, &page, Some(&cookie));
    assert_eq!(
        status, 404,
        "the session we left is no longer served (a stale tab must not reach it)"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}
