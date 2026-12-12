//! Gh #409 §4.1 on a real pane: plan mode's badge, the write refusal with the
//! way out, and a read that still runs - all through the model's own tool
//! calls, driven by the loopback mock.
//!
//! The unit rows pin the projection and the predicate; this is the merge:
//! a toggle, the next frame, a provider turn with a mutating call, a refusal
//! in the transcript, and a second turn whose read still returns the file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// Every `log.jsonl` under the sandbox state dir, parsed.
#[cfg(unix)]
fn session_logs(
    sandbox: &common::Sandbox,
) -> std::collections::HashMap<String, Vec<serde_json::Value>> {
    let mut out = std::collections::HashMap::new();
    let mut stack = vec![sandbox.state_dir().join("sessions")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|n| n.to_str()) == Some("log.jsonl") {
                let text = std::fs::read_to_string(&path).expect("read log");
                out.insert(
                    path.to_string_lossy().into_owned(),
                    text.lines()
                        .map(|line| serde_json::from_str(line).expect("line"))
                        .collect(),
                );
            }
        }
    }
    out
}

#[cfg(unix)]
#[test]
fn plan_mode_refuses_a_write_and_lets_a_read_through_on_a_real_pane() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // Turn one: the model asks to write, the host refuses before running.
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"plan-write.txt","content":"should not land"}"#,
        )),
        Reply::Sse(sse_text("the write was refused")),
        // Turn two, still in plan mode: a read is allowed.
        Reply::Sse(sse_tool_call("read", r#"{"path":"notes.txt"}"#)),
        Reply::Sse(sse_text("the read returned")),
    ]));
    let sandbox = sandbox("plan-mode-pane");
    // Pre-approve the loopback endpoint: the mock is a test fixture, and a
    // 30-second consent countdown would just make the row slower.
    sandbox.write_grants(true);
    std::fs::write(sandbox.project().join("notes.txt"), "hello from the pane").expect("seed");
    let session = Tmux::new("plan-mode-pane");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("test-model", std::time::Duration::from_secs(30));

    // Enter plan mode with pi's chord; the badge is in the footer row.
    session.send(&["C-M-p"]);
    session.wait_for("plan mode on", std::time::Duration::from_secs(10));
    let frame = session.capture();
    assert!(
        frame.contains("⏸ plan"),
        "the badge is on the next frame: {frame:?}"
    );

    session.paste_text("write the file");
    session.send(&["Enter"]);
    session.wait_for("write plan-write.txt", std::time::Duration::from_secs(60));
    // The card paints the tool's name; the refusal's whole sentence is the
    // record. Read it there rather than depending on a collapsed card's text.
    let mut refusal = String::new();
    for _ in 0..20 {
        let logs = session_logs(&sandbox);
        refusal = logs
            .values()
            .flatten()
            .filter(|line| line["t"] == "tool-result")
            .map(|line| line["content"].as_str().unwrap_or_default().to_string())
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        if refusal.contains("plan mode is on") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    assert!(
        refusal.contains("plan mode is on"),
        "the refusal names the mode: {refusal:?}"
    );
    assert!(
        refusal.contains("Leave plan mode with /plan"),
        "and the way out: {refusal:?}"
    );
    assert!(
        !sandbox.project().join("plan-write.txt").exists(),
        "nothing ran: the mutating call never wrote"
    );

    // Still in plan mode: a read runs and its content is in the tool result.
    session.paste_text("read notes.txt");
    session.send(&["Enter"]);
    session.wait_for("read notes.txt ok", std::time::Duration::from_secs(60));
    let mut read_content = String::new();
    for _ in 0..20 {
        read_content = session_logs(&sandbox)
            .values()
            .flatten()
            .filter(|line| {
                line["t"] == "tool-result"
                    && line["content"]
                        .as_str()
                        .is_some_and(|text| text.contains("hello from the pane"))
            })
            .map(|line| line["content"].as_str().unwrap_or_default().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        if !read_content.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        read_content.contains("hello from the pane"),
        "the read returned the file: {read_content:?}"
    );

    // The provider's own view: the write was never offered, the read was.
    let bodies = mock.bodies();
    assert!(bodies.len() >= 4, "four provider calls: {}", bodies.len());
    let names = |body: &str| -> Vec<String> {
        let value: serde_json::Value = serde_json::from_str(body).expect("request body");
        value
            .get("tools")
            .and_then(|tools| tools.as_array())
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(|tool| {
                        tool.get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(|n| n.as_str())
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let first = names(&bodies[0]);
    assert!(
        !first.iter().any(|name| name == "write"),
        "the write is withheld from the request: {first:?}"
    );
    assert!(
        bodies[0].contains("Plan mode is ON"),
        "the system prompt carries the mode"
    );
    let read = names(bodies.get(2).expect("the read turn's request"));
    assert!(
        read.iter().any(|name| name == "read"),
        "the read is still offered: {read:?}"
    );

    // Leave the mode: the next frame has no badge.
    session.send(&["/plan"]);
    session.send(&["Enter"]);
    session.wait_for("plan mode off", std::time::Duration::from_secs(10));
    let frame = session.capture();
    let footer: String = frame.lines().rev().take(4).collect::<Vec<_>>().join("\n");
    assert!(
        !footer.contains("⏸ plan"),
        "the badge left with the mode: {footer:?}"
    );

    session.send(&["/exit"]);
    session.send(&["Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
