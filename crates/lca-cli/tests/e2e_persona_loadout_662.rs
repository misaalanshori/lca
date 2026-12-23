//! Real-terminal row for gh #662: `/persona plan` applies a tool loadout
//! through the shared ActiveSet gate, so built-ins are withheld and refused,
//! the next request's declaration and system prompt agree, `/reload` keeps the
//! loadout, and `tools = []` leaves nothing offered.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
fn session_logs(state: &std::path::Path) -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.file_name().is_some_and(|name| name == "log.jsonl") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(state, &mut found);
    found.sort();
    found
}

#[cfg(unix)]
fn all_log_text(state: &std::path::Path) -> String {
    session_logs(state)
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(unix)]
fn wait_until(what: &str, budget: std::time::Duration, mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + budget;
    loop {
        if ready() {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "never saw: {what}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(unix)]
fn request_tools(body: &str) -> Vec<String> {
    let parsed: serde_json::Value = serde_json::from_str(body).expect("request JSON");
    let mut names: Vec<String> = parsed["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[cfg(unix)]
fn prompt_tool_line(body: &str) -> String {
    let parsed: serde_json::Value = serde_json::from_str(body).expect("request JSON");
    let mut prompt = String::new();
    for message in parsed["messages"].as_array().cloned().unwrap_or_default() {
        if message["role"] == "system" {
            match &message["content"] {
                serde_json::Value::String(text) => prompt.push_str(text),
                serde_json::Value::Array(blocks) => {
                    for block in blocks {
                        if let Some(text) = block["text"].as_str() {
                            prompt.push_str(text);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let Some(rest) = prompt.split("## Tools").nth(1) else {
        return String::new();
    };
    rest.lines()
        .skip(1)
        .map(str::trim)
        .take_while(|line| !line.starts_with("##"))
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(unix)]
#[test]
fn a_persona_tool_loadout_gates_builtin_tools_and_extension_tools_without_disabling_extensions() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"persona-created.txt","content":"should not land"}"#,
        )),
        Reply::Sse(sse_text("write was refused")),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"persona-reload-created.txt","content":"should not land"}"#,
        )),
        Reply::Sse(sse_text("still refused")),
        Reply::Sse(sse_tool_call("read", r#"{"path":"notes.txt"}"#)),
        Reply::Sse(sse_text("nothing ran")),
    ]));
    let sandbox = sandbox("persona-loadout-662");
    sandbox.approve_loopback_net(serde_json::json!({}));
    std::fs::write(sandbox.project().join("notes.txt"), "hello\n").expect("notes");
    let config = sandbox.state_dir().join("config.toml");
    std::fs::create_dir_all(config.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &config,
        "[personas.plan]\ntools = [\"read\", \"grep\", \"glob\"]\n\n\
         [personas.empty]\ntools = []\n\n\
         [personas.bad]\ntools = [\"read\", \"not-a-tool\"]\n",
    )
    .expect("write config");

    let session = Tmux::new("persona-loadout-662");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for("test-model", std::time::Duration::from_secs(30));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));

    session.send(&["/persona plan", "Enter"]);
    let frame = session.wait_for("persona plan:", std::time::Duration::from_secs(20));
    assert!(
        frame.contains("tools read+grep+glob"),
        "the applied notice names the loadout:\n{frame}"
    );

    // A refused persona (unknown tool) leaves the previous active set intact.
    session.send(&["/persona bad", "Enter"]);
    session.wait_for("unknown tool", std::time::Duration::from_secs(20));

    session.paste_text("try writing");
    session.send(&["Enter"]);
    wait_until(
        "the first write was refused by the built-in gate",
        std::time::Duration::from_secs(45),
        || {
            all_log_text(&sandbox.state_dir())
                .contains("built-in this session excluded from its tool selection")
        },
    );
    assert!(
        !sandbox.project().join("persona-created.txt").exists(),
        "the withheld write never ran"
    );
    let first = mock.bodies();
    let first_body = first.first().expect("first request");
    assert_eq!(
        request_tools(first_body),
        vec!["glob", "grep", "read"],
        "the model is declared exactly the loadout"
    );
    assert_eq!(
        prompt_tool_line(first_body),
        "read,glob,grep",
        "the system prompt names only the active tools"
    );

    session.wait_for("write was refused", std::time::Duration::from_secs(30));
    session.wait_settled_for("write was refused", std::time::Duration::from_secs(30));

    // `/reload` rebuilds the registry but must keep the persona's loadout.
    session.send(&["/reload", "Enter"]);
    session.wait_for("reloaded:", std::time::Duration::from_secs(30));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));
    session.paste_text("try writing after reload");
    session.send(&["Enter"]);
    wait_until(
        "the post-reload write was refused by the built-in gate",
        std::time::Duration::from_secs(45),
        || {
            all_log_text(&sandbox.state_dir())
                .matches("built-in this session excluded from its tool selection")
                .count()
                >= 2
        },
    );
    assert!(
        !sandbox
            .project()
            .join("persona-reload-created.txt")
            .exists(),
        "the resumed write never ran"
    );
    let bodies = mock.bodies();
    let second_body = bodies.get(2).expect("post-reload request");
    assert_eq!(
        request_tools(second_body),
        vec!["glob", "grep", "read"],
        "/reload kept the persona loadout"
    );
    assert_eq!(prompt_tool_line(second_body), "read,glob,grep");

    session.wait_for("still refused", std::time::Duration::from_secs(30));
    session.wait_settled_for("still refused", std::time::Duration::from_secs(30));

    // tools = [] declares and advertises nothing, and every call is refused.
    session.send(&["/persona empty", "Enter"]);
    session.wait_for("persona empty:", std::time::Duration::from_secs(20));
    session.paste_text("anything at all");
    session.send(&["Enter"]);
    wait_until(
        "the read under tools=[] was refused",
        std::time::Duration::from_secs(45),
        || {
            all_log_text(&sandbox.state_dir())
                .matches("built-in this session excluded from its tool selection")
                .count()
                >= 3
                && mock.bodies().len() >= 5
        },
    );
    let bodies = mock.bodies();
    let empty_body = bodies.get(4).expect("empty-loadout request");
    assert!(
        request_tools(empty_body).is_empty(),
        "tools = [] declares no tools: {:?}",
        request_tools(empty_body)
    );
    assert_eq!(
        prompt_tool_line(empty_body),
        "",
        "tools = [] advertises no tool line"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
