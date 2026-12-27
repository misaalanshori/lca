//! Real-process rows for gh #663: delegated workers inherit the parent's
//! run-scoped policy (`--yolo`, `-a`, `--no-approve`, `--allow-host`,
//! `--no-session`), while role presets still win under a yolo parent.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;
use std::path::{Path, PathBuf};

/// Grant the loopback mock host **without** trusting the project.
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

/// A grants file with no project trust and no net pattern, so `Sandbox::run`
/// does not auto-approve the mock and `--allow-host` is the only grant.
fn write_empty_grants(sandbox: &Sandbox) {
    std::fs::create_dir_all(sandbox.state_dir()).expect("mkdir lca");
    std::fs::write(
        sandbox.state_dir().join("grants.json"),
        serde_json::json!({ "version": 1, "projects": {} }).to_string(),
    )
    .expect("write grants");
}

fn session_logs(state: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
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

fn child_log(state: &Path, marker: &str) -> String {
    session_logs(state)
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .find(|text| text.contains(marker))
        .unwrap_or_else(|| panic!("no child log carrying {marker:?} under {}", state.display()))
}

fn delegate_reply(role: &str, task: &str) -> Reply {
    Reply::Sse(sse_tool_call(
        "delegate",
        &format!(r#"{{"task":"{task}","name":"worker","role":"{role}"}}"#),
    ))
}

// Verifies: gh #663 - a --yolo parent's worker succeeds at a permission-gated
// shell tool; an -a parent's worker runs an in-workspace shell command in an
// untrusted folder; without -a it still denies; --no-approve forces the child
// untrusted even with a stored trust; --no-session refuses honestly and
// persists no worker session; --allow-host crosses without stored grants.
#[test]
fn a_delegated_worker_inherits_the_parents_run_scoped_policy() {
    // --yolo crosses: shell would be denied by HeadlessPrompt without it.
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        delegate_reply("worker", "write and run a shell"),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"yolo-created.txt","content":"yolo"}"#,
        )),
        Reply::Sse(sse_tool_call("shell", r#"{"command":"echo yolo-shell"}"#)),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let yolo_box = sandbox("delegate-policy-663-yolo");
    consent_loopback_only(&yolo_box);
    let output = yolo_box.run(
        Some(&mock),
        &[
            "--yolo",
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
        "yolo parent stderr: {}",
        stderr(&output)
    );
    assert_eq!(
        std::fs::read_to_string(yolo_box.project().join("yolo-created.txt")).expect("write landed"),
        "yolo"
    );
    let child = child_log(&yolo_box.state_dir(), "You are a worker");
    assert!(
        child.contains("yolo-shell"),
        "the child's shell ran under inherited yolo: {child}"
    );
    assert!(
        stdout(&output).contains("delegated to worker (completed)"),
        "the parent reports the worker completed:\n{}",
        stdout(&output)
    );

    // -a crosses into an untrusted folder: workspace shell succeeds.
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        delegate_reply("worker", "run trusted shell"),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"echo trusted-child > trusted-shell.txt"}"#,
        )),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let trusted = sandbox("delegate-policy-663-approve");
    consent_loopback_only(&trusted);
    let output = trusted.run(
        Some(&mock),
        &[
            "-a",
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
        "approve parent stderr: {}",
        stderr(&output)
    );
    assert!(
        trusted.project().join("trusted-shell.txt").is_file(),
        "the -a parent's worker shell ran in the trusted folder:\n{}",
        stdout(&output)
    );
    assert!(stdout(&output).contains("delegated to worker (completed)"));

    // Without -a the same worker still denies the permission-gated shell.
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        delegate_reply("worker", "run untrusted shell"),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"echo untrusted-child > untrusted-shell.txt"}"#,
        )),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let untrusted = sandbox("delegate-policy-663-untrusted");
    consent_loopback_only(&untrusted);
    let output = untrusted.run(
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
    assert!(
        !untrusted.project().join("untrusted-shell.txt").exists(),
        "without -a the workspace is untrusted and the shell never runs"
    );
    assert!(
        !stdout(&output).contains("delegated to worker (completed)"),
        "the untrusted worker is not reported completed:\n{}",
        stdout(&output)
    );

    // --no-approve forces the child untrusted even with a stored trust record.
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        delegate_reply("worker", "run forced-untrusted shell"),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"echo forced > forced-untrusted.txt"}"#,
        )),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let forced = sandbox("delegate-policy-663-no-approve");
    forced.approve_loopback_net(serde_json::json!({}));
    let output = forced.run(
        Some(&mock),
        &[
            "--no-approve",
            "--tools",
            "delegate",
            "-p",
            "delegate now",
            "--mode",
            "json",
        ],
    );
    assert!(
        !forced.project().join("forced-untrusted.txt").exists(),
        "--no-approve kept the worker untrusted despite stored trust"
    );
    assert!(
        !stdout(&output).contains("delegated to worker (completed)"),
        "the forced-untrusted worker is not completed:\n{}",
        stdout(&output)
    );

    // --allow-host crosses: with no persisted grant, the parent's one-run host
    // grant must reach the worker or its provider request dead-ends at exit 4.
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        delegate_reply("worker", "write with allow-host"),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"allow-host-created.txt","content":"allowed"}"#,
        )),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let allow = sandbox("delegate-policy-663-allow-host");
    write_empty_grants(&allow);
    let output = allow.run(
        Some(&mock),
        &[
            "--allow-host",
            "127.0.0.1",
            "--yolo",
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
        "allow-host parent stderr: {}",
        stderr(&output)
    );
    assert!(
        allow.project().join("allow-host-created.txt").is_file(),
        "the worker inherited --allow-host and reached the provider:\n{}",
        stdout(&output)
    );

    // --no-session refuses delegation honestly and appears under neither store.
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        delegate_reply("worker", "must refuse"),
        Reply::Sse(sse_text("parent done")),
    ]));
    let volatile = sandbox("delegate-policy-663-no-session");
    consent_loopback_only(&volatile);
    let output = volatile.run(
        Some(&mock),
        &[
            "--no-session",
            "--yolo",
            "--tools",
            "delegate",
            "-p",
            "delegate now",
            "--mode",
            "json",
        ],
    );
    let out = stdout(&output);
    assert!(
        out.contains("delegation is unavailable under --no-session")
            && out.contains("run without --no-session to delegate"),
        "the parent result names the volatile refusal:\n{out}"
    );
    assert!(
        !volatile.state_dir().join("sessions").exists(),
        "no worker session persisted in the normal store"
    );
}

// Verifies: gh #663 - role presets still win under a --yolo parent: scout
// cannot write or run shell, and reviewer's shell still refuses a write even
// though the parent's yolo crossed to the child.
#[test]
fn a_role_preset_still_wins_under_a_yolo_parent() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        delegate_reply("scout", "write despite being a scout"),
        Reply::Sse(sse_tool_call(
            "write",
            r#"{"path":"scout-yolo-created.txt","content":"should not land"}"#,
        )),
        Reply::Sse(sse_tool_call("shell", r#"{"command":"echo nope"}"#)),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let scout = sandbox("delegate-policy-663-scout-yolo");
    consent_loopback_only(&scout);
    let output = scout.run(
        Some(&mock),
        &[
            "--yolo",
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
        "scout stderr: {}",
        stderr(&output)
    );
    assert!(
        !scout.project().join("scout-yolo-created.txt").exists(),
        "a scout cannot write under a yolo parent"
    );
    let log = child_log(&scout.state_dir(), "You are a scout:");
    assert!(
        log.matches("excluded from its tool selection").count() >= 2,
        "both write and shell are refused by the child's role gate:\n{log}"
    );

    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        delegate_reply("reviewer", "write via shell despite reviewer"),
        Reply::Sse(sse_tool_call(
            "shell",
            r#"{"command":"echo leaked > reviewer-yolo-leak.txt"}"#,
        )),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let reviewer = sandbox("delegate-policy-663-reviewer-yolo");
    consent_loopback_only(&reviewer);
    let output = reviewer.run(
        Some(&mock),
        &[
            "--yolo",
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
        "reviewer stderr: {}",
        stderr(&output)
    );
    assert!(
        !reviewer.project().join("reviewer-yolo-leak.txt").exists(),
        "a reviewer shell write is refused even under parent --yolo"
    );
    let log = child_log(&reviewer.state_dir(), "You are a reviewer:");
    assert!(
        log.contains("this worker's role is read-only"),
        "the reviewer refusal names the role:\n{log}"
    );
}

// Verifies: gh #777 / gh #663 - `--allow-host public-sites` reaches the
// delegated worker with the other run-scoped flags.
#[test]
fn a_delegated_worker_inherits_allow_host_public_sites() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        delegate_reply("worker", "no public work needed"),
        Reply::Sse(sse_text("child done")),
        Reply::Sse(sse_text("parent done")),
    ]));
    let box_ = sandbox("delegate-policy-663-public-sites");
    write_empty_grants(&box_);
    let output = box_.run(
        Some(&mock),
        &[
            "--allow-host",
            "public-sites",
            "--allow-host",
            "127.0.0.1",
            "--yolo",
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
        "public-sites parent stderr: {}",
        stderr(&output)
    );
    let child = child_log(&box_.state_dir(), "You are a worker");
    assert!(
        child.contains("\"action\":\"connect to public-sites\"")
            && child.contains("\"decision\":\"once\""),
        "the worker inherited --allow-host public-sites: {child}"
    );
    let grants =
        std::fs::read_to_string(box_.state_dir().join("grants.json")).expect("grants readable");
    assert!(
        !grants.contains("\"public-sites\""),
        "the inherited flag saved nothing: {grants}"
    );
}
