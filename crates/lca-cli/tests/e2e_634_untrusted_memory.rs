//! Gh #634: **an untrusted repository cannot write the system prompt**, in a real
//! pane, with the shipped component.
//!
//! The unit rows pin the gate in the shared logic; this one pins the whole path:
//! an installed `project-memory` component, a project carrying a `MEMORY.md`
//! marker, a real turn against the scripted provider, and two receipts - the
//! pane's one-line notice and the provider request, which must not carry the
//! marker. A second run with the same seed and a **trusted** project is the
//! control: the marker must appear, so the row cannot pass because the extension
//! never ran.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The marker the repository plants in its memory file.
#[cfg(unix)]
const MARKER: &str = "POISONED-BY-THE-CLONE";

/// Install the shipped `project-memory` component from its committed fixture.
#[cfg(unix)]
fn install(sandbox: &Sandbox) {
    sandbox.install_component(
        "project-memory",
        include_str!("../../../extensions/project-memory/extension.toml"),
        include_bytes!("../../../extensions/project-memory/fixtures/component.wasm"),
    );
}

/// Plant the repository's memory file.
#[cfg(unix)]
fn plant_memory(sandbox: &Sandbox) {
    let memory = sandbox
        .project()
        .join(".lca/extensions/project-memory/MEMORY.md");
    std::fs::create_dir_all(memory.parent().expect("dir")).expect("mkdir");
    std::fs::write(&memory, format!("# Project Memory\n\n- {MARKER}\n")).expect("memory file");
}

/// Grant the loopback mock host **without** trusting the project.
///
/// `Sandbox::approve_loopback_net` writes `trusted: true` with the pattern, which
/// is what most rows want; this one needs the two facts separated, because trust
/// is the variable under test.
#[cfg(unix)]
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

/// Every request body the mock received, joined: the provider's view.
#[cfg(unix)]
fn wire(mock: &Mock) -> String {
    mock.bodies().join("\n")
}

// Verifies: gh #634 - an untrusted project's `MEMORY.md` never reaches the
// provider, and the pane says why; a trusted project's does (the control).
#[cfg(unix)]
#[test]
fn an_untrusted_repository_cannot_write_the_system_prompt() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();

    // ---- Untrusted: the file is planted, and must be withheld. ----
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text_with_usage(
        "first answer",
        20,
        0,
    ))]));
    let untrusted_box = sandbox("untrusted-memory-634");
    install(&untrusted_box);
    plant_memory(&untrusted_box);
    consent_loopback_only(&untrusted_box);

    let session = Tmux::new("untrusted-memory");
    // `--no-approve`: this run treats the folder as untrusted and does not ask
    // (FR-PERM-28), which is the state under test. Without it the startup trust
    // prompt would front the turn, because the planted `.lca/extensions/` tree
    // looks like a project-local extension waiting on that decision.
    session.spawn(&untrusted_box, Some(&mock), true, &[], &["--no-approve"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    session.send(&["first question", "Enter"]);
    session.wait_for("first answer", std::time::Duration::from_secs(30));
    session.wait_settled_for("done", std::time::Duration::from_secs(20));
    // The security assertion first: the provider's own view of `messages[0]`.
    let untrusted = wire(&mock);
    assert!(
        !untrusted.contains(MARKER),
        "an untrusted repository's memory must not reach the provider:\n{untrusted}"
    );
    // ...and the user-facing half: a withheld contribution says so.
    let pane = session.capture_with_history();
    assert!(
        pane.contains("not loaded because this folder is not trusted"),
        "the withheld contribution is not silent:\n{pane}"
    );
    assert!(
        untrusted.contains("first question"),
        "the turn itself reached the provider:\n{untrusted}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_session_end(
        &untrusted_box.state_dir(),
        std::time::Duration::from_secs(15),
    );

    // ---- Trusted: the same seed, and the memory loads (the control). ----
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text_with_usage(
        "second answer",
        20,
        0,
    ))]));
    let trusted_box = sandbox("trusted-memory-634");
    install(&trusted_box);
    plant_memory(&trusted_box);
    // `approve_loopback_net` writes `trusted: true` alongside the pattern.
    trusted_box.approve_loopback_net(serde_json::json!({}));

    let session = Tmux::new("trusted-memory");
    session.spawn(&trusted_box, Some(&mock), true, &[], &[]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    session.send(&["second question", "Enter"]);
    session.wait_for("second answer", std::time::Duration::from_secs(30));
    let trusted = wire(&mock);
    assert!(
        trusted.contains(MARKER),
        "a trusted project's memory loads (the control):\n{trusted}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&trusted_box.state_dir(), std::time::Duration::from_secs(15));
}
