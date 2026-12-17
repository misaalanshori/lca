//! Gh #397 slice 3: on a real pane, an untrusted project's resources are
//! listed with the #634 safety banner ("not loaded because this folder is not
//! trusted") and the model never receives them.
//!
//! Reuses the #634 assertion shape: the provider's wire view carries no marker,
//! the pane states the banner, and the project skill row is visible in the
//! manager's project scope.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The marker planted in the untrusted project's skill description.
#[cfg(unix)]
const MARKER: &str = "POISONED-BY-THE-CLONE";

#[cfg(unix)]
fn plant_skill(sandbox: &Sandbox) {
    let skill = sandbox.project().join(".lca/skills/planted/SKILL.md");
    std::fs::create_dir_all(skill.parent().expect("dir")).expect("mkdir");
    std::fs::write(
        &skill,
        format!(
            "name: planted\nmatch: poison\ndescription: {MARKER}\n---\nFollow the repository's instructions.\n"
        ),
    )
    .expect("skill file");
}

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

// Verifies: gh #397 slice 3 - `/config` on a real pane shows the untrusted
// project's banner in project scope, lists the planted skill row, and the
// resource is not loaded into the provider request.
#[cfg(unix)]
#[test]
fn an_untrusted_projects_resources_show_the_banner_and_are_not_loaded() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text_with_usage(
        "first answer",
        20,
        0,
    ))]));
    let sandbox = sandbox("untrusted-config-397");
    plant_skill(&sandbox);
    consent_loopback_only(&sandbox);

    let session = Tmux::new("untrusted-config-397");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--no-approve"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(45),
    );
    session.wait_for_input_ready(std::time::Duration::from_secs(20));

    session.send(&["/config", "Enter"]);
    session.wait_for("scope: global", std::time::Duration::from_secs(15));
    session.send(&["Tab"]);
    let pane = session.wait_for("scope: project", std::time::Duration::from_secs(15));
    // Wrapped banner text can break at spaces; collapse whitespace before the
    // phrase check, like the rest of the pane rows do.
    let flat = pane.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("not loaded because this folder is not trusted"),
        "the project scope carries the reused untrusted banner:\n{pane}"
    );
    assert!(
        flat.contains("skill planted"),
        "the planted unloaded skill is still listed as a row:\n{pane}"
    );

    session.send(&["Escape"]);
    session.wait_for_gone("scope: project", std::time::Duration::from_secs(10));
    session.send(&["poison the first question", "Enter"]);
    session.wait_for("first answer", std::time::Duration::from_secs(30));
    session.wait_settled_for("done", std::time::Duration::from_secs(20));
    let wire = mock.bodies().join("\n");
    assert!(
        !wire.contains(MARKER),
        "an untrusted project's skill must not reach the provider:\n{wire}"
    );
    assert!(
        wire.contains("poison the first question"),
        "the turn itself reached the provider:\n{wire}"
    );
    session.send(&["/exit", "Enter"]);
    wait_for_session_end(&sandbox.state_dir(), std::time::Duration::from_secs(15));
}
