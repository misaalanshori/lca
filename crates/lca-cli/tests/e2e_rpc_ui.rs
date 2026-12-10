//! GitHub #407 §4.8, live: a UI intent crosses the wire and the client answers.
//!
//! Three rows, one per side of the fence:
//!
//! * `--mode rpc` asks a question as an `extension_ui_request` record and the
//!   answer on stdin resolves it - proven on what the **tool result** carried,
//!   because that is what the model saw (the record alone would only prove we
//!   emitted something).
//! * print mode (`-p`) has no response channel, so the same question answers its
//!   denied value and **no record** reaches stdout: the fence's non-tty half.
//! * a real pane answers on its own chrome, and no record reaches the terminal:
//!   the fence's interactive half.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use common::*;

/// How long one expected line may take before the row fails instead of hanging.
///
/// Generous on purpose: a debug WASM load plus a mock round trip on a loaded CI
/// runner is seconds, not minutes, and a wedged child must fail the row rather
/// than park it.
const LINE_BUDGET: Duration = Duration::from_secs(120);

fn install_conformance(box_: &Sandbox) {
    box_.install_component(
        "conformance",
        include_str!("../../../extensions/conformance/extension.toml"),
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm"),
    );
}

/// A child whose stdout arrives on a channel, so every wait is bounded and the
/// row can answer while the turn is still running.
struct Piped {
    child: Child,
    lines: Receiver<String>,
    stdin: std::process::ChildStdin,
    /// Every record seen so far, in arrival order: a row that waits for one
    /// kind must not lose the ones it skipped past.
    seen: std::cell::RefCell<Vec<serde_json::Value>>,
}

impl Piped {
    fn spawn(box_: &Sandbox, mock: &Mock, mode: &[&str]) -> Piped {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lca"));
        command
            .args(["--yolo", "--model", "zen-free"])
            .args(mode)
            .current_dir(box_.project())
            .env("HOME", &box_.home)
            .env("USERPROFILE", &box_.home)
            .env("OPENAI_BASE_URL", mock.url())
            .env("OPENAI_API_KEY", "test-key")
            .env("OPENAI_MODEL", "test-model")
            .env("LCA_UPDATE_CHECK", "false")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn lca");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take().expect("piped stdin");
        Piped {
            child,
            lines,
            stdin,
            seen: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// The next stdout record, or a failure that kills the child.
    fn next(&self) -> serde_json::Value {
        let record: serde_json::Value = match self.lines.recv_timeout(LINE_BUDGET) {
            Ok(line) => serde_json::from_str(&line)
                .unwrap_or_else(|err| panic!("stdout carries records only: {line:?} ({err})")),
            Err(RecvTimeoutError::Timeout) => panic!("no record within {LINE_BUDGET:?}"),
            Err(RecvTimeoutError::Disconnected) => panic!("stdout closed with no record"),
        };
        self.seen.borrow_mut().push(record.clone());
        record
    }

    fn answer(&mut self, value: serde_json::Value) {
        writeln!(self.stdin, "{value}").expect("write the response");
        self.stdin.flush().expect("flush the response");
    }

    /// Wait for the record matching `wanted`, collecting everything before it.
    fn wait_for(
        &mut self,
        mut wanted: impl FnMut(&serde_json::Value) -> bool,
    ) -> serde_json::Value {
        loop {
            let record = self.next();
            if wanted(&record) {
                return record;
            }
        }
    }

    /// Close stdin (the documented EOF shutdown) and return every record the
    /// session produced, in order.
    fn finish(mut self) -> (std::process::ExitStatus, Vec<serde_json::Value>) {
        drop(self.stdin);
        while let Ok(line) = self.lines.recv_timeout(LINE_BUDGET) {
            self.seen
                .borrow_mut()
                .push(serde_json::from_str(&line).expect("records only"));
        }
        (
            self.child.wait().expect("wait for lca"),
            self.seen.into_inner(),
        )
    }
}

/// The bytes one record carried, as the row quotes them.
fn record_bytes(record: &serde_json::Value) -> String {
    record.to_string()
}

// Verifies: gh #407 §4.8 - the round trip, on the real binary. The model calls
// the `ask-select` probe, the intent crosses as pi's `extension_ui_request`, the
// scripted client answers the pick on stdin, and the answer reaches the model as
// the tool result's text (`select: production`) - the caller received it, not
// just "a record was emitted". The second question proves the loop kept serving
// commands between them.
#[test]
fn a_headless_select_emits_a_request_and_resolves_from_the_response() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "conformance",
            r#"{"mode":"ask-select","title":"Pick a target","options":["staging","production"]}"#,
        )),
        Reply::Sse(sse_tool_call(
            "conformance",
            r#"{"mode":"ask-confirm","title":"ship?","message":"proceed?"}"#,
        )),
        Reply::Sse(sse_text_with_usage("shipped", 20, 0)),
    ]));
    let sandbox = sandbox("rpc-ui-roundtrip");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install_conformance(&sandbox);

    let mut lca = Piped::spawn(&sandbox, &mock, &["--mode", "rpc"]);
    writeln!(
        lca.stdin,
        r#"{{"id":"t1","type":"prompt","message":"ask the questions"}}"#
    )
    .expect("write the prompt");
    lca.stdin.flush().expect("flush the prompt");

    let select = lca.wait_for(|record| {
        record["type"] == "extension_ui_request" && record["method"] == "select"
    });
    let select_bytes = record_bytes(&select);
    assert!(
        select_bytes.contains("\"method\":\"select\"")
            && select_bytes.contains("\"title\":\"Pick a target\"")
            && select_bytes.contains("\"options\":[\"staging\",\"production\"]")
            && select_bytes.contains("\"timeout\":300000"),
        "the request is pi's select shape with its deadline: {select_bytes}"
    );
    lca.answer(serde_json::json!({
        "type": "extension_ui_response",
        "id": select["id"],
        "value": "production",
    }));

    let confirm = lca.wait_for(|record| {
        record["type"] == "extension_ui_request" && record["method"] == "confirm"
    });
    assert!(
        record_bytes(&confirm).contains("\"message\":\"proceed?\""),
        "the confirm carries its text too: {}",
        record_bytes(&confirm)
    );
    lca.answer(serde_json::json!({
        "type": "extension_ui_response",
        "id": confirm["id"],
        "confirmed": true,
    }));

    let (status, rest) = lca.finish();
    let results: Vec<&serde_json::Value> = rest
        .iter()
        .filter(|record| record["type"] == "tool-result")
        .collect();
    assert!(
        results.iter().any(|record| record["content"]
            .as_str()
            .is_some_and(|content| content.contains("select: production"))),
        "the model saw the pick the client made: {results:?}"
    );
    assert!(
        results.iter().any(|record| record["content"]
            .as_str()
            .is_some_and(|content| content.contains("confirm: true"))),
        "the confirm's verdict reached the model: {results:?}"
    );
    assert!(
        rest.iter()
            .any(|record| record["type"] == "turn-end" && record["status"] == "ok"),
        "the turn finished after both answers"
    );
    assert!(status.success(), "the session exits 0: {status:?}");
}

// Verifies: gh #407 §4.8 - the id rule in a live session. An answer naming an id
// nobody awaits earns a `response` record that says why, and the turn's own
// question still resolves: a stray answer is refused, never guessed at.
#[test]
fn a_stray_response_is_refused_by_name_and_the_turn_carries_on() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "conformance",
            // The multi-line intent on the live loop too: its answer is the one
            // that can hold a newline, so it proves the answer path keeps every
            // byte the client sent.
            r#"{"mode":"ask-editor","title":"Edit the note","prefill":"first line"}"#,
        )),
        Reply::Sse(sse_text_with_usage("done", 20, 0)),
    ]));
    let sandbox = sandbox("rpc-ui-stray");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install_conformance(&sandbox);

    let mut lca = Piped::spawn(&sandbox, &mock, &["--mode", "rpc"]);
    writeln!(
        lca.stdin,
        r#"{{"id":"t1","type":"prompt","message":"ask"}}"#
    )
    .expect("write the prompt");
    lca.stdin.flush().expect("flush the prompt");

    let asked = lca.wait_for(|record| record["type"] == "extension_ui_request");
    assert_eq!(asked["method"], "editor");
    assert_eq!(asked["prefill"], "first line");
    lca.answer(serde_json::json!({
        "type": "extension_ui_response",
        "id": "ui-404",
        "value": "nobody asked",
    }));
    let refused = lca.wait_for(|record| {
        record["type"] == "response" && record["command"] == "extension_ui_response"
    });
    assert_eq!(refused["success"], false);
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|error| error.contains("ui-404")),
        "the refusal names the id it could not resolve: {refused}"
    );

    lca.answer(serde_json::json!({
        "type": "extension_ui_response",
        "id": asked["id"],
        "value": "renamed\nsecond line",
    }));
    let (status, rest) = lca.finish();
    assert!(
        rest.iter().any(|record| record["type"] == "tool-result"
            && record["content"]
                .as_str()
                .is_some_and(|content| content.contains("editor: renamed\\nsecond line"))),
        "the real question still resolved after the stray one, newline and all"
    );
    // Gh #407 §4.2's fence, behaviourally: the editor intent crossed the wire and
    // answered, and **no modal editor frame was ever painted** - a mode badge is
    // a frame's bottom rule, and a headless host has no frame.
    assert!(
        !rest.iter().any(|record| {
            [" INSERT ", " NORMAL "]
                .iter()
                .any(|badge| record.to_string().contains(badge))
        }),
        "a headless host never mounts a modal editor: {rest:?}"
    );
    assert!(status.success(), "{status:?}");
}

// Verifies: gh #407 §4.8's fence, non-tty half - print mode has no channel a
// response could arrive on (its stdin carries the prompt), so the same question
// answers its denied value and **no request record is emitted**. This is the
// mode that must never grow a request: a client cannot answer one, and the turn
// would sit for the deadline.
#[test]
fn a_print_mode_run_denies_a_dialog_without_a_record() {
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call("conformance", r#"{"mode":"ask-select"}"#)),
        Reply::Sse(sse_text_with_usage("finished", 20, 0)),
    ]));
    let sandbox = sandbox("rpc-ui-print-fence");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install_conformance(&sandbox);

    let output = Command::new(env!("CARGO_BIN_EXE_lca"))
        .args([
            "--yolo",
            "--model",
            "zen-free",
            "--mode",
            "json",
            "-p",
            "ask the question",
        ])
        .current_dir(sandbox.project())
        .env("HOME", &sandbox.home)
        .env("USERPROFILE", &sandbox.home)
        .env("OPENAI_BASE_URL", mock.url())
        .env("OPENAI_API_KEY", "test-key")
        .env("OPENAI_MODEL", "test-model")
        .env("LCA_UPDATE_CHECK", "false")
        .stdin(Stdio::null())
        .output()
        .expect("run lca");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("extension_ui_request"),
        "print mode emits no request record: {stdout}"
    );
    assert!(
        stdout.contains("select: none") || stdout.contains("select: dismissed"),
        "the tool received the denied value, so the turn never waited: {stdout}"
    );
    assert!(output.status.success(), "{:?}", output.status);
}

// Verifies: gh #407 §4.8's fence, interactive half - a real pane answers the
// question on its own chrome and **no request record reaches the terminal**.
// The modal is the proof the question was asked; the absence of the record is
// the proof of which frontend answered it.
#[cfg(unix)]
#[test]
fn an_interactive_host_emits_no_request_record() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_tool_call(
            "conformance",
            r#"{"mode":"ask-confirm","title":"proceed?","message":"ask the host"}"#,
        )),
        Reply::Sse(sse_text_with_usage("the host answered", 20, 0)),
    ]));
    let sandbox = sandbox("rpc-ui-tty-fence");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install_conformance(&sandbox);

    let session = Tmux::new("rpc-ui-tty-fence");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.send(&["ask the question", "Enter"]);
    // The interface's own modal, not a record: this is the question arriving.
    session.wait_for("ask the host", std::time::Duration::from_secs(25));
    session.send(&["y"]);
    session.wait_for("the host answered", std::time::Duration::from_secs(25));

    let pane = session.capture_with_history();
    assert!(
        !pane.contains("extension_ui_request"),
        "an interactive host answers itself and emits no record: {pane}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
