//! Gh #724: extension enablement survives `/reload` and hub installs in a real
//! pane (split from `e2e_664_665_serve_http.rs` at the line ceiling).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(unix)]
use super::*;

// Verifies: gh #724 - disabling in `/ext` then `/reload` keeps the extension
// off: its route is 404 and no second URL notice prints.
#[cfg(unix)]
#[test]
fn an_extension_disabled_in_ext_stays_off_after_reload() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let sandbox = webcontrol_sandbox("http-724-reload", true);
    let session = Tmux::new("http-724-reload");
    session.spawn(&sandbox, None, false, &[], &[]);
    session.wait_for("no model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));
    let pane = session.wait_for(
        "Web interface on http://127.0.0.1:",
        Duration::from_secs(30),
    );
    let (port, token) = endpoint(&pane);
    let sid = wait_for_sessions(&session, port, &token, 1, Duration::from_secs(20)).remove(0);
    assert_eq!(
        http(port, "GET", &format!("/{sid}/webcontrol/"), &token, "").0,
        200,
        "webcontrol answers while enabled"
    );

    toggle_ext(&session, "webcontrol");
    session.wait_for("disabled webcontrol", Duration::from_secs(15));
    session.send(&["/reload", "Enter"]);
    session.wait_for("reloaded:", Duration::from_secs(30));
    let reloaded = session.wait_settled_for("reloaded:", Duration::from_secs(5));
    assert_eq!(
        http(port, "GET", &format!("/{sid}/webcontrol/"), &token, "").0,
        404,
        "the reload kept the extension disabled:\n{reloaded}"
    );
    assert_eq!(
        reloaded
            .matches("Web interface on http://127.0.0.1:")
            .count(),
        1,
        "the disabled extension was not re-announced:\n{reloaded}"
    );
    exit_session(&session, &sandbox);
}

// Verifies: gh #724 - installing another extension from the hub does not
// revive one that `/ext` disabled.
#[cfg(unix)]
#[test]
fn a_hub_install_does_not_revive_a_disabled_extension() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let sandbox = webcontrol_sandbox("http-724-hub-install", true);
    let catalog_url = start_local_catalog(vec![MockExtension::new(
        "patch",
        PATCH_MANIFEST,
        PATCH_COMPONENT,
        &["fs"],
    )]);
    write_catalog_config(&sandbox, &catalog_url);
    let session = Tmux::new("http-724-hub-install");
    session.spawn(&sandbox, None, false, &[], &[]);
    session.wait_for("no model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));
    let pane = session.wait_for(
        "Web interface on http://127.0.0.1:",
        Duration::from_secs(30),
    );
    let (port, token) = endpoint(&pane);
    let sid = wait_for_sessions(&session, port, &token, 1, Duration::from_secs(20)).remove(0);

    toggle_ext(&session, "webcontrol");
    session.wait_for("disabled webcontrol", Duration::from_secs(15));
    hub_install(&session, "patch");
    let after = session.wait_settled_for("installed patch", Duration::from_secs(10));
    assert_eq!(
        http(port, "GET", &format!("/{sid}/webcontrol/"), &token, "").0,
        404,
        "the hub install did not revive the disabled extension:\n{after}"
    );
    session.send(&["Escape"]);
    wait_until(
        &session,
        "the hub to close",
        Duration::from_secs(15),
        |pane| !pane.contains("filter:"),
    );
    exit_session(&session, &sandbox);
}

// Verifies: gh #724 - a disable from another terminal takes effect at the next
// `/reload` in a running session.
#[cfg(unix)]
#[test]
fn a_disable_from_another_terminal_takes_effect_at_reload() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let sandbox = webcontrol_sandbox("http-724-other-terminal", true);
    let session = Tmux::new("http-724-other-terminal");
    session.spawn(&sandbox, None, false, &[], &[]);
    session.wait_for("no model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));
    let pane = session.wait_for(
        "Web interface on http://127.0.0.1:",
        Duration::from_secs(30),
    );
    let (port, token) = endpoint(&pane);
    let sid = wait_for_sessions(&session, port, &token, 1, Duration::from_secs(20)).remove(0);

    let output = sandbox.run(None, &["ext", "disable", "webcontrol"]);
    assert!(
        output.status.success(),
        "lca ext disable succeeds: {}",
        stderr(&output)
    );
    session.send(&["/reload", "Enter"]);
    session.wait_for("reloaded:", Duration::from_secs(30));
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = http(port, "GET", &format!("/{sid}/webcontrol/"), &token, "").0;
        if status == 404 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the disable from another terminal did not take effect at reload; status {status}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    exit_session(&session, &sandbox);
}
