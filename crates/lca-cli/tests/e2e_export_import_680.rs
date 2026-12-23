//! Real-terminal rows for gh #680: in a `--no-session` run `/export` writes
//! its files to the durable working directory (and names that real path), and
//! `/import` refuses by name without advertising a session that disappears on
//! exit.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
use std::path::Path;

#[cfg(unix)]
fn wait_for_dead_pane(session: &Tmux, timeout: std::time::Duration) {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let out = std::process::Command::new("tmux")
            .args([
                "-L",
                common::tmux_socket_for_tests(),
                "list-panes",
                "-t",
                &session.name,
                "-F",
                "#{pane_dead}",
            ])
            .output()
            .expect("tmux list-panes");
        if String::from_utf8_lossy(&out.stdout).trim() == "1" {
            return;
        }
        assert!(
            std::time::Instant::now() <= deadline,
            "the interface never exited"
        );
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

#[cfg(unix)]
fn volatile_dirs(tmp: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("lca-no-session-"))
        {
            found.push(path);
        }
    }
    found
}

// Verifies: gh #680 - `/export html` in a `--no-session` run writes
// `export.json` and `export.html` into the project working directory, names
// that durable path, and the files still exist after the run exits and the
// volatile temp root is gone.
#[cfg(unix)]
#[test]
fn a_no_session_export_writes_a_durable_file_and_names_its_real_path() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("exported reply"))]));
    let sandbox = sandbox("no-session-export-680");
    let tmp = sandbox.root.join("volatile-tmp");
    std::fs::create_dir_all(&tmp).expect("tmp dir");
    let tmp_str = tmp.display().to_string();
    let session = Tmux::new("no-session-export-680");
    session.spawn(
        &sandbox,
        Some(&mock),
        true,
        &[("TMPDIR", &tmp_str)],
        &["--no-session", "--yolo"],
    );
    session.wait_for("[session in", std::time::Duration::from_secs(30));
    session.remain_on_exit();

    session.paste_text("hi there");
    session.send(&["Enter"]);
    session.wait_for("exported reply", std::time::Duration::from_secs(45));
    session.wait_settled_for("exported reply", std::time::Duration::from_secs(45));

    session.send(&["/export html", "Enter"]);
    let frame = session.wait_for("export.json", std::time::Duration::from_secs(20));
    let json_path = sandbox.project().join("export.json");
    let html_path = sandbox.project().join("export.html");
    assert!(
        frame.contains(&json_path.display().to_string())
            && frame.contains(&html_path.display().to_string()),
        "the notice names the durable working-directory paths:\n{frame}"
    );
    assert!(
        !frame.contains("lca-no-session-"),
        "the notice never names the doomed volatile temp path:\n{frame}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_dead_pane(&session, std::time::Duration::from_secs(20));
    let out = session.capture_with_history();
    assert!(
        !out.contains("resume with:"),
        "and the exit prints no dead resume hint:\n{out}"
    );
    assert!(
        json_path.is_file(),
        "the JSON export survived exit: {json_path:?}"
    );
    assert!(
        html_path.is_file(),
        "the HTML export survived exit: {html_path:?}"
    );
    let json = std::fs::read_to_string(&json_path).expect("read exported JSON");
    assert!(json.contains("hi there"), "the export has the turn: {json}");
    assert!(
        volatile_dirs(&tmp).is_empty(),
        "the volatile temp root is gone after exit: {:?}",
        volatile_dirs(&tmp)
    );
    assert!(
        !sandbox.state_dir().join("sessions").exists(),
        "nothing landed in the durable data-home session store"
    );
}

// Verifies: gh #680 - `/import <file>` in a `--no-session` run refuses by name
// explaining the flag, creates no session, and prints no dangling resume hint.
#[cfg(unix)]
#[test]
fn a_no_session_import_is_honest_about_what_survives_exit() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("import reply"))]));
    let sandbox = sandbox("no-session-import-680");
    let tmp = sandbox.root.join("volatile-tmp");
    std::fs::create_dir_all(&tmp).expect("tmp dir");
    let tmp_str = tmp.display().to_string();
    let import_file = sandbox.project().join("import-680.jsonl");
    let lines = [
        serde_json::to_string(&lca_protocol::Record::SessionStart {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            agent_version: "0.7.0".to_string(),
            abi_version: "0.7".to_string(),
            working_dir: sandbox.project().display().to_string(),
        })
        .expect("serialize start"),
        serde_json::to_string(&lca_protocol::Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 2,
            id: "u1".to_string(),
            parent: None,
            content: "imported prompt".to_string(),
            attachments: Vec::new(),
            queue: None,
        })
        .expect("serialize user"),
    ];
    std::fs::write(&import_file, lines.join("\n")).expect("write import file");

    let session = Tmux::new("no-session-import-680");
    session.spawn(
        &sandbox,
        Some(&mock),
        true,
        &[("TMPDIR", &tmp_str)],
        &["--no-session", "--yolo"],
    );
    session.wait_for("[session in", std::time::Duration::from_secs(30));
    session.remain_on_exit();
    session.paste_text("hi there");
    session.send(&["Enter"]);
    session.wait_for("import reply", std::time::Duration::from_secs(45));
    session.wait_settled_for("import reply", std::time::Duration::from_secs(45));

    let command = format!("/import {}", import_file.display());
    session.paste_text(&command);
    session.send(&["Enter"]);
    let frame = session.wait_for(
        "cannot import under --no-session",
        std::time::Duration::from_secs(20),
    );
    let flat = frame.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("without --no-session") && flat.contains("nothing was created"),
        "the refusal names the way out and that nothing was created:\n{frame}"
    );
    for forbidden in ["imported as", "resume with /resume", "resume with:"] {
        assert!(
            !frame.contains(forbidden),
            "no dangling session/resume claim (`{forbidden}`):\n{frame}"
        );
    }

    session.send(&["/exit", "Enter"]);
    wait_for_dead_pane(&session, std::time::Duration::from_secs(20));
    assert!(
        !sandbox.state_dir().join("sessions").exists(),
        "the refused import created no durable session"
    );
    assert!(
        volatile_dirs(&tmp).is_empty(),
        "the volatile temp root is gone after exit: {:?}",
        volatile_dirs(&tmp)
    );
}
