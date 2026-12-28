//! Gh #677: untrusted project `.lca` readers are gated by trust.
//!
//! The behavioural receipts: headless turns prove a project
//! `.lca/extensions.toml` rule neither hides a packaged skill nor gets read
//! while untrusted (and applies after trust), global rules apply in both
//! states; a real pane proves `/help`/template expansion hide project prompts
//! until `/trust` + `/reload`; another proves `/config` ignores project
//! overrides and refuses Project writes naming `/trust` while Global still works.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;
use std::path::Path;
#[cfg(unix)]
use std::time::Duration;

const SKILL_MARKER: &str = "PACKAGED-SKILL-MARKER-677";

fn plant_packaged_skill(state_dir: &Path) {
    let dir = state_dir.join("extensions/demo-pack");
    let skill = dir.join("resources/skills/demo/SKILL.md");
    std::fs::create_dir_all(skill.parent().expect("skill dir")).expect("mkdir");
    let manifest = "name = \"demo-pack\"\nversion = \"1.0.0\"\nabi = \"0.7\"\nworlds = []\nresources = [\"skills\"]\n";
    std::fs::write(dir.join("extension.toml"), manifest).expect("manifest");
    std::fs::write(
        &skill,
        format!("name: demo\ndescription: {SKILL_MARKER}\n---\nPackaged instructions.\n"),
    )
    .expect("skill");
    std::fs::write(
        state_dir.join("extensions/lockfile.json"),
        r#"{"version":1,"extensions":{"demo-pack":{"digest":"sha256:00","source":"local:demo","commit":"","grant_hash":"","version":"1.0.0","abi":"0.7"}}}"#,
    )
    .expect("lockfile");
}

fn write_grants(sandbox: &Sandbox, trusted: bool) {
    let project = std::fs::canonicalize(sandbox.project()).expect("canonical project");
    let mut entry = serde_json::json!({ "net_patterns": ["127.0.0.1"] });
    if trusted {
        entry["trusted"] = serde_json::json!(true);
    }
    let grants = serde_json::json!({
        "version": 1,
        "projects": { project.to_string_lossy(): entry },
    });
    std::fs::create_dir_all(sandbox.state_dir()).expect("mkdir lca");
    std::fs::write(
        sandbox.state_dir().join("grants.json"),
        serde_json::to_vec_pretty(&grants).expect("grants serialize"),
    )
    .expect("write grants");
}

fn run_headless(runtime: &tokio::runtime::Runtime, sandbox: &Sandbox) -> String {
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("ok"))]));
    let output = sandbox.run(Some(&mock), &["-p", "hi", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "headless turn failed: {}",
        stderr(&output)
    );
    mock.bodies().join("\n")
}

// Verifies: gh #677 - an untrusted project's `.lca/extensions.toml` hide rule
// does not remove a packaged skill from the system prompt; after trust it
// does; a global `~/.lca/extensions.toml` rule applies in both trust states.
#[test]
fn an_untrusted_project_extensions_toml_never_hides_a_packaged_skill() {
    let runtime = rt();
    let sandbox = sandbox("untrusted-selection-677");
    plant_packaged_skill(&sandbox.state_dir());
    let selection = sandbox.project().join(".lca/extensions.toml");
    std::fs::create_dir_all(selection.parent().expect("lca dir")).expect("mkdir");
    std::fs::write(
        &selection,
        "[extensions.\"demo-pack\"]\nresources = [\"-skills/demo/SKILL.md\"]\n",
    )
    .expect("project selection");

    write_grants(&sandbox, false);
    let untrusted_wire = run_headless(&runtime, &sandbox);
    assert!(
        untrusted_wire.contains(SKILL_MARKER),
        "untrusted project rule must not hide the packaged skill:\n{untrusted_wire}"
    );

    write_grants(&sandbox, true);
    let trusted_wire = run_headless(&runtime, &sandbox);
    assert!(
        !trusted_wire.contains(SKILL_MARKER),
        "after trust the project rule hides the packaged skill:\n{trusted_wire}"
    );

    // Global rule alone: applies in both untrusted and trusted folders.
    std::fs::remove_file(&selection).expect("remove project selection");
    std::fs::write(
        sandbox.state_dir().join("extensions.toml"),
        "[extensions.\"demo-pack\"]\nresources = [\"-skills/demo/SKILL.md\"]\n",
    )
    .expect("global selection");
    write_grants(&sandbox, false);
    let untrusted_global = run_headless(&runtime, &sandbox);
    assert!(
        !untrusted_global.contains(SKILL_MARKER),
        "global rule applies while untrusted:\n{untrusted_global}"
    );
    write_grants(&sandbox, true);
    let trusted_global = run_headless(&runtime, &sandbox);
    assert!(
        !trusted_global.contains(SKILL_MARKER),
        "global rule applies while trusted:\n{trusted_global}"
    );
}

#[cfg(unix)]
fn wait_history(session: &Tmux, needle: &str, timeout: Duration) -> String {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let pane = session.capture_with_history();
        if pane.contains(needle) {
            return pane;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "`{needle}` never appeared in history:\n{pane}"
        );
        std::thread::sleep(Duration::from_millis(120));
    }
}

#[cfg(unix)]
fn wait_file_contains(path: &Path, needle: &str, timeout: Duration) -> String {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if text.contains(needle) {
            return text;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{} never contained `{needle}`: {text}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

// Verifies: gh #677 - in a real pane an untrusted project's prompt template is
// absent from `/help` (while the global one loads), expanding the shared name
// uses the global body, and after `/trust` + `/reload` the project template
// appears and overrides the user's.
#[cfg(unix)]
#[test]
fn an_untrusted_project_prompt_template_appears_only_after_trust() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("unused"))]));
    let sandbox = sandbox("untrusted-prompts-677");
    let user = sandbox.state_dir().join("prompts");
    std::fs::create_dir_all(&user).expect("mkdir user prompts");
    std::fs::write(
        user.join("review677.md"),
        "---\ndescription: Global review 677\n---\nUSER-BODY-677",
    )
    .expect("user template");
    let project = sandbox.project().join(".lca/prompts");
    std::fs::create_dir_all(&project).expect("mkdir project prompts");
    std::fs::write(
        project.join("review677.md"),
        "---\ndescription: Project review 677\n---\nPROJECT-BODY-677",
    )
    .expect("project template");
    std::fs::write(
        project.join("private677.md"),
        "---\ndescription: Project only 677\n---\nPRIVATE-BODY-677",
    )
    .expect("project-only template");

    write_grants(&sandbox, false);
    let session = Tmux::new("gh677-prompts");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--no-approve"]);
    session.wait_for("openai-compatible/test-model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["/help", "Enter"]);
    session.wait_for("/reload - re-run discovery", Duration::from_secs(15));
    let history = session.capture_with_history();
    assert!(
        history.contains("/review677"),
        "the global template is listed while untrusted:\n{history}"
    );
    assert!(
        !history.contains("/private677"),
        "the untrusted project-only template is hidden:\n{history}"
    );

    session.send(&["/review677", "Enter"]);
    let pane = session.wait_for("USER-BODY-677", Duration::from_secs(15));
    assert!(
        !pane.contains("PROJECT-BODY-677"),
        "expanding while untrusted uses the user body:\n{pane}"
    );
    session.send(&["C-u"]);
    session.wait_for_gone("USER-BODY-677", Duration::from_secs(15));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["/trust", "Enter"]);
    session.wait_for("Trust this project (remember)", Duration::from_secs(15));
    session.send(&["Enter"]);
    // `/trust` itself returns the trusted notice; wait for the picker to close.
    session.wait_for_gone("Trust this project", Duration::from_secs(15));
    session.wait_for_input_ready(Duration::from_secs(20));
    session.send(&["/reload", "Enter"]);
    session.wait_for("reloaded:", Duration::from_secs(30));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["/help", "Enter"]);
    wait_history(&session, "/private677", Duration::from_secs(15));

    session.send(&["/review677", "Enter"]);
    let pane = session.wait_for("PROJECT-BODY-677", Duration::from_secs(15));
    assert!(
        pane.contains("PROJECT-BODY-677"),
        "after trust the project template overrides the user one:\n{pane}"
    );
    session.send(&["C-u"]);
    session.wait_for_gone("PROJECT-BODY-677", Duration::from_secs(15));
    session.wait_for_input_ready(Duration::from_secs(20));
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, Duration::from_secs(15));
}

// Verifies: gh #677 - `/config` in an untrusted folder paints the banner and
// ignores the project selection override (Global rules still show), refuses a
// Project-scope toggle naming `/trust` leaving the file untouched, and still
// writes a Global-scope toggle.
#[cfg(unix)]
#[test]
fn the_config_manager_ignores_untrusted_project_rules_and_refuses_project_toggles() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("unused"))]));
    let sandbox = sandbox("untrusted-config-677");
    plant_packaged_skill(&sandbox.state_dir());
    let project_file = sandbox.project().join(".lca/extensions.toml");
    std::fs::create_dir_all(project_file.parent().expect("lca dir")).expect("mkdir");
    let planted = "[extensions.\"demo-pack\"]\nresources = [\"-skills/demo/SKILL.md\"]\n";
    std::fs::write(&project_file, planted).expect("project selection");

    let session = Tmux::new("gh677-config");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--no-approve"]);
    session.wait_for("openai-compatible/test-model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["/config", "Enter"]);
    session.wait_for("scope: global", Duration::from_secs(15));
    session.send(&["Tab"]);
    let pane = session.wait_for("scope: project", Duration::from_secs(15));
    let flat = pane.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("not loaded because this folder is not trusted"),
        "untrusted banner is shown:\n{pane}"
    );
    assert!(
        !flat.contains("off · -skills/demo/SKILL.md"),
        "the project override is not painted as an active rule:\n{pane}"
    );
    session.send(&["End"]);
    session.wait_for("> skill demo [on]", Duration::from_secs(15));
    session.send(&["Enter"]);
    let history = wait_history(&session, "could not save", Duration::from_secs(15));
    assert!(
        history.contains("run /trust") && history.contains("nothing changed"),
        "the refused Project toggle names `/trust` and says nothing changed:\n{history}"
    );
    assert_eq!(
        std::fs::read_to_string(&project_file).expect("project file"),
        planted,
        "the refused toggle left the project file untouched"
    );

    session.send(&["Tab"]);
    session.wait_for("scope: global", Duration::from_secs(15));
    session.send(&["End"]);
    session.wait_for("> skill demo [on]", Duration::from_secs(15));
    session.send(&["Enter"]);
    let global = wait_file_contains(
        &sandbox.state_dir().join("extensions.toml"),
        "-skills/demo/SKILL.md",
        Duration::from_secs(15),
    );
    assert!(global.contains("-skills/demo/SKILL.md"), "{global}");
    assert_eq!(
        std::fs::read_to_string(&project_file).expect("project file"),
        planted,
        "the global write left the project file untouched"
    );
    session.send(&["Escape"]);
    session.wait_for_gone("scope: global", Duration::from_secs(15));
    session.wait_for_input_ready(Duration::from_secs(20));
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, Duration::from_secs(15));
}

// Verifies: gh #677 - a mid-session `/trust` applies the project selection
// rule on the next turn (no `/reload` needed, because the live agent config is
// refreshed), and revoking trust reverts packaged skills to the global
// selection.
#[cfg(unix)]
#[test]
fn a_mid_session_trust_toggles_the_project_selection_rule_and_revocation_reverts_it() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text("first reply")),
        Reply::Sse(sse_text("second reply")),
        Reply::Sse(sse_text("third reply")),
    ]));
    let sandbox = sandbox("trust-selection-677");
    plant_packaged_skill(&sandbox.state_dir());
    let selection = sandbox.project().join(".lca/extensions.toml");
    std::fs::create_dir_all(selection.parent().expect("lca dir")).expect("mkdir");
    std::fs::write(
        &selection,
        "[extensions.\"demo-pack\"]\nresources = [\"-skills/demo/SKILL.md\"]\n",
    )
    .expect("project selection");
    write_grants(&sandbox, false);

    let turns = |mock: &Mock| -> Vec<String> {
        mock.bodies()
            .into_iter()
            .filter(|body| body.contains("\"messages\""))
            .collect()
    };
    let session = Tmux::new("gh677-selection-trust");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--no-approve"]);
    session.wait_for("openai-compatible/test-model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["first question", "Enter"]);
    session.wait_for("first reply", Duration::from_secs(30));
    session.wait_settled_for("first reply", Duration::from_secs(20));
    assert!(
        turns(&mock)[0].contains(SKILL_MARKER),
        "untrusted turn still advertises the packaged skill"
    );

    session.send(&["/trust", "Enter"]);
    session.wait_for("Trust this project (remember)", Duration::from_secs(15));
    session.send(&["Enter"]);
    session.wait_for_gone("Trust this project", Duration::from_secs(15));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["second question", "Enter"]);
    session.wait_for("second reply", Duration::from_secs(30));
    session.wait_settled_for("second reply", Duration::from_secs(20));
    let bodies = turns(&mock);
    assert!(
        bodies.len() >= 2 && !bodies[1].contains(SKILL_MARKER),
        "after /trust the project rule hides the packaged skill: {}",
        bodies.get(1).cloned().unwrap_or_default()
    );

    session.send(&["/trust", "Enter"]);
    session.wait_for("Trust this project (remember)", Duration::from_secs(15));
    session.send(&["Down", "Down", "Enter"]);
    session.wait_for_gone("Trust this project", Duration::from_secs(15));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["third question", "Enter"]);
    session.wait_for("third reply", Duration::from_secs(30));
    session.wait_settled_for("third reply", Duration::from_secs(20));
    let bodies = turns(&mock);
    assert!(
        bodies.len() >= 3 && bodies[2].contains(SKILL_MARKER),
        "revoking trust reverts to the global selection: {}",
        bodies.get(2).cloned().unwrap_or_default()
    );
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, Duration::from_secs(15));
}

// Verifies: gh #716 - answering "Trust this project (this session only)" in the
// interface makes the next turn carry the project's `AGENTS.md`.
#[cfg(unix)]
#[test]
fn trusting_for_the_session_loads_the_projects_rules() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text("first reply")),
        Reply::Sse(sse_text("second reply")),
    ]));
    let sandbox = sandbox("716-session-trust-tmux");
    std::fs::write(sandbox.project().join("AGENTS.md"), "RULE-716\n").expect("AGENTS.md");
    write_grants(&sandbox, false);
    let turns = |mock: &Mock| -> Vec<String> {
        mock.bodies()
            .into_iter()
            .filter(|body| body.contains("\"messages\""))
            .collect()
    };
    let session = Tmux::new("gh716-session-trust");
    session.spawn(&sandbox, Some(&mock), true, &[], &["--no-approve"]);
    session.wait_for("openai-compatible/test-model", Duration::from_secs(90));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["first question", "Enter"]);
    session.wait_for("first reply", Duration::from_secs(30));
    session.wait_settled_for("first reply", Duration::from_secs(20));
    assert!(
        !turns(&mock)[0].contains("RULE-716"),
        "untrusted turn has no project rules"
    );

    session.send(&["/trust", "Enter"]);
    session.wait_for("Trust this project (remember)", Duration::from_secs(15));
    session.send(&["Down", "Enter"]);
    session.wait_for_gone("Trust this project", Duration::from_secs(15));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["second question", "Enter"]);
    session.wait_for("second reply", Duration::from_secs(30));
    session.wait_settled_for("second reply", Duration::from_secs(20));
    let bodies = turns(&mock);
    assert!(
        bodies.len() >= 2 && bodies[1].contains("RULE-716"),
        "after session trust the next turn carries AGENTS.md: {}",
        bodies.get(1).cloned().unwrap_or_default()
    );
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, Duration::from_secs(15));
}
