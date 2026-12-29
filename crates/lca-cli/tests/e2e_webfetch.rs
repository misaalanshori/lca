//! Gh #779: the `webfetch` extension in the real program.
//!
//! Real `lca -p`, a scripted provider, a small loopback site, and the fresh
//! `webfetch.wasm` built by `scripts/wasm-check.sh`, installed with
//! `install_component`. Without that component the file skips by name;
//! `LCA_REQUIRE_WASM=1` turns that skip into a failure (the CI leg that built it).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const MANIFEST: &str = include_str!("../../../extensions/webfetch/extension.toml");

/// The fresh component `scripts/wasm-check.sh` leaves; skip-by-name when it is
/// absent, fail when `LCA_REQUIRE_WASM` is set.
fn fresh_component(row: &str) -> Option<Vec<u8>> {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    let path = target.join("wasm32-wasip2/release/webfetch.wasm");
    if !path.is_file() {
        let reason = format!(
            "{row}: the fresh `webfetch` component build is absent, so the real-program \
             path went UNVERIFIED here. `scripts/wasm-check.sh` (or `cargo build \
             --release --target wasm32-wasip2 -p webfetch`) produces {}",
            path.display()
        );
        if std::env::var("LCA_REQUIRE_WASM").is_ok() {
            panic!("LCA_REQUIRE_WASM is set and {reason}");
        }
        eprintln!("skip: {reason}");
        return None;
    }
    Some(std::fs::read(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display())))
}

fn install(sandbox: &Sandbox, bytes: &[u8]) {
    sandbox.install_component("webfetch", MANIFEST, bytes);
}

fn page_url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

/// A tiny static HTTP site on the loopback: one page per path, body set by the
/// caller.
fn start_site(pages: Vec<(&'static str, String)>) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind site");
    let port = listener.local_addr().expect("addr").port();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]);
            let path = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");
            let body = pages
                .iter()
                .find(|(route, _)| *route == path)
                .map(|(_, body)| body.as_str())
                .unwrap_or("missing");
            seen.fetch_add(1, Ordering::SeqCst);
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
            let _ = stream.flush();
        }
    });
    (port, hits)
}

// Verifies: gh #779 - a page reaches the model as Markdown (heading, table row,
// code block) and its script does not.
#[test]
fn a_page_reaches_the_model_as_markdown() {
    let Some(component) = fresh_component("a_page_reaches_the_model_as_markdown") else {
        return;
    };
    let runtime = rt();
    let page = r#"<html><body><h1>Tokio Guide</h1><script>alert('SCRIPT_MARKER')</script><table><tr><th>Field</th><th>Value</th></tr><tr><td>runtime</td><td>Tokio</td></tr></table><pre><code>fn main() {}</code></pre></body></html>"#.to_string();
    let (port, _) = start_site(vec![("/page", page)]);
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "webfetch",
            &serde_json::json!({"url": page_url(port, "/page")}).to_string(),
        )),
        Reply::Sse(sse_text("read it")),
    ]));
    let box_ = sandbox("e2e-webfetch-page");
    install(&box_, &component);
    let out = box_.run(
        Some(&mock),
        &["--allow-host", "127.0.0.1", "-p", "read the page"],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let bodies = mock.bodies();
    assert!(bodies.len() >= 2, "two provider requests: {bodies:?}");
    let second = &bodies[1];
    assert!(
        second.contains("Tokio Guide"),
        "the heading reaches the model: {second}"
    );
    assert!(
        second.contains("| runtime | Tokio |"),
        "the table row reaches the model: {second}"
    );
    assert!(
        second.contains("fn main()"),
        "the code block reaches the model: {second}"
    );
    assert!(
        !second.contains("SCRIPT_MARKER"),
        "the page's script must not reach the model: {second}"
    );
}

// Verifies: gh #779 - a 90 KB page succeeds, which needs the manifest's fuel
// limit (gh #769 made the host honour it).
#[test]
fn a_large_page_reaches_the_model() {
    let Some(component) = fresh_component("a_large_page_reaches_the_model") else {
        return;
    };
    let runtime = rt();
    let mut page = String::from("<html><body><h1>Large Page</h1>");
    while page.len() < 90_000 {
        page.push_str(
            "<h2>Section</h2><ul><li>item one</li><li>item two</li></ul><table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td>2</td></tr></table><pre><code>x = 1</code></pre>",
        );
    }
    page.push_str("</body></html>");
    let (port, _) = start_site(vec![("/large", page)]);
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "webfetch",
            &serde_json::json!({"url": page_url(port, "/large")}).to_string(),
        )),
        Reply::Sse(sse_text("large read")),
    ]));
    let box_ = sandbox("e2e-webfetch-large");
    install(&box_, &component);
    let out = box_.run(
        Some(&mock),
        &["--allow-host", "127.0.0.1", "-p", "read the large page"],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    let bodies = mock.bodies();
    assert!(bodies.len() >= 2, "two provider requests: {bodies:?}");
    let second = &bodies[1];
    assert!(
        second.contains("Large Page"),
        "the page reached the model: {second}"
    );
    assert!(
        !second.contains("fuel budget exhausted"),
        "the manifest's limit covered the 90 KB page: {second}"
    );
}

// Verifies: gh #779 - without approval the request never leaves and the answer
// names the site. The provider is granted on 127.0.0.1; the site sits on
// 127.0.0.2 so it is a different, ungranted host.
#[test]
fn without_approval_the_answer_names_the_site() {
    let Some(component) = fresh_component("without_approval_the_answer_names_the_site") else {
        return;
    };
    let runtime = rt();
    let listener = TcpListener::bind("127.0.0.2:0").expect("bind 127.0.0.2");
    let port = listener.local_addr().expect("addr").port();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            seen.fetch_add(1, Ordering::SeqCst);
            let body = "<html><body><p>should not be read</p></body></html>";
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
        }
    });
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "webfetch",
            &serde_json::json!({"url": format!("http://127.0.0.2:{port}/secret")}).to_string(),
        )),
        Reply::Sse(sse_text("could not read")),
    ]));
    let box_ = sandbox("e2e-webfetch-no-approval");
    install(&box_, &component);
    let out = box_.run(
        Some(&mock),
        &["--allow-host", "127.0.0.1", "-p", "read the secret site"],
    );
    // Headless has nobody to ask, so the run ends as a permission exit (4);
    // what matters is that the site was never contacted and the model's tool
    // result names the site that was refused.
    assert_eq!(
        out.status.code(),
        Some(4),
        "stdout: {} stderr: {}",
        stdout(&out),
        stderr(&out)
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "no request reached the site"
    );
    let bodies = mock.bodies();
    assert!(bodies.len() >= 2, "two provider requests: {bodies:?}");
    assert!(
        bodies[1].contains("127.0.0.2"),
        "the refusal names the site the model asked for: {}",
        bodies[1]
    );
}
