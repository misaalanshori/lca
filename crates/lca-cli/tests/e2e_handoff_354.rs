//! Gh #354 on a real terminal: `/handoff` builds its document from the **live**
//! conversation, writes the artifact, and injects the document as the session's
//! next checkpoint.
//!
//! The unit rows pin the feed's rules (`crates/lca-core/tests/turns_354.rs`), the
//! engine's bound (`crates/lca-tools`'s `turn_feed_tests`) and the two delivery
//! modes' agreement (`conformance_diff`). This row is the shipped chain in one
//! pane: the handoff component installed in the sandbox, `/handoff` typed at a
//! prompt, the guest reading `lca:host/session-turns` through the ABI, summarizing
//! through `completion`, writing through `fs`, and the plan's `send-message`
//! starting the next turn with the document.
//!
//! The session is **branched** first, because the feed's whole reason to exist is
//! that it follows the tip: a guest that re-read `log.jsonl` would describe the
//! abandoned branch too, and this row would still pass. So the assertion is on the
//! summarization prompt the host actually sent (the mock records every body): it
//! quotes the live branch's turns and not the abandoned one's.
//!
//! Verifies: gh #354 acceptance 1-3, #196 step 3, ADR-0052.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The artifact directory, workspace-relative (#196).
#[cfg(unix)]
const HANDOFF_DIR: &str = ".lca/extensions/handoff";

/// The command's registered name (ADR-0012's namespacing, see the row).
#[cfg(unix)]
const HANDOFF: &str = "/handoff.handoff";

/// Install the handoff component into `sandbox`, from the committed fixture.
#[cfg(unix)]
fn install(sandbox: &Sandbox) {
    sandbox.install_component(
        "handoff",
        include_str!("../../../extensions/handoff/extension.toml"),
        include_bytes!("../../../extensions/handoff/fixtures/component.wasm"),
    );
}

/// The document the mock's completion answers with: all four sections #196
/// requires, so the artifact can be checked against the spec rather than against a
/// string this test invented.
#[cfg(unix)]
const DOCUMENT: &str = "## Completed Tasks\\n- Split the parser.\\n\\n## Architectural Decisions\\n- Lexer owns the tokens.\\n\\n## Current State\\n- Tests pass.\\n\\n## Remaining Next Steps\\n- Wire the grammar.";

// Verifies: gh #354 - `/handoff` in a branched session produces a document whose
// snapshot quotes the live branch, and the artifact lands where #196 says.
#[cfg(unix)]
#[test]
fn handoff_builds_its_snapshot_from_the_live_branch() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // Three authored turns, then the one-shot summary, then the answer to the
        // checkpoint the document starts (the plan's `send-message`).
        Reply::Sse(sse_text("answer one")),
        Reply::Sse(sse_text("answer two")),
        Reply::Sse(sse_text("answer three")),
        Reply::Sse(sse_text(DOCUMENT)),
        Reply::Sse(sse_text("checkpoint received")),
    ]));
    let sandbox = sandbox("tui-handoff-354");
    sandbox.approve_loopback_net(serde_json::json!({}));
    install(&sandbox);

    let session = Tmux::new("handoff-354");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    // Two turns, so there is something to hand off and something to abandon.
    session.send(&["alpha question", "Enter"]);
    session.wait_for("answer one", std::time::Duration::from_secs(30));
    session.send(&["beta question", "Enter"]);
    session.wait_for("answer two", std::time::Duration::from_secs(30));

    // Branch at the FIRST row, so the second turn really is abandoned (the gh #37
    // journey): the picker opens on the tip, and `Enter` branches at the selected
    // row, so the cursor has to walk to the top first. Waiting for the picker's own
    // title rather than for a message it also shows in the transcript is the
    // difference between "the modal is up" and "that text is somewhere".
    session.send(&["/tree", "Enter"]);
    session.wait_for("Message branches", std::time::Duration::from_secs(20));
    session.send(&["up", "up", "up", "up"]);
    session.send(&["Enter"]);
    session.wait_for(
        "Restore code to that turn's checkpoint",
        std::time::Duration::from_secs(20),
    );
    session.send(&["Down", "Enter"]); // keep files, then branch
    session.wait_for("branched at", std::time::Duration::from_secs(20));
    session.send(&["gamma question", "Enter"]);
    session.wait_for("answer three", std::time::Duration::from_secs(30));

    // The command under test. Its **registered** name is `handoff.handoff`: an
    // installed extension namespaces as `<extension>.<command>` (ADR-0012/ADR-0019),
    // and the extension is called `handoff` too. Typing `/handoff` reaches it
    // through the editor's completion; a row that typed the short form would be
    // testing the popup, not the feed.
    session.send(&[HANDOFF, " focus on the parser", "Enter"]);
    let pane = session.wait_for("handoff written to", std::time::Duration::from_secs(60));
    assert!(
        pane.contains(HANDOFF_DIR),
        "the notice names the artifact's directory (#196):\n{pane}"
    );
    // The document is the session's next checkpoint: its `send-message` started a
    // turn, and the reader sees the document itself.
    let injected = session.wait_for("checkpoint received", std::time::Duration::from_secs(60));
    assert!(
        injected.contains("Completed Tasks") || injected.contains("Split the parser"),
        "the handoff document is in the transcript:\n{injected}"
    );

    // The artifact: #196's path, #196's four sections, and the inline instructions
    // steering it.
    let mut artifact: Option<String> = None;
    for _ in 0..50 {
        let dir = sandbox.root.join("project").join(HANDOFF_DIR);
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if let Ok(text) = std::fs::read_to_string(entry.path()) {
                    artifact = Some(text);
                }
            }
        }
        if artifact.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let artifact = artifact.unwrap_or_else(|| {
        panic!(
            "no artifact under {}:\n{}",
            sandbox.root.join("project").join(HANDOFF_DIR).display(),
            session.capture()
        )
    });
    for section in [
        "## Completed Tasks",
        "## Architectural Decisions",
        "## Current State",
        "## Remaining Next Steps",
    ] {
        assert!(artifact.contains(section), "missing {section}:\n{artifact}");
    }
    assert!(
        artifact.contains("Steered by: focus on the parser"),
        "the inline instructions reach the document:\n{artifact}"
    );
    assert!(
        artifact.starts_with("# Session Handoff"),
        "the artifact is self-describing:\n{artifact}"
    );

    // The snapshot itself: the completion request the host sent quotes the live
    // branch's turns and not the abandoned one. This is what makes the row about
    // the **feed** rather than about a `cat` of the workspace.
    let body = mock
        .bodies()
        .into_iter()
        .find(|body| body.contains("Session transcript (newest first)"))
        .unwrap_or_else(|| panic!("no summarization request reached the provider"));
    assert!(
        body.contains("alpha question") || body.contains("answer one"),
        "the live branch's first turn is in the snapshot:\n{body}"
    );
    assert!(
        body.contains("gamma question") || body.contains("answer three"),
        "and its continuation:\n{body}"
    );
    assert!(
        !body.contains("beta question"),
        "the abandoned branch is not: the feed follows the tip\n{body}"
    );
    assert!(
        body.contains("focus on the parser"),
        "and the instructions steered it:\n{body}"
    );
}
