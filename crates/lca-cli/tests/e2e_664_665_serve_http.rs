//! Gh #664 / #665: live serve-http activation and open-tab namespaces in a real pane.
//!
//! Every row starts the real `lca` binary in tmux, drives the real interface,
//! and speaks HTTP to the real loopback listener. The hub rows install through
//! a loopback catalog + OCI mock so the production worker/activation path runs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod common;

#[cfg(unix)]
use common::*;
#[cfg(unix)]
use std::io::{Read as _, Write as _};
#[cfg(unix)]
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
const WEB_MANIFEST: &str = include_str!("../../../extensions/webcontrol/extension.toml");
#[cfg(unix)]
const WEB_COMPONENT: &[u8] =
    include_bytes!("../../../extensions/webcontrol/fixtures/component.wasm");
#[cfg(unix)]
const PATCH_MANIFEST: &str = include_str!("../../../extensions/patch/extension.toml");
#[cfg(unix)]
const PATCH_COMPONENT: &[u8] = include_bytes!("../../../extensions/patch/fixtures/component.wasm");

/// One extension the mock catalog advertises and registry serves.
#[cfg(unix)]
#[derive(Clone)]
struct MockExtension {
    name: String,
    version: String,
    manifest: String,
    component: Vec<u8>,
    capabilities: Vec<String>,
}

#[cfg(unix)]
impl MockExtension {
    fn new(name: &str, manifest: &str, component: &[u8], capabilities: &[&str]) -> MockExtension {
        MockExtension {
            name: name.to_string(),
            version: "0.1.0".to_string(),
            manifest: manifest.to_string(),
            component: component.to_vec(),
            capabilities: capabilities.iter().map(|c| (*c).to_string()).collect(),
        }
    }
}

#[cfg(unix)]
struct OciPiece {
    name: String,
    manifest_json: Vec<u8>,
    manifest: Vec<u8>,
    component: Vec<u8>,
}

/// A loopback HTTP server serving one catalog and the OCI pieces its entries
/// point at (the real `resolve_oci` + `fetch_catalog` code paths).
#[cfg(unix)]
fn start_local_catalog(extensions: Vec<MockExtension>) -> String {
    use sha2::{Digest as _, Sha256};
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind catalog server");
    let addr = listener.local_addr().expect("catalog addr");
    let host = format!("127.0.0.1:{}", addr.port());
    let mut catalog = String::from("[version]\nformat = 1\n");
    let mut pieces: Vec<OciPiece> = Vec::new();
    for ext in &extensions {
        let config_digest = format!("sha256:{:x}", Sha256::digest(ext.manifest.as_bytes()));
        let layer_digest = format!("sha256:{:x}", Sha256::digest(&ext.component));
        let image_manifest = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {
                "mediaType": "text/plain",
                "digest": config_digest,
                "size": ext.manifest.len(),
            },
            "layers": [{
                "mediaType": "application/wasm",
                "digest": layer_digest,
                "size": ext.component.len(),
            }],
        });
        let manifest_json = serde_json::to_vec(&image_manifest).expect("manifest json");
        pieces.push(OciPiece {
            name: ext.name.clone(),
            manifest_json,
            manifest: ext.manifest.clone().into_bytes(),
            component: ext.component.clone(),
        });
        catalog.push_str(&format!(
            "\n[[extension]]\nname = \"{}\"\nversion = \"{}\"\nabi = \"0.7\"\ncategory = \"tool\"\ndescription = \"test fixture {}\"\noci_ref = \"{host}/{}:{}\"\ncapabilities = [{}]\n",
            ext.name,
            ext.version,
            ext.name,
            ext.name,
            ext.version,
            ext.capabilities
                .iter()
                .map(|cap| format!("\"{cap}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let catalog_bytes = catalog.into_bytes();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = Vec::new();
            let mut chunk = [0u8; 2048];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let text = String::from_utf8_lossy(&buf);
            let path = text
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/")
                .to_string();
            let (body, content_type): (Vec<u8>, &'static str) = if path == "/catalog.toml" {
                (catalog_bytes.clone(), "text/plain")
            } else if let Some(rest) = path.strip_prefix("/v2/") {
                let mut parts = rest.splitn(3, '/');
                let name = parts.next().unwrap_or("");
                let kind = parts.next().unwrap_or("");
                let tail = parts.next().unwrap_or("");
                match pieces.iter().find(|piece| piece.name == name) {
                    Some(piece) if kind == "manifests" => (
                        piece.manifest_json.clone(),
                        "application/vnd.oci.image.manifest.v1+json",
                    ),
                    Some(piece) if kind == "blobs" => {
                        let config_digest =
                            format!("sha256:{:x}", Sha256::digest(piece.manifest.as_slice()));
                        let layer_digest =
                            format!("sha256:{:x}", Sha256::digest(piece.component.as_slice()));
                        if tail == config_digest {
                            (piece.manifest.clone(), "text/plain")
                        } else if tail == layer_digest {
                            (piece.component.clone(), "application/wasm")
                        } else {
                            (b"not found".to_vec(), "text/plain")
                        }
                    }
                    _ => (b"not found".to_vec(), "text/plain"),
                }
            } else {
                (b"not found".to_vec(), "text/plain")
            };
            let status = if body == b"not found" {
                "404 Not Found"
            } else {
                "200 OK"
            };
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    format!("http://{host}/catalog.toml")
}

/// Seed the user config's custom catalog plus a fresh empty official cache so
/// the hub never reaches the network.
#[cfg(unix)]
fn write_catalog_config(sandbox: &Sandbox, catalog_url: &str) {
    let official =
        lca_registry::source_cache_path(&sandbox.state_dir(), &lca_registry::official_source())
            .expect("official cache path");
    std::fs::create_dir_all(official.parent().expect("cache dir")).expect("mkdir catalogs");
    std::fs::write(&official, "[version]\nformat = 1\n").expect("write official cache");
    let config = format!(
        "[[extensions.catalogs]]\nid = \"local\"\nname = \"Local catalog\"\nurl = \"{catalog_url}\"\n"
    );
    std::fs::write(sandbox.state_dir().join("config.toml"), config).expect("write user config");
}

/// Pre-install `webcontrol`, enabled or disabled for this project.
#[cfg(unix)]
fn webcontrol_sandbox(name: &str, enabled: bool) -> Sandbox {
    let sandbox = sandbox(name);
    sandbox.install_component("webcontrol", WEB_MANIFEST, WEB_COMPONENT);
    if enabled {
        sandbox.approve_loopback_net(serde_json::json!({}));
    } else {
        let project = std::fs::canonicalize(sandbox.project()).expect("canonical project");
        let grants = serde_json::json!({
            "version": 1,
            "projects": {
                project.to_string_lossy(): {
                    "trusted": true,
                    "extensions": { "webcontrol": false }
                }
            }
        });
        std::fs::create_dir_all(sandbox.state_dir()).expect("mkdir state");
        std::fs::write(
            sandbox.state_dir().join("grants.json"),
            serde_json::to_vec_pretty(&grants).expect("grants json"),
        )
        .expect("write grants");
    }
    sandbox
}

/// One HTTP request with the token in the query; returns `(status, body)`.
#[cfg(unix)]
fn http(port: u16, method: &str, path: &str, token: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect listener");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    let sep = if path.contains('?') { '&' } else { '?' };
    let request = format!(
        "{method} {path}{sep}token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("write request");
    stream.flush().expect("flush");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    let (head, body) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

/// The `(port, token)` the first `Web interface on ...` notice printed.
#[cfg(unix)]
fn endpoint(pane: &str) -> (u16, String) {
    let marker = "Web interface on http://127.0.0.1:";
    let at = pane
        .find(marker)
        .unwrap_or_else(|| panic!("the URL notice is in the pane:\n{pane}"));
    let rest = &pane[at + marker.len()..];
    let port: u16 = rest[..rest.find('/').expect("port ends at slash")]
        .parse()
        .expect("port");
    let token = rest
        .split_once("?token=")
        .expect("notice token")
        .1
        .split(|c: char| !c.is_ascii_hexdigit())
        .next()
        .expect("token")
        .to_string();
    (port, token)
}

/// All session ids the host's `/` shell links to for `webcontrol`.
#[cfg(unix)]
fn listed_sessions(port: u16, token: &str) -> Vec<String> {
    let (status, body) = http(port, "GET", "/", token, "");
    if status != 200 {
        return Vec::new();
    }
    let mut ids = Vec::new();
    for part in body.split("href=\"/").skip(1) {
        let mut segs = part.split('/');
        let session = segs.next().unwrap_or("");
        let ext = segs.next().unwrap_or("");
        if ext == "webcontrol" && !session.is_empty() && !ids.iter().any(|id| id == session) {
            ids.push(session.to_string());
        }
    }
    ids
}

#[cfg(unix)]
fn wait_until(
    session: &Tmux,
    what: &str,
    timeout: Duration,
    mut check: impl FnMut(&str) -> bool,
) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let pane = session.capture();
        if check(&pane) {
            return pane;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}:\n{pane}"
        );
        std::thread::sleep(Duration::from_millis(120));
    }
}

#[cfg(unix)]
fn wait_for_sessions(
    session: &Tmux,
    port: u16,
    token: &str,
    count: usize,
    timeout: Duration,
) -> Vec<String> {
    let deadline = Instant::now() + timeout;
    loop {
        let ids = listed_sessions(port, token);
        if ids.len() >= count {
            return ids;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} mounted sessions; got {ids:?}:\n{}",
            session.capture()
        );
        std::thread::sleep(Duration::from_millis(120));
    }
}

#[cfg(unix)]
fn frame_body(port: u16, session: &str, token: &str) -> String {
    let (status, body) = http(
        port,
        "GET",
        &format!("/{session}/webcontrol/frame"),
        token,
        "",
    );
    assert_eq!(status, 200, "frame for {session} answered {status}: {body}");
    body
}

#[cfg(unix)]
fn frame_has(port: u16, session: &str, token: &str, needle: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let body = frame_body(port, session, token);
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&body)
            && let Some(lines) = value.get("lines").and_then(|v| v.as_array())
        {
            let joined = lines
                .iter()
                .filter_map(|line| line.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if joined.contains(needle) {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Open `/ext`, move to `name`'s row, and press Enter to toggle it.
#[cfg(unix)]
fn toggle_ext(session: &Tmux, name: &str) {
    session.send(&["/ext", "Enter"]);
    wait_until(
        session,
        "the /ext manager rows",
        Duration::from_secs(15),
        |pane| pane.contains("STRATEGY") && pane.contains(name),
    );
    // Move the cursor down until the selected row names this extension.
    let selected = format!("> {name}");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let pane = session.capture();
        if pane.contains(&selected) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "could not select {name} in /ext:\n{pane}"
        );
        session.send(&["Down"]);
        std::thread::sleep(Duration::from_millis(120));
    }
    session.send(&["Enter"]);
    // Close the manager so the transcript notice is not covered by the box.
    std::thread::sleep(Duration::from_millis(120));
    session.send(&["Escape"]);
    wait_until(
        session,
        "the /ext manager to close",
        Duration::from_secs(10),
        |pane| !pane.contains("STRATEGY"),
    );
}

/// Open `/extensions`, filter to `name`, approve consent, and wait for the
/// finished install line.
#[cfg(unix)]
fn hub_install(session: &Tmux, name: &str) {
    session.send(&["/extensions", "Enter"]);
    wait_until(
        session,
        "the hub with the catalog row",
        Duration::from_secs(30),
        |pane| pane.contains("filter:") && pane.contains(name),
    );
    session.send(&[name]);
    wait_until(
        session,
        "the filtered hub row",
        Duration::from_secs(10),
        |pane| pane.contains("filter: ") && pane.contains(name) && pane.contains("> "),
    );
    session.send(&["Enter"]);
    wait_until(
        session,
        "the install consent modal",
        Duration::from_secs(10),
        |pane| pane.contains("Approve and install?"),
    );
    session.send(&["y"]);
    wait_until(
        session,
        "the finished install notice",
        Duration::from_secs(180),
        |pane| {
            pane.contains("installed ")
                && (!pane.contains("filter:") || pane.contains(&format!("{name}  ✓")))
        },
    );
}

/// Close any overlay, clear the draft, and leave cleanly.
#[cfg(unix)]
fn exit_session(session: &Tmux, _sandbox: &Sandbox) {
    // Overlays are closed by each row before this point; clear the composer
    // (which also disarms the double-escape window) and leave cleanly.
    session.send(&["C-u"]);
    std::thread::sleep(Duration::from_millis(150));
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(session, Duration::from_secs(20));
}

// Verifies: gh #665 - an open tab's mirror route survives a tab switch, keeps
// answering 200 for the session that is no longer visible, and its frame/key
// endpoints follow the visible screen and live input path.
#[cfg(unix)]
#[test]
fn a_mirror_route_for_an_open_tab_survives_a_tab_switch_and_shows_the_visible_screen() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let sandbox = webcontrol_sandbox("http-665-switch", true);
    let session = Tmux::new("http-665-switch");
    session.spawn(&sandbox, None, false, &[], &[]);
    let pane = session.wait_for(
        "Web interface on http://127.0.0.1:",
        Duration::from_secs(90),
    );
    let (port, token) = endpoint(&pane);
    session.wait_for_input_ready(Duration::from_secs(20));
    let first = wait_for_sessions(&session, port, &token, 1, Duration::from_secs(20)).remove(0);

    session.send(&["alpha-marker"]);
    session.wait_for("alpha-marker", Duration::from_secs(10));
    assert!(
        frame_has(
            port,
            &first,
            &token,
            "alpha-marker",
            Duration::from_secs(10)
        ),
        "the first tab's frame shows its own visible draft"
    );

    session.send(&["C-t"]); // second tab B
    let ids = wait_for_sessions(&session, port, &token, 2, Duration::from_secs(30));
    let second = ids
        .into_iter()
        .find(|id| id != &first)
        .expect("a second session namespace");
    session.wait_for("untitled", Duration::from_secs(10));
    session.send(&["beta-marker"]);
    session.wait_for("beta-marker", Duration::from_secs(10));

    // Both open tabs stay routable; A's mirror now shows the visible screen (B).
    let status_a = http(port, "GET", &format!("/{first}/webcontrol/"), &token, "").0;
    assert_eq!(status_a, 200, "tab A's page survives the switch to tab B");
    let status_b = http(port, "GET", &format!("/{second}/webcontrol/"), &token, "").0;
    assert_eq!(status_b, 200, "tab B's page answers");
    assert!(
        frame_has(port, &first, &token, "beta-marker", Duration::from_secs(10)),
        "tab A's frame follows the visible screen (B's rows)"
    );
    assert!(
        frame_has(
            port,
            &second,
            &token,
            "beta-marker",
            Duration::from_secs(10)
        ),
        "tab B's frame shows B's rows"
    );

    // A key posted to A's still-open mirror reaches the live input path.
    let (status, body) = http(
        port,
        "POST",
        &format!("/{first}/webcontrol/key"),
        &token,
        r#"{"data":"Z"}"#,
    );
    assert_eq!(status, 200, "key post accepted: {body}");
    assert!(
        frame_has(
            port,
            &first,
            &token,
            "beta-markerZ",
            Duration::from_secs(10)
        ),
        "the posted key reached the live composer"
    );

    // Switch back to A: both namespaces remain open and show A's visible rows.
    session.send(&["M-1"]);
    session.wait_for("alpha-marker", Duration::from_secs(10));
    assert!(
        frame_has(
            port,
            &first,
            &token,
            "alpha-marker",
            Duration::from_secs(10)
        ),
        "after switching back, the mirror shows A's screen"
    );
    let status_b = http(port, "GET", &format!("/{second}/webcontrol/"), &token, "").0;
    assert_eq!(status_b, 200, "the other open tab stays mounted");

    exit_session(&session, &sandbox);
}

// Verifies: gh #665 - closing a tab retires its namespace while the remaining
// open tab keeps serving.
#[cfg(unix)]
#[test]
fn a_closed_tabs_namespace_returns_404_and_an_open_tabs_keeps_working() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let sandbox = webcontrol_sandbox("http-665-close", true);
    let session = Tmux::new("http-665-close");
    session.spawn(&sandbox, None, false, &[], &[]);
    let pane = session.wait_for(
        "Web interface on http://127.0.0.1:",
        Duration::from_secs(90),
    );
    let (port, token) = endpoint(&pane);
    let first = wait_for_sessions(&session, port, &token, 1, Duration::from_secs(20)).remove(0);

    session.send(&["C-t"]); // empty tab B
    let ids = wait_for_sessions(&session, port, &token, 2, Duration::from_secs(30));
    let second = ids.into_iter().find(|id| id != &first).expect("tab B");
    assert_eq!(
        http(
            port,
            "GET",
            &format!("/{second}/webcontrol/frame"),
            &token,
            ""
        )
        .0,
        200
    );

    session.send(&["C-w"]); // close the empty active tab B
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = http(
            port,
            "GET",
            &format!("/{second}/webcontrol/frame"),
            &token,
            "",
        )
        .0;
        if status == 404 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "closed tab B still routed: status {status}"
        );
        std::thread::sleep(Duration::from_millis(120));
    }
    assert_eq!(
        http(
            port,
            "GET",
            &format!("/{first}/webcontrol/frame"),
            &token,
            ""
        )
        .0,
        200,
        "the remaining open tab keeps working"
    );
    exit_session(&session, &sandbox);
}

// Verifies: gh #737 - closing a background tab with its mouse `×` retires the
// namespace at once while the visible tab keeps serving.
#[cfg(unix)]
#[test]
fn closing_a_background_tab_with_the_mouse_returns_404() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let sandbox = webcontrol_sandbox("http-737-mouse-close", true);
    let session = Tmux::new("http-737-mouse-close");
    session.spawn(&sandbox, None, false, &[], &[]);
    let pane = session.wait_for(
        "Web interface on http://127.0.0.1:",
        Duration::from_secs(90),
    );
    let (port, token) = endpoint(&pane);
    session.wait_for_input_ready(Duration::from_secs(20));
    let first = wait_for_sessions(&session, port, &token, 1, Duration::from_secs(20)).remove(0);

    // Fullscreen captures the mouse so the synthesized `×` click reaches the
    // tab bar (row 0).
    session.send(&["/fullscreen", "Enter"]);
    session.wait_for("app-owned screen", Duration::from_secs(15));
    session.send(&["C-t"]); // tab B active; tab A is background
    let ids = wait_for_sessions(&session, port, &token, 2, Duration::from_secs(30));
    let second = ids.into_iter().find(|id| id != &first).expect("tab B");
    let pane = wait_until(
        &session,
        "two tab close glyphs",
        Duration::from_secs(15),
        |pane| {
            pane.lines()
                .next()
                .is_some_and(|row| row.matches('×').count() >= 2)
        },
    );
    let row = pane.lines().next().expect("tab bar row 0");
    let col = column_of(row, "×").expect("the background tab's close glyph");
    session.send_literal(&format!("\x1b[<0;{};1M", col + 1));
    session.send_literal(&format!("\x1b[<0;{};1m", col + 1));

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = http(
            port,
            "GET",
            &format!("/{first}/webcontrol/frame"),
            &token,
            "",
        )
        .0;
        if status == 404 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "closed background tab still routed: status {status}"
        );
        std::thread::sleep(Duration::from_millis(120));
    }
    assert_eq!(
        http(
            port,
            "GET",
            &format!("/{second}/webcontrol/frame"),
            &token,
            ""
        )
        .0,
        200,
        "the remaining visible tab keeps working"
    );
    exit_session(&session, &sandbox);
}

// Verifies: gh #664 - `/ext` enabling a serve-http extension starts the inert
// listener and prints the URL once, disabling 404s every route, and re-enabling
// restores them on the same listener/token without a second URL notice.
#[cfg(unix)]
#[test]
fn disabling_a_serve_http_extension_404s_every_route_and_reenabling_restores_them() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let sandbox = webcontrol_sandbox("http-664-toggle", false);
    let session = Tmux::new("http-664-toggle");
    session.spawn(&sandbox, None, false, &[], &[]);
    session.wait_for("no model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));
    assert!(
        !session.capture().contains("Web interface on"),
        "disabled behind grants: no listener notice at launch"
    );

    toggle_ext(&session, "webcontrol");
    let pane = session.wait_for(
        "Web interface on http://127.0.0.1:",
        Duration::from_secs(30),
    );
    assert!(
        pane.contains("enabled webcontrol"),
        "the toggle notice is present:\n{pane}"
    );
    let (port, token) = endpoint(&pane);
    session.wait_for_input_ready(Duration::from_secs(20));
    let sid = wait_for_sessions(&session, port, &token, 1, Duration::from_secs(20)).remove(0);
    assert_eq!(
        http(port, "GET", &format!("/{sid}/webcontrol/"), &token, "").0,
        200,
        "the route answers after /ext enable"
    );

    // Toggle back off through `/ext`.
    toggle_ext(&session, "webcontrol");
    session.wait_for("disabled webcontrol", Duration::from_secs(15));
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = http(port, "GET", &format!("/{sid}/webcontrol/"), &token, "").0;
        if status == 404 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "disabled extension route stayed {status}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // `/reload` after the disable keeps the persisted disablement, the bound
    // listener and its token: the route stays 404 and no second URL prints.
    session.send(&["/reload", "Enter"]);
    session.wait_for("reloaded:", Duration::from_secs(30));
    assert_eq!(
        http(port, "GET", &format!("/{sid}/webcontrol/"), &token, "").0,
        404,
        "reload re-applies persisted disablement and keeps the route 404"
    );
    let reloaded = session.wait_settled_for("reloaded:", Duration::from_secs(5));
    assert_eq!(
        reloaded
            .matches("Web interface on http://127.0.0.1:")
            .count(),
        1,
        "a running listener is not re-announced by reload:\n{reloaded}"
    );

    // Toggle back on: same listener/token, no second URL notice.
    toggle_ext(&session, "webcontrol");
    session.wait_for("enabled webcontrol", Duration::from_secs(15));
    assert_eq!(
        http(port, "GET", &format!("/{sid}/webcontrol/"), &token, "").0,
        200,
        "re-enable restored the route on the same listener/token"
    );
    let after = session.wait_settled_for("enabled webcontrol", Duration::from_secs(5));
    assert_eq!(
        after.matches("Web interface on").count(),
        1,
        "the URL notice printed once across the toggle:\n{after}"
    );
    exit_session(&session, &sandbox);
}

// Verifies: gh #664 - a hub install of webcontrol from a session launched with
// no serve-http extension rebuilds the live registry, starts the listener,
// prints the URL notice once, and serves the page without a restart or /reload.
#[cfg(unix)]
#[test]
fn enabling_or_installing_a_serve_http_extension_mid_session_starts_the_listener_and_prints_the_url_once()
 {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let sandbox = sandbox("http-664-hub-install");
    sandbox.approve_loopback_net(serde_json::json!({}));
    let catalog_url = start_local_catalog(vec![MockExtension::new(
        "webcontrol",
        WEB_MANIFEST,
        WEB_COMPONENT,
        &["serve-http", "screen", "credentials"],
    )]);
    write_catalog_config(&sandbox, &catalog_url);
    let session = Tmux::new("http-664-hub-install");
    session.spawn(&sandbox, None, false, &[], &[]);
    session.wait_for("no model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));
    assert!(!session.capture().contains("Web interface on"));

    hub_install(&session, "webcontrol");
    let pane = session.wait_for(
        "Web interface on http://127.0.0.1:",
        Duration::from_secs(30),
    );
    assert_eq!(
        pane.matches("Web interface on http://127.0.0.1:").count(),
        1,
        "the URL notice is printed once:\n{pane}"
    );
    let (port, token) = endpoint(&pane);
    let sid = wait_for_sessions(&session, port, &token, 1, Duration::from_secs(20)).remove(0);
    let (status, body) = http(port, "GET", &format!("/{sid}/webcontrol/"), &token, "");
    assert_eq!(
        status, 200,
        "the installed extension's page answers: {body}"
    );
    assert!(
        body.contains("id=\"screen\""),
        "the mirror page served: {body}"
    );

    // The open hub row flipped to installed: Enter must not reopen consent.
    assert!(
        session.capture().contains("webcontrol  ✓"),
        "the open hub row flipped to installed"
    );
    session.send(&["Enter"]);
    std::thread::sleep(Duration::from_millis(250));
    session.send(&["Escape"]);
    wait_until(
        &session,
        "the hub to close",
        Duration::from_secs(15),
        |pane| !pane.contains("filter:"),
    );
    wait_until(
        &session,
        "the already-installed notice",
        Duration::from_secs(15),
        |pane| pane.contains("is already installed"),
    );
    assert!(!session.capture().contains("Approve and install?"));

    exit_session(&session, &sandbox);
}

// Verifies: gh #664 - a hub install of a non-serve extension makes its tool and
// command live in the running session and flips the open hub row installed.
#[cfg(unix)]
#[test]
fn installing_a_non_serve_extension_mid_session_makes_its_tools_live_and_flips_the_hub_row() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let runtime = rt();
    let patch_args = serde_json::to_string(&serde_json::json!({
        "patch_text": "*** Begin Patch\n*** Add File: b.txt\n+new from patch\n*** End Patch"
    }))
    .expect("patch args json");
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("patch", &patch_args)),
        Reply::Sse(sse_text("patched live")),
    ]));
    let sandbox = sandbox("http-664-hub-tool");
    sandbox.approve_loopback_net(serde_json::json!({}));
    let catalog_url = start_local_catalog(vec![MockExtension::new(
        "patch",
        PATCH_MANIFEST,
        PATCH_COMPONENT,
        &["fs"],
    )]);
    write_catalog_config(&sandbox, &catalog_url);

    let session = Tmux::new("http-664-hub-tool");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("openai-compatible/test-model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));

    hub_install(&session, "patch");
    assert!(
        session.capture().contains("patch  ✓"),
        "the open hub row flipped to installed"
    );

    // The open hub row flipped: Enter on it says already installed, not consent.
    session.send(&["Enter"]);
    std::thread::sleep(Duration::from_millis(250));
    session.send(&["Escape"]);
    wait_until(
        &session,
        "the hub to close",
        Duration::from_secs(15),
        |pane| !pane.contains("filter:"),
    );
    wait_until(
        &session,
        "the already-installed notice",
        Duration::from_secs(15),
        |pane| pane.contains("is already installed"),
    );
    assert!(!session.capture().contains("Approve and install?"));

    // The hub is closed; send the prompt that needs the freshly installed tool.
    session.send(&["C-u"]);
    std::thread::sleep(Duration::from_millis(100));
    session.send(&["add b.txt", "Enter"]);
    session.wait_for("patched live", Duration::from_secs(45));
    session.wait_settled_for("done", Duration::from_secs(20));
    let created = std::fs::read_to_string(sandbox.project().join("b.txt")).unwrap_or_else(|err| {
        panic!(
            "the newly installed patch tool wrote b.txt: {err}\n{}",
            session.capture_with_history()
        )
    });
    assert_eq!(created, "new from patch\n");

    exit_session(&session, &sandbox);
}

// Verifies: gh #664 - `/reload` rebuilds the registry from disk and starts an
// inert listener when a `serve-http` extension appears on disk mid-session.
#[cfg(unix)]
#[test]
fn reload_picks_up_a_newly_installed_serve_http_extension_and_starts_the_listener() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let sandbox = sandbox("http-664-reload-start");
    sandbox.approve_loopback_net(serde_json::json!({}));
    let session = Tmux::new("http-664-reload-start");
    session.spawn(&sandbox, None, false, &[], &[]);
    session.wait_for("no model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));
    assert!(!session.capture().contains("Web interface on"));

    // A package lands in the install tree while the session is running (the
    // CLI path another process would take); `/reload` must pick it up live.
    sandbox.install_component("webcontrol", WEB_MANIFEST, WEB_COMPONENT);
    session.send(&["/reload", "Enter"]);
    let pane = session.wait_for(
        "Web interface on http://127.0.0.1:",
        Duration::from_secs(30),
    );
    let (port, token) = endpoint(&pane);
    let sid = wait_for_sessions(&session, port, &token, 1, Duration::from_secs(20)).remove(0);
    let (status, body) = http(port, "GET", &format!("/{sid}/webcontrol/"), &token, "");
    assert_eq!(status, 200, "the reloaded extension's page answers: {body}");
    assert!(body.contains("id=\"screen\""), "{body}");
    exit_session(&session, &sandbox);
}

#[cfg(unix)]
fn seed_codex_ready(sandbox: &Sandbox, mock: &Mock) {
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs()
        + 3600;
    sandbox.write_credentials(
        "codex",
        serde_json::json!({
            "access": "seeded-token",
            "expires": expires.to_string(),
            "account_id": "seeded-account",
            "api_base": mock.url(),
        }),
    );
}

#[cfg(unix)]
fn write_provider_and_catalog_config(sandbox: &Sandbox, catalog_url: &str) {
    write_catalog_config(sandbox, catalog_url);
    std::fs::write(
        sandbox.state_dir().join("config.toml"),
        format!(
            "provider = \"openai-compatible\"\nmodel = \"test-model\"\n\n[[extensions.catalogs]]\nid = \"local\"\nname = \"Local catalog\"\nurl = \"{catalog_url}\"\n"
        ),
    )
    .expect("write user config");
}

#[cfg(unix)]
fn model_changes(log: &str) -> Vec<(Option<String>, String, String)> {
    log.lines()
        .filter(|line| line.contains(r#""t":"model-change""#))
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .map(|change| {
            (
                change
                    .get("from")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                change
                    .get("to")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                change
                    .get("provider")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
            )
        })
        .collect()
}

// Verifies: gh #725 - a hub install keeps the provider and model picked from
// another provider in the running session, prints no provider change, and
// appends no extra model-change record.
#[cfg(unix)]
#[test]
fn a_hub_install_keeps_the_picked_provider() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(Vec::new()));
    let sandbox = sandbox("http-725-hub-provider");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component("codex", CODEX_MANIFEST, CODEX_COMPONENT);
    seed_codex_ready(&sandbox, &mock);
    let catalog_url = start_local_catalog(vec![MockExtension::new(
        "webcontrol",
        WEB_MANIFEST,
        WEB_COMPONENT,
        &["serve-http", "screen", "credentials"],
    )]);
    write_provider_and_catalog_config(&sandbox, &catalog_url);

    let session = Tmux::new("http-725-hub-provider");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("openai-compatible/test-model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));
    session.send(&["/model gpt-5.4-mini", "Enter"]);
    session.wait_for(
        "model for this session: codex/gpt-5.4-mini",
        Duration::from_secs(15),
    );

    hub_install(&session, "webcontrol");
    let pane = session.capture_with_history();
    assert!(
        pane.contains("codex/gpt-5.4-mini"),
        "the session stayed on the picked provider/model:\n{pane}"
    );
    assert!(
        !pane.contains("provider/model: codex/gpt-5.4-mini ->"),
        "an install that changes nothing prints no provider change:\n{pane}"
    );

    session.send(&["Escape"]);
    wait_until(
        &session,
        "the hub to close",
        Duration::from_secs(15),
        |pane| !pane.contains("filter:"),
    );
    exit_session(&session, &sandbox);
    let log = wait_for_session_end(&sandbox.state_dir(), Duration::from_secs(15));
    let changes = model_changes(&log);
    assert_eq!(
        changes,
        vec![(
            Some("test-model".to_string()),
            "gpt-5.4-mini".to_string(),
            "codex".to_string()
        )],
        "the install appended no second model-change record"
    );
}

// Verifies: gh #725 - a setting switched in `/settings` while a hub install is
// still loading stays in force when the rebuld swaps, so the next turn's edit
// without a read is refused.
#[cfg(unix)]
#[test]
fn a_setting_changed_during_an_install_stays_in_force() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let runtime = rt();
    let edit_args = serde_json::to_string(&serde_json::json!({
        "path": "note.txt",
        "edits": [{"oldText": "old", "newText": "new"}]
    }))
    .expect("edit args json");
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("edit", &edit_args)),
        Reply::Sse(sse_text("edit finished")),
    ]));
    let sandbox = sandbox("http-725-settings-install");
    sandbox.approve_loopback_net(serde_json::json!({}));
    std::fs::write(sandbox.project().join("note.txt"), "old\n").expect("seed note");
    let catalog_url = start_local_catalog(vec![MockExtension::new(
        "webcontrol",
        WEB_MANIFEST,
        WEB_COMPONENT,
        &["serve-http", "screen", "credentials"],
    )]);
    write_catalog_config(&sandbox, &catalog_url);

    let session = Tmux::new("http-725-settings-install");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("openai-compatible/test-model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["/extensions", "Enter"]);
    wait_until(
        &session,
        "the hub with the catalog row",
        Duration::from_secs(30),
        |pane| pane.contains("filter:") && pane.contains("webcontrol"),
    );
    session.send(&["webcontrol"]);
    wait_until(
        &session,
        "the filtered hub row",
        Duration::from_secs(10),
        |pane| pane.contains("filter: ") && pane.contains("webcontrol") && pane.contains("> "),
    );
    session.send(&["Enter"]);
    wait_until(
        &session,
        "the install consent modal",
        Duration::from_secs(10),
        |pane| pane.contains("Approve and install?"),
    );
    session.send(&["y"]);
    wait_until(
        &session,
        "the consent modal to close",
        Duration::from_secs(10),
        |pane| !pane.contains("Approve and install?"),
    );
    session.send(&["Escape"]);
    wait_until(
        &session,
        "the hub to close",
        Duration::from_secs(10),
        |pane| !pane.contains("filter:"),
    );

    session.send(&["/settings", "Enter"]);
    session.wait_for("key = value [source]", Duration::from_secs(20));
    session.send_literal("Edit needs read");
    let row = session.wait_for("> Edit needs read = ", Duration::from_secs(20));
    assert!(
        row.contains("> Edit needs read = off"),
        "the setting starts off:\n{row}"
    );
    session.send(&["Enter"]);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let pane = session.capture();
        if pane
            .lines()
            .any(|line| line.contains("> Edit needs read = on") && line.contains("user file"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the setting did not turn on in /settings:\n{pane}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    session.send(&["Escape"]);
    session.wait_for_gone("search: ", Duration::from_secs(15));
    session.send(&["Escape"]);
    session.wait_for_gone("key = value [source]", Duration::from_secs(15));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.wait_for("installed webcontrol", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));
    session.send(&["edit note", "Enter"]);
    session.wait_for("edit finished", Duration::from_secs(30));
    session.wait_settled_for("edit finished", Duration::from_secs(20));

    let content = std::fs::read_to_string(sandbox.project().join("note.txt")).expect("note");
    assert_eq!(
        content, "old\n",
        "the edit without a read was refused after the install"
    );
    exit_session(&session, &sandbox);
    let log_path = find_session_log(&sandbox.state_dir()).expect("session log");
    let log = std::fs::read_to_string(&log_path).expect("read log");
    assert!(
        log.contains("Read it again before editing"),
        "the tool result names the read-before-edit rule:\n{log}"
    );
}
