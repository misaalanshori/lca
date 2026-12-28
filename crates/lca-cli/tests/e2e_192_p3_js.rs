//! Gh #192 P3 on a real terminal: an untrusted project's `.js` extension is
//! absent from `/js`; a mid-session `/trust` loads it live so `/js` lists and
//! invokes `/js demo.hello`; revoking trust hides it again. The unit rows in
//! `extensions/js-host/tests/p3.rs` pin the loader, trust gate, factories,
//! collisions, hooks and dialogs; this is the shipped pane receipt for trust +
//! `/js`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
const SCRIPT: &str = r#"export default function (lca) {
  lca.registerCommand("hello", {
    description: "say hello",
    handler: function (args) { return "js says hello " + (args || "world"); }
  });
  lca.registerTool({
    name: "ping",
    description: "replies pong",
    parameters: { type: "object", properties: {} },
    async execute() { return "pong from the js extension"; }
  });
}
"#;

/// Grant the loopback mock host without trusting the project, so trust is the
/// variable under test (`--no-approve` also suppresses the startup prompt).
#[cfg(unix)]
fn consent_loopback_only(sandbox: &Sandbox) {
    let project = std::fs::canonicalize(sandbox.project()).expect("canonical project");
    let grants = serde_json::json!({
        "version": 1,
        "projects": { project.to_string_lossy(): { "net_patterns": ["127.0.0.1"] } },
    });
    std::fs::create_dir_all(sandbox.state_dir()).expect("mkdir lca");
    std::fs::write(
        sandbox.state_dir().join("grants.json"),
        serde_json::to_vec_pretty(&grants).expect("grants serialize"),
    )
    .expect("write grants");
}

#[cfg(unix)]
fn wait_history_count(
    session: &Tmux,
    needle: &str,
    count: usize,
    timeout: std::time::Duration,
) -> String {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let history = session.capture_with_history();
        if history.matches(needle).count() >= count {
            return history;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "`{needle}` never appeared {count} time(s) in history:\n{history}"
        );
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}

// Verifies: gh #192 P3 row's real-pane receipt - untrusted hides the project
// script from `/js`, `/trust` loads it without a restart (listing and
// invocation), and revoking trust unloads it again.
#[cfg(unix)]
#[test]
fn a_real_pane_trusts_and_runs_a_js_extension_and_its_slash_command() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("ok"))]));
    let sandbox = sandbox("p3-js-192");
    sandbox.install_component(
        "js-host",
        include_str!("../../../extensions/js-host/extension.toml"),
        include_bytes!("../../../extensions/js-host/fixtures/component.wasm"),
    );
    let script = sandbox.project().join(".lca/extensions/js-host/demo.js");
    std::fs::create_dir_all(script.parent().expect("script dir")).expect("mkdir");
    std::fs::write(&script, SCRIPT).expect("write demo.js");
    consent_loopback_only(&sandbox);

    let session = Tmux::new("gh192-p3-js");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--no-approve"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(90),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(30));

    // Untrusted: the project script is not loaded, so `/js` lists nothing.
    session.send(&["/js", "Enter"]);
    let pane = session.wait_for(
        "no JS commands registered",
        std::time::Duration::from_secs(30),
    );
    assert!(
        !pane.contains("demo.hello"),
        "the untrusted project script must not be listed:\n{pane}"
    );

    // Trust mid-session (remember): trust_apply rebuilds the registry so js-host
    // loads the project `.js` live.
    session.send(&["/trust", "Enter"]);
    session.wait_for(
        "Trust this project (remember)",
        std::time::Duration::from_secs(15),
    );
    session.send(&["Enter"]);
    session.wait_for_gone("Trust this project", std::time::Duration::from_secs(90));
    session.wait_for_input_ready(std::time::Duration::from_secs(120));

    session.send(&["/js", "Enter"]);
    let pane = session.wait_for("demo.hello", std::time::Duration::from_secs(30));
    assert!(pane.contains("say hello"), "the command listing:\n{pane}");
    session.send(&["/js demo.hello there", "Enter"]);
    session.wait_for("js says hello there", std::time::Duration::from_secs(30));

    // Revoke trust (remember): reload hides the project script again. The
    // second "no JS commands registered" is the fresh listing.
    session.send(&["/trust", "Enter"]);
    session.wait_for(
        "Trust this project (remember)",
        std::time::Duration::from_secs(15),
    );
    for _ in 0..2 {
        session.send(&["Down"]);
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    session.send(&["Enter"]);
    session.wait_for_gone("Trust this project", std::time::Duration::from_secs(90));
    session.wait_for_input_ready(std::time::Duration::from_secs(120));
    session.send(&["/js", "Enter"]);
    let history = wait_history_count(
        &session,
        "no JS commands registered",
        2,
        std::time::Duration::from_secs(30),
    );
    let last_empty = history
        .rfind("no JS commands registered")
        .expect("the second empty listing");
    assert!(
        !history[last_empty..].contains("demo.hello"),
        "revocation unloaded the project script from `/js`:\n{}",
        &history[last_empty..]
    );

    session.wait_for_input_ready(std::time::Duration::from_secs(30));
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(30));
}
