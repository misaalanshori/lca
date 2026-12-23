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
