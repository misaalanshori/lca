//! Gh #669 on a real terminal: `/reload` and `/config` recompute Chat's live
//! command lists/completions/dialog commands and the next turn's skill loadout.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
fn reload(session: &Tmux) {
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    session.send(&["/reload", "Enter"]);
    session.wait_for("reloaded:", std::time::Duration::from_secs(30));
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
}

#[cfg(unix)]
fn checkpoint_exists(sandbox: &Sandbox) -> bool {
    let mut stack = vec![sandbox.state_dir().join("private")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.to_string_lossy().contains("/ckpt/")
                && path.extension().is_some_and(|ext| ext == "json")
            {
                return true;
            }
        }
    }
    false
}

#[cfg(unix)]
fn uninstall(sandbox: &Sandbox, name: &str) {
    let _ = std::fs::remove_dir_all(sandbox.extensions_root().join(name));
    let lock_path = sandbox.extensions_root().join("lockfile.json");
    let Ok(text) = std::fs::read_to_string(&lock_path) else {
        return;
    };
    let mut lock: serde_json::Value = serde_json::from_str(&text)
        .unwrap_or_else(|_| serde_json::json!({"version": 1, "extensions": {}}));
    if let Some(entries) = lock
        .get_mut("extensions")
        .and_then(serde_json::Value::as_object_mut)
    {
        entries.remove(name);
    }
    std::fs::write(
        &lock_path,
        serde_json::to_vec_pretty(&lock).expect("lockfile serialize"),
    )
    .expect("write lockfile");
}

// Verifies: gh #669 - an extension installed while the session runs becomes
// visible to `/help`, `/` completion and dispatch after `/reload`; a
// dialog-capable extension installed the same way opens its host modal; and
// removing an extension before `/reload` turns its old command into the
// standard `unknown command` notice rather than a silent no-op.
#[cfg(unix)]
#[test]
fn a_reload_refreshes_extension_slash_commands_completions_and_skill_loadouts() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"snap.txt","content":"changed\n"}"#,
        )),
        Reply::Sse(sse_text("snapshot turn")),
    ]));
    let sandbox = sandbox("reload-669-commands");
    sandbox.approve_loopback_net(serde_json::json!({}));

    let session = Tmux::new("gh669-commands");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    // Not installed at launch: unknown before reload.
    session.send(&["/help", "Enter"]);
    session.wait_for(
        "/reload - re-run discovery",
        std::time::Duration::from_secs(15),
    );
    let before = session.capture_with_history();
    assert!(
        !before.contains("/conformance.probe"),
        "an uninstalled command is absent from /help:\n{before}"
    );

    // Install while running, then reload: the command appears everywhere.
    sandbox.install_component(
        "conformance",
        include_str!("../../../extensions/conformance/extension.toml"),
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm"),
    );
    reload(&session);
    session.send(&["/help", "Enter"]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if session
            .capture_with_history()
            .contains("/conformance.probe")
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the reloaded extension command did not reach /help:\n{}",
            session.capture_with_history()
        );
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    session.send(&["/conformance.probe chain", "Enter"]);
    let chained = session.wait_for("chain second", std::time::Duration::from_secs(20));
    assert!(
        chained.contains("chain first"),
        "dispatch ran the command:\n{chained}"
    );

    // Argument completion follows the rebuilt command_completions map.
    session.paste_text("/conformance.probe ");
    let popup = session.wait_for("deploy", std::time::Duration::from_secs(20));
    assert!(
        popup.contains("chain") && popup.contains("deploy"),
        "the command's declared argument candidates complete:\n{popup}"
    );
    session.send(&["C-u"]);

    // A dialog-capable extension installed mid-session reaches the worker path:
    // `/revert` opens its host modal instead of running synchronously.
    sandbox.install_component(
        "revert",
        include_str!("../../../extensions/revert/extension.toml"),
        include_bytes!("../../../extensions/revert/fixtures/component.wasm"),
    );
    reload(&session);
    session.send(&["make a checkpoint", "Enter"]);
    session.wait_for("snapshot turn", std::time::Duration::from_secs(30));
    session.wait_settled_for("snapshot turn", std::time::Duration::from_secs(20));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !checkpoint_exists(&sandbox) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        checkpoint_exists(&sandbox),
        "the turn under the reloaded revert extension recorded a checkpoint"
    );
    session.send(&["/revert", "Enter"]);
    session.wait_for("Revert the latest turn", std::time::Duration::from_secs(30));
    // Dismiss the modal so the next literal `/reload` reaches the command router.
    session.send(&["Escape"]);
    session.wait_for_gone("Revert the latest turn", std::time::Duration::from_secs(15));
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    // Remove conformance before reload: its command is gone, and dispatching
    // the old name answers `unknown command`, not a silent no-op.
    uninstall(&sandbox, "conformance");
    reload(&session);
    session.send(&["/conformance.probe chain", "Enter"]);
    let unknown = session.wait_for(
        "unknown command /conformance.probe",
        std::time::Duration::from_secs(20),
    );
    assert!(
        unknown.contains("unknown command /conformance.probe"),
        "a removed extension command is refused by name:\n{unknown}"
    );
}

#[cfg(unix)]
const SKILL_MARKER: &str = "PACKAGED-SKILL-MARKER-679";

#[cfg(unix)]
fn install_data_only_skill_package(sandbox: &Sandbox) {
    let manifest = "name = \"demo-pack\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = []\ndescription = \"Skill package.\"\nresources = [\"skills\"]\n";
    let dir = sandbox.extensions_root().join("demo-pack");
    let skill = dir.join("resources/skills/demo/SKILL.md");
    std::fs::create_dir_all(skill.parent().expect("skill dir")).expect("mkdir");
    std::fs::write(dir.join("extension.toml"), manifest).expect("manifest");
    std::fs::write(
        &skill,
        format!(
            "name: demo\ndescription: {SKILL_MARKER}\n---\nFollow the packaged instructions.\n"
        ),
    )
    .expect("skill");
    let approved = lca_registry::grant_hash(manifest).unwrap_or_default();
    let lock = serde_json::json!({
        "version": 1,
        "extensions": {
            "demo-pack": {
                "digest": "sha256:dataonly",
                "source": "test-fixture",
                "grant_hash": approved,
                "version": "1.0.0",
                "abi": "0.7",
            }
        }
    });
    std::fs::write(
        sandbox.extensions_root().join("lockfile.json"),
        serde_json::to_vec_pretty(&lock).expect("lockfile"),
    )
    .expect("write lockfile");
}

#[cfg(unix)]
fn turn_bodies(mock: &Mock) -> Vec<String> {
    mock.bodies()
        .into_iter()
        .filter(|body| body.contains("\"messages\""))
        .collect()
}

// Verifies: gh #669 - toggling a packaged skill in `/config` updates the next
// turn's system prompt without `/reload` (and toggling it back restores it).
#[cfg(unix)]
#[test]
fn config_toggling_a_skill_changes_the_next_turns_loadout_live() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text("first reply")),
        Reply::Sse(sse_text("second reply")),
        Reply::Sse(sse_text("third reply")),
    ]));
    let sandbox = sandbox("config-669-skill");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install_data_only_skill_package(&sandbox);

    let session = Tmux::new("gh669-skill");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["first question", "Enter"]);
    session.wait_for("first reply", std::time::Duration::from_secs(30));
    session.wait_settled_for("first reply", std::time::Duration::from_secs(20));
    let bodies = turn_bodies(&mock);
    assert_eq!(bodies.len(), 1, "one turn reached the provider");
    assert!(
        bodies[0].contains(SKILL_MARKER),
        "the packaged skill is advertised on the first turn:\n{}",
        bodies[0]
    );

    // Open /config, jump to the last row (the packaged skill) and toggle off.
    session.send(&["/config", "Enter"]);
    session.wait_for("scope: global", std::time::Duration::from_secs(15));
    session.send(&["End"]);
    session.wait_for("> skill demo [on]", std::time::Duration::from_secs(15));
    session.send(&["Enter"]);
    session.wait_for("> skill demo [off", std::time::Duration::from_secs(15));
    let selection = sandbox.state_dir().join("extensions.toml");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let text = std::fs::read_to_string(&selection).unwrap_or_default();
        if text.contains("-skills/demo/SKILL.md") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the /config write did not land in the selection file: {text}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    session.send(&["Escape"]);
    session.wait_for_gone("scope: global", std::time::Duration::from_secs(10));
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["second question", "Enter"]);
    session.wait_for("second reply", std::time::Duration::from_secs(30));
    session.wait_settled_for("second reply", std::time::Duration::from_secs(20));
    let bodies = turn_bodies(&mock);
    assert_eq!(bodies.len(), 2, "two turns reached the provider");
    assert!(
        !bodies[1].contains(SKILL_MARKER),
        "toggling the skill off removed it from the next turn's prompt:\n{}",
        bodies[1]
    );

    // Toggle it back on: the next turn carries the skill again.
    session.send(&["/config", "Enter"]);
    session.wait_for("scope: global", std::time::Duration::from_secs(15));
    session.send(&["End"]);
    session.wait_for("> skill demo [off", std::time::Duration::from_secs(15));
    session.send(&["Enter"]);
    session.wait_for("> skill demo [on]", std::time::Duration::from_secs(15));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let text = std::fs::read_to_string(&selection).unwrap_or_default();
        if text.contains("+skills/demo/SKILL.md") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the enable write did not land: {text}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    session.send(&["Escape"]);
    session.wait_for_gone("scope: global", std::time::Duration::from_secs(10));
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["third question", "Enter"]);
    session.wait_for("third reply", std::time::Duration::from_secs(30));
    session.wait_settled_for("third reply", std::time::Duration::from_secs(20));
    let bodies = turn_bodies(&mock);
    assert_eq!(bodies.len(), 3, "three turns reached the provider");
    assert!(
        bodies[2].contains(SKILL_MARKER),
        "toggling the skill back on restored it for the next turn:\n{}",
        bodies[2]
    );
}
