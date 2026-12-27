//! Gh #668 on a real terminal: `/reload` recomposes the run-scoped tool
//! selection and rebuilds the live provider adapter/name/model from the fresh
//! registry and config.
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
fn tool_names(body: &str) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_str(body).expect("request body is JSON");
    value
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| {
                    tool.get("function")
                        .and_then(|function| function.get("name"))
                        .and_then(serde_json::Value::as_str)
                        .or_else(|| tool.get("name").and_then(serde_json::Value::as_str))
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

// Verifies: gh #668 - a run started with `--tools read` stays restricted
// after `/reload`: the next request advertises `read` but not `write`/`shell`,
// and a model-issued `write` call is refused instead of writing the file.
#[cfg(unix)]
#[test]
fn a_reload_keeps_the_run_scoped_tool_selection_excluded_tools_stay_refused() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"blocked.txt","content":"must not land\n"}"#,
        )),
        Reply::Sse(sse_text("after tool attempt")),
    ]));
    let sandbox = sandbox("reload-668-tools");
    sandbox.approve_loopback_net(serde_json::json!({}));
    let session = Tmux::new("gh668-tools");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--tools", "read,bogus"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );

    reload(&session);
    // Unknown --tools entries are warned about on the reload report too.
    let pane = session.capture_with_history();
    assert!(
        pane.contains("warning: --tools: unknown tool `bogus`"),
        "tool-selection warnings ride the reload notice:\n{pane}"
    );

    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    session.send(&["try the excluded tool", "Enter"]);
    session.wait_for("after tool attempt", std::time::Duration::from_secs(30));
    session.wait_settled_for("after tool attempt", std::time::Duration::from_secs(20));

    let bodies = mock.bodies();
    let first = bodies.first().expect("a request reached the provider");
    let names = tool_names(first);
    assert!(
        names.iter().any(|name| name == "read"),
        "read stays declared: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name == "write" || name == "shell"),
        "withheld tools stay absent after reload: {names:?}"
    );
    assert!(
        !sandbox.project().join("blocked.txt").exists(),
        "the refused write tool did not touch the workspace"
    );
    let log_path = find_session_log(&sandbox.state_dir()).expect("session log");
    let mut log = String::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        log = std::fs::read_to_string(&log_path).unwrap_or_default();
        if log.contains("excluded from its tool selection") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        log.contains("excluded from its tool selection"),
        "the refusal names the tool selection:\n{log}"
    );
}

#[cfg(unix)]
fn responses_text(text: &str) -> String {
    format!(
        "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"{text}\"}}\n\n\
         data: {{\"type\":\"response.completed\",\"response\":{{\"usage\":{{\"input_tokens\":5,\"output_tokens\":3}}}}}}\n\n"
    )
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

// Verifies: gh #668 - changing `provider` (and then `model`) in config.toml
// before `/reload` moves the live name, footer label, model and provider
// adapter. When the new provider does not offer the current model, the live
// state becomes the zero-model state with a recovery hint instead of using the
// old adapter or silently keeping a stale model.
#[cfg(unix)]
#[test]
fn a_reload_rebuilds_the_provider_adapter_and_name_from_the_new_config() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(responses_text(
        "codex says hi",
    ))]));
    let sandbox = sandbox("reload-668-provider");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component("codex", CODEX_MANIFEST, CODEX_COMPONENT);
    seed_codex_ready(&sandbox, &mock);

    let session = Tmux::new("gh668-provider");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );

    // Switch provider only: codex does not offer test-model, so reload reports
    // the zero-model state with the way back.
    std::fs::write(
        sandbox.state_dir().join("config.toml"),
        "provider = \"codex\"\n",
    )
    .expect("write config");
    session.send(&["/reload", "Enter"]);
    let pane = session.wait_for("No model is active", std::time::Duration::from_secs(30));
    assert!(
        pane.contains("does not offer the current model `test-model`")
            && pane.contains("/login")
            && pane.contains("/model"),
        "the zero-model notice names the reason and recovery hint:\n{pane}"
    );
    session.wait_for("no model", std::time::Duration::from_secs(10));

    // Now make the configured model one codex offers: reload adopts the fresh
    // adapter/name/model and the next turn routes through it.
    std::fs::write(
        sandbox.state_dir().join("config.toml"),
        "provider = \"codex\"\nmodel = \"gpt-5.4-mini\"\n",
    )
    .expect("write config");
    session.send(&["/reload", "Enter"]);
    let pane = session.wait_for(
        "provider/model: codex/ -> codex/gpt-5.4-mini",
        std::time::Duration::from_secs(30),
    );
    assert!(
        pane.contains("codex/gpt-5.4-mini"),
        "the footer/status line agrees on the new provider/model:\n{pane}"
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    session.send(&["hello codex", "Enter"]);
    session.wait_for("codex says hi", std::time::Duration::from_secs(30));
    session.wait_settled_for("codex says hi", std::time::Duration::from_secs(20));
    let bodies = mock.bodies().join("\n");
    assert!(
        bodies.contains("\"model\":\"gpt-5.4-mini\""),
        "the turn after reload used the fresh codex adapter and model:\n{bodies}"
    );
    assert!(
        !bodies.contains("\"model\":\"test-model\""),
        "the pre-reload openai-compatible model was not used:\n{bodies}"
    );
}

#[cfg(unix)]
fn write_provider_config(sandbox: &Sandbox) {
    std::fs::write(
        sandbox.state_dir().join("config.toml"),
        "provider = \"openai-compatible\"\nmodel = \"test-model\"\n",
    )
    .expect("write config");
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

#[cfg(unix)]
fn remove_installed_extension(sandbox: &Sandbox, name: &str) {
    let root = sandbox.state_dir().join("extensions");
    let _ = std::fs::remove_dir_all(root.join(name));
    let lock_path = root.join("lockfile.json");
    let text = std::fs::read_to_string(&lock_path).expect("read lockfile");
    let mut lock: serde_json::Value = serde_json::from_str(&text).expect("lockfile json");
    if let Some(extensions) = lock
        .get_mut("extensions")
        .and_then(serde_json::Value::as_object_mut)
    {
        extensions.remove(name);
    }
    std::fs::write(
        &lock_path,
        serde_json::to_vec_pretty(&lock).expect("lockfile serialize"),
    )
    .expect("write lockfile");
}

// Verifies: gh #725 - a provider picked with `/model` in the session survives
// `/reload` while it still exists, prints unchanged, records no extra change,
// and the next turn routes to it.
#[cfg(unix)]
#[test]
fn a_provider_picked_in_the_session_survives_reload() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(responses_text(
        "codex after reload",
    ))]));
    let sandbox = sandbox("reload-725-keep");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component("codex", CODEX_MANIFEST, CODEX_COMPONENT);
    seed_codex_ready(&sandbox, &mock);
    write_provider_config(&sandbox);

    let session = Tmux::new("gh725-keep");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.send(&["/model gpt-5.4-mini", "Enter"]);
    session.wait_for(
        "model for this session: codex/gpt-5.4-mini",
        std::time::Duration::from_secs(15),
    );
    session.send(&["/reload", "Enter"]);
    session.wait_for(
        "provider/model unchanged: codex/gpt-5.4-mini",
        std::time::Duration::from_secs(30),
    );
    assert!(
        !session
            .capture_with_history()
            .contains("provider/model: codex/"),
        "reload printed no provider change:\n{}",
        session.capture_with_history()
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    session.send(&["hello", "Enter"]);
    session.wait_for("codex after reload", std::time::Duration::from_secs(30));
    session.wait_settled_for("codex after reload", std::time::Duration::from_secs(20));
    let bodies = mock.bodies().join("\n");
    assert!(
        bodies.contains("\"model\":\"gpt-5.4-mini\""),
        "the turn after reload stayed on the picked provider/model:\n{bodies}"
    );
    session.send(&["/exit", "Enter"]);
    let log = wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
    let changes = model_changes(&log);
    assert_eq!(
        changes,
        vec![(
            Some("test-model".to_string()),
            "gpt-5.4-mini".to_string(),
            "codex".to_string()
        )],
        "the unchanged reload appended no model-change record"
    );
}

// Verifies: gh #725 - when the live provider was removed, `/reload` falls
// back to the configured provider/model, prints both notice lines, and records
// the model change.
#[cfg(unix)]
#[test]
fn a_removed_provider_falls_back_and_is_recorded() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(Vec::new()));
    let sandbox = sandbox("reload-725-removed");
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.install_component("codex", CODEX_MANIFEST, CODEX_COMPONENT);
    seed_codex_ready(&sandbox, &mock);
    write_provider_config(&sandbox);

    let session = Tmux::new("gh725-removed");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.send(&["/model gpt-5.4-mini", "Enter"]);
    session.wait_for(
        "model for this session: codex/gpt-5.4-mini",
        std::time::Duration::from_secs(15),
    );
    remove_installed_extension(&sandbox, "codex");
    session.send(&["/reload", "Enter"]);
    session.wait_for(
        "provider/model: codex/gpt-5.4-mini -> openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    let pane = session.wait_for(
        "codex is no longer available, so the session uses the provider from your configuration",
        std::time::Duration::from_secs(15),
    );
    assert!(
        pane.contains("openai-compatible/test-model"),
        "the footer agrees on the fallback provider/model:\n{pane}"
    );
    session.send(&["/exit", "Enter"]);
    let log = wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
    let changes = model_changes(&log);
    let last = changes.last().expect("a model-change record");
    assert_eq!(
        last,
        &(
            Some("gpt-5.4-mini".to_string()),
            "test-model".to_string(),
            "openai-compatible".to_string()
        ),
        "the fallback change was recorded in the session log: {changes:?}"
    );
}
