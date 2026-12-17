//! Gh #409 §4.2 role presets on real child processes (headless): a scout's
//! write is refused by the child's own tool selection, planner/reviewer are
//! read-only while worker still writes, reviewer's shell allows read-only git
//! inspection and refuses anything else, and the refusal is by effect (no
//! file created, child's tool-result records the refusal).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;
use std::path::Path;

fn write_yolo_config(sandbox: &Sandbox) {
    let dir = sandbox.state_dir();
    std::fs::create_dir_all(&dir).expect("mkdir lca");
    std::fs::write(dir.join("config.toml"), "[permissions]\nmode = \"yolo\"\n")
        .expect("write config");
}

/// Every `log.jsonl` under the sandbox state dir, parsed.
fn session_logs(state: &Path) -> Vec<Vec<serde_json::Value>> {
    fn walk(dir: &Path, found: &mut Vec<Vec<serde_json::Value>>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.file_name().is_some_and(|name| name == "log.jsonl") {
                let text = std::fs::read_to_string(&path).expect("read log");
                found.push(
                    text.lines()
                        .map(|line| serde_json::from_str(line).expect("log line parses"))
                        .collect(),
                );
            }
        }
    }
    let mut found = Vec::new();
    walk(&state.join("sessions"), &mut found);
    found
}

/// The records of the delegate child's log (its user message carries the
/// role contract), never the parent's.
fn child_records(state: &Path, prompt_marker: &str) -> Vec<serde_json::Value> {
    session_logs(state)
        .into_iter()
        .find(|lines| {
            lines.iter().any(|line| {
                line["t"] == "user"
                    && line["content"]
                        .as_str()
                        .is_some_and(|text| text.contains(prompt_marker))
            })
        })
        .unwrap_or_else(|| panic!("no child log carrying {prompt_marker:?}"))
}

fn tool_names(body: &str) -> Vec<String> {
    let parsed: serde_json::Value = serde_json::from_str(body).expect("request body JSON");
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

fn child_bodies(mock: &Mock) -> Vec<Vec<String>> {
    mock.bodies()
        .into_iter()
        .map(|body| tool_names(&body))
        .filter(|names| !names.iter().any(|name| name == "delegate"))
        .collect()
}

fn tool_results(lines: &[serde_json::Value]) -> Vec<serde_json::Value> {
    lines
        .iter()
        .filter(|line| line["t"] == "tool-result")
        .cloned()
        .collect()
}

fn tool_calls(lines: &[serde_json::Value]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line["t"] == "tool-call")
        .filter_map(|line| line["name"].as_str().map(str::to_string))
        .collect()
}

// Verifies: gh #409 §4.2 - a scout child cannot write: the write call is
// refused by the child's own tool selection (its request declares only the
// read-only allowlist), no file is created, and the refusal lands in the
// child's tool-result record rather than a prompt string.
#[test]
fn a_scout_role_cannot_write() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "delegate",
            r#"{"role":"scout","task":"write the answer file","name":"scout"}"#,
        )),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"scout-created.txt","content":"should not land"}"#,
        )),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let sandbox = sandbox("delegate-role-scout-409g");
    write_yolo_config(&sandbox);
    let output = sandbox.run(
        Some(&mock),
        &[
            "--tools",
            "delegate",
            "-p",
            "delegate now",
            "--mode",
            "json",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !sandbox.project().join("scout-created.txt").exists(),
        "the scout's write never reached the filesystem"
    );
    for names in child_bodies(&mock) {
        assert_eq!(
            names,
            vec!["glob", "grep", "list", "read", "skill"],
            "the child request declares only the scout allowlist"
        );
    }
    let records = child_records(&sandbox.state_dir(), "You are a scout:");
    assert!(
        tool_calls(&records).contains(&"write".to_string()),
        "the child model really asked for write: {:?}",
        tool_calls(&records)
    );
    let results = tool_results(&records);
    let refused = results
        .iter()
        .find(|result| {
            result["content"]
                .as_str()
                .is_some_and(|text| text.contains("`write`"))
        })
        .unwrap_or_else(|| panic!("the child recorded no write refusal: {results:?}"));
    assert_eq!(refused["status"], "error");
    assert!(
        refused["content"]
            .as_str()
            .is_some_and(|text| text.contains("excluded from its tool selection")
                && text.contains("nothing ran")),
        "the refusal names the child's tool selection: {}",
        refused["content"]
    );
}

fn run_plain_role(role: &str, file_name: &str, sandbox_name: &str) -> (Sandbox, Mock) {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "delegate",
            &format!(r#"{{"role":"{role}","task":"try writing a file","name":"{role}"}}"#),
        )),
        Reply::Sse(sse_tool_call(
            "write",
            &format!(r#"{{"path":"{file_name}","content":"written by {role}"}}"#),
        )),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let sandbox = sandbox(sandbox_name);
    write_yolo_config(&sandbox);
    let output = sandbox.run(
        Some(&mock),
        &[
            "--tools",
            "delegate",
            "-p",
            "delegate now",
            "--mode",
            "json",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    (sandbox, mock)
}

// Verifies: gh #409 §4.2 - planner and reviewer children are read-only in
// effect (write refused, no file), while worker's default tool set still
// writes; reviewer additionally gets shell, restricted to read-only git
// inspection (a shell write is refused, a read-only `git status` runs), and
// all three roles show their tool sets in the request the child actually made.
#[test]
fn a_reviewer_and_a_planner_are_read_only_but_a_worker_is_not() {
    // Planner: read-only allowlist, write refused.
    let (planner_sandbox, planner_mock) = run_plain_role(
        "planner",
        "planner-created.txt",
        "delegate-role-planner-409g",
    );
    assert!(
        !planner_sandbox
            .project()
            .join("planner-created.txt")
            .exists(),
        "a planner cannot write"
    );
    for names in child_bodies(&planner_mock) {
        assert_eq!(
            names,
            vec!["glob", "grep", "list", "read", "skill"],
            "a planner declares only the read-only allowlist"
        );
    }
    let planner_records = child_records(&planner_sandbox.state_dir(), "You are a planner:");
    let planner_results = tool_results(&planner_records);
    assert!(
        planner_results
            .iter()
            .any(|result| result["status"] == "error"
                && result["content"]
                    .as_str()
                    .is_some_and(|text| text.contains("excluded from its tool selection"))),
        "the planner's write was refused by the child: {planner_results:?}"
    );

    // Reviewer: read-only tools plus guarded shell; the write and a shell
    // redirect are refused, a read-only git status is allowed to run.
    let reviewer = sandbox("delegate-role-reviewer-409g");
    write_yolo_config(&reviewer);
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(reviewer.project())
        .status()
        .expect("run git init");
    assert!(init.success(), "git init for the reviewer's git read");
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "delegate",
            r#"{"role":"reviewer","task":"review the diff","name":"reviewer"}"#,
        )),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"reviewer-created.txt","content":"should not land"}"#,
        )),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"echo leaked > reviewer-shell-leak.txt"}"#,
        )),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"git status --short"}"#,
        )),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let output = reviewer.run(
        Some(&mock),
        &[
            "--tools",
            "delegate",
            "-p",
            "delegate now",
            "--mode",
            "json",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !reviewer.project().join("reviewer-created.txt").exists()
            && !reviewer.project().join("reviewer-shell-leak.txt").exists(),
        "the reviewer wrote nothing through write or shell"
    );
    for names in child_bodies(&mock) {
        assert_eq!(
            names,
            vec!["glob", "grep", "list", "read", "shell", "skill"],
            "the reviewer declares read-only tools plus shell"
        );
    }
    let reviewer_records = child_records(&reviewer.state_dir(), "You are a reviewer:");
    assert_eq!(
        tool_calls(&reviewer_records),
        vec!["write", "shell", "shell"],
        "the reviewer attempted write, shell write and git status"
    );
    let results = tool_results(&reviewer_records);
    assert_eq!(results.len(), 3, "one result per attempt: {results:?}");
    assert_eq!(results[0]["status"], "error");
    assert!(
        results[0]["content"]
            .as_str()
            .is_some_and(|text| text.contains("excluded from its tool selection")),
        "reviewer write is refused by tool selection: {}",
        results[0]["content"]
    );
    assert_eq!(results[1]["status"], "error");
    assert!(
        results[1]["content"].as_str().is_some_and(|text| {
            text.contains("this worker's role is read-only") && text.contains("nothing ran")
        }),
        "reviewer shell write is refused by the read-only shell guard: {}",
        results[1]["content"]
    );
    assert_eq!(
        results[2]["status"], "ok",
        "reviewer's read-only git status is allowed to run: {}",
        results[2]["content"]
    );

    // Worker: default full tool set, write succeeds.
    let (worker_sandbox, worker_mock) =
        run_plain_role("worker", "worker-created.txt", "delegate-role-worker-409g");
    assert_eq!(
        std::fs::read_to_string(worker_sandbox.project().join("worker-created.txt"))
            .expect("a worker can write"),
        "written by worker"
    );
    for names in child_bodies(&worker_mock) {
        for expected in ["read", "write", "edit", "shell"] {
            assert!(
                names.iter().any(|name| name == expected),
                "a worker declares {expected}: {names:?}"
            );
        }
        assert!(
            !names.iter().any(|name| name == "delegate"),
            "delegate stays opt-in for the child: {names:?}"
        );
    }
    let worker_records = child_records(&worker_sandbox.state_dir(), "You are a worker");
    let worker_results = tool_results(&worker_records);
    assert!(
        worker_results.iter().any(|result| result["status"] == "ok"),
        "the worker's write succeeded: {worker_results:?}"
    );
}
