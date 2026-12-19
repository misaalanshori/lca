//! Gh #411 in a real tmux pane: the interactive `/bug` flow asks for the
//! description, offers the transcript or the summary alternative, shows the
//! inspection gate, writes only on confirm, and leaves nothing on disk on
//! Escape. The model summary runs against the loopback mock through the
//! session's own provider backend.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
fn wait_for_file(
    dir: &std::path::Path,
    prefix: &str,
    suffix: &str,
    timeout: Duration,
) -> std::path::PathBuf {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(prefix) && name.ends_with(suffix) && entry.path().is_file() {
                    return entry.path();
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            let left: Vec<String> = std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            panic!(
                "no {prefix}*{suffix} file in {} (saw {left:?})",
                dir.display()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(unix)]
fn zip_entries(path: &std::path::Path) -> (Vec<String>, Vec<(String, String)>) {
    let file = std::fs::File::open(path).expect("open bundle");
    let mut archive = zip::ZipArchive::new(file).expect("zip archive");
    let mut names = Vec::new();
    let mut bodies = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).expect("zip entry");
        let name = entry.name().expect("entry name").to_string();
        let mut body = String::new();
        std::io::Read::read_to_string(&mut entry, &mut body).expect("read entry");
        names.push(name.clone());
        bodies.push((name, body));
    }
    names.sort();
    (names, bodies)
}

// Verifies: gh #411 AC1 - `/bug` asks what happened and what was expected,
// shows the staged inspection (path, sizes, record count, scrub count), and
// writes the bundle only after `y`.
#[cfg(unix)]
#[test]
fn interactive_bug_asks_describes_inspects_and_writes_on_confirm() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("unused"))]));
    let sandbox = sandbox("bug-411-transcript");
    sandbox.approve_loopback_net(serde_json::json!({}));

    let session = Tmux::new("bug-411-transcript");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("[session in", Duration::from_secs(30));
    session.wait_for_input_ready(Duration::from_secs(20));

    // Seed one turn so the transcript has a pasted fake secret and a normal line.
    session.send(&["say a thing", "Enter"]);
    session.wait_for("unused", Duration::from_secs(40));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["/bug", "Enter"]);
    let pane = session.wait_for("bug report - what happened?", Duration::from_secs(20));
    assert!(
        pane.contains("What went wrong?"),
        "the first description prompt shows:\n{pane}"
    );
    session.send(&["the save button lost my draft", "Enter"]);
    let pane = session.wait_for("bug report - what did you expect?", Duration::from_secs(20));
    assert!(
        pane.contains("the save button lost my draft"),
        "the second prompt carries the first answer:\n{pane}"
    );
    session.send(&["the draft should stay", "Enter"]);
    let pane = session.wait_for("include transcript or summarize?", Duration::from_secs(20));
    assert!(
        pane.contains("Summarize instead") && pane.contains("include transcript"),
        "the mode screen offers both paths:\n{pane}"
    );

    // Transcript choice via Enter opens the inspection gate; no zip before y.
    session.send(&["Enter"]);
    let pane = session.wait_for(
        "bug bundle - review before sharing",
        Duration::from_secs(20),
    );
    for fact in [
        "report.txt",
        "session.jsonl",
        "meta.json",
        "session records:",
        "scrubbed",
        "staged at:",
        "zip will be:",
        "y write the bundle",
    ] {
        assert!(
            pane.contains(fact),
            "the inspection shows {fact:?}:\n{pane}"
        );
    }
    let project = sandbox.project();
    assert!(
        std::fs::read_dir(&project)
            .expect("project dir")
            .flatten()
            .all(|entry| !entry.file_name().to_string_lossy().starts_with("lca-bug-")),
        "no zip exists before confirm"
    );

    session.send(&["y"]);
    let pane = session.wait_for("wrote", Duration::from_secs(20));
    let flat = pane.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("share it explicitly"),
        "the notice says the bundle is written locally:\n{pane}"
    );
    let zip = wait_for_file(&project, "lca-bug-", ".zip", Duration::from_secs(10));
    let (names, bodies) = zip_entries(&zip);
    assert_eq!(names, vec!["meta.json", "report.txt", "session.jsonl"]);
    let report = bodies
        .iter()
        .find(|(name, _)| name == "report.txt")
        .map(|(_, body)| body.as_str())
        .expect("report entry");
    assert!(
        report.contains("what happened: the save button lost my draft")
            && report.contains("what did you expect: the draft should stay"),
        "the answers landed in report.txt:\n{report}"
    );
    assert!(report.contains("mode: transcript"), "{report}");
    let meta = bodies
        .iter()
        .find(|(name, _)| name == "meta.json")
        .map(|(_, body)| body.as_str())
        .expect("meta entry");
    let meta: serde_json::Value = serde_json::from_str(meta).expect("meta json");
    assert_eq!(
        meta.get("mode").and_then(serde_json::Value::as_str),
        Some("transcript")
    );
    assert_eq!(
        meta.get("transcript").and_then(serde_json::Value::as_bool),
        Some(true)
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, Duration::from_secs(15));
}

// Verifies: gh #411 AC1 - Escape at each step leaves no zip in the project and
// no staging directory in TMPDIR.
#[cfg(unix)]
#[test]
fn escape_at_any_bug_step_leaves_nothing_on_disk_in_a_real_pane() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("unused"))]));
    let sandbox = sandbox("bug-411-escape");
    sandbox.approve_loopback_net(serde_json::json!({}));
    let tmp = sandbox.root.join("tmp");
    std::fs::create_dir_all(&tmp).expect("mkdir tmp");
    let tmp_env = tmp.to_string_lossy().into_owned();
    let env = [("TMPDIR", tmp_env.as_str())];

    let session = Tmux::new("bug-411-escape");
    session.spawn(&sandbox, Some(&mock), true, &env, &[]);
    session.wait_for("[session in", Duration::from_secs(30));
    session.wait_for_input_ready(Duration::from_secs(20));
    let project = sandbox.project();

    // Step 1: Escape on "What happened?".
    session.send(&["/bug", "Enter"]);
    session.wait_for("bug report - what happened?", Duration::from_secs(20));
    session.send(&["Escape"]);
    let pane = session.wait_for("bug report cancelled", Duration::from_secs(20));
    assert!(
        !pane.contains("bug report - what happened?"),
        "the flow closed:\n{pane}"
    );

    // Step 2: Escape on "What did you expect?".
    session.send(&["/bug", "Enter"]);
    session.wait_for("bug report - what happened?", Duration::from_secs(20));
    session.send(&["Enter"]);
    session.wait_for("bug report - what did you expect?", Duration::from_secs(20));
    session.send(&["Escape"]);
    session.wait_until_painted(Duration::from_secs(20));

    // Step 3: Escape on the mode choice.
    session.send(&["/bug", "Enter"]);
    session.wait_for("bug report - what happened?", Duration::from_secs(20));
    session.send(&["Enter"]);
    session.wait_for("bug report - what did you expect?", Duration::from_secs(20));
    session.send(&["Enter"]);
    session.wait_for("include transcript or summarize?", Duration::from_secs(20));
    session.send(&["Escape"]);
    session.wait_until_painted(Duration::from_secs(20));

    // Step 4: Escape on the inspection gate discards the staged copy.
    session.send(&["/bug", "Enter"]);
    session.wait_for("bug report - what happened?", Duration::from_secs(20));
    session.send(&["Enter"]);
    session.wait_for("bug report - what did you expect?", Duration::from_secs(20));
    session.send(&["Enter"]);
    session.wait_for("include transcript or summarize?", Duration::from_secs(20));
    session.send(&["Enter"]);
    session.wait_for(
        "bug bundle - review before sharing",
        Duration::from_secs(20),
    );
    session.send(&["Escape"]);
    let pane = session.wait_for("discarded; nothing was written", Duration::from_secs(20));
    assert!(
        !pane.contains("review before sharing"),
        "the gate closed:\n{pane}"
    );

    // Nothing written in the project, nothing staged in TMPDIR.
    let project_files: Vec<String> = std::fs::read_dir(&project)
        .expect("project dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("lca-bug-"))
        .collect();
    assert!(
        project_files.is_empty(),
        "no zip written: {project_files:?}"
    );
    let staged: Vec<String> = std::fs::read_dir(&tmp)
        .expect("tmp dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("lca-bug-stage-"))
        .collect();
    assert!(staged.is_empty(), "no staged dir left: {staged:?}");

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, Duration::from_secs(15));
}

// Verifies: gh #411 AC3 - `summarize instead` calls the session's model seam on
// a worker, writes a labeled summary bundle with no transcript rows, and says
// it is not a transcript.
#[cfg(unix)]
#[test]
fn summarize_instead_writes_a_labeled_summary_bundle_in_a_real_pane() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text("first reply")),
        Reply::SseAfter(800, sse_text("MODEL-SUMMARY-411: the save flow broke")),
    ]));
    let sandbox = sandbox("bug-411-summary");
    sandbox.approve_loopback_net(serde_json::json!({}));

    let session = Tmux::new("bug-411-summary");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("[session in", Duration::from_secs(30));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["PROPRIETARY-TRANSCRIPT-411", "Enter"]);
    session.wait_for("first reply", Duration::from_secs(45));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["/bug", "Enter"]);
    session.wait_for("bug report - what happened?", Duration::from_secs(20));
    session.send(&["the summary lost my draft", "Enter"]);
    session.wait_for("bug report - what did you expect?", Duration::from_secs(20));
    session.send(&["a short shareable summary", "Enter"]);
    session.wait_for("include transcript or summarize?", Duration::from_secs(20));
    session.send(&["s"]);
    session.wait_for("bug bundle - writing summary", Duration::from_secs(20));
    let pane = session.wait_for(
        "bug bundle - review before sharing",
        Duration::from_secs(45),
    );
    for fact in ["summary.md", "no transcript rows", "session records:"] {
        assert!(
            pane.contains(fact),
            "the summary inspection shows {fact:?}:\n{pane}"
        );
    }
    assert!(
        !pane.contains("session.jsonl"),
        "the summary inspection does not list a transcript:\n{pane}"
    );

    session.send(&["y"]);
    session.wait_for("wrote", Duration::from_secs(20));
    let zip = wait_for_file(
        &sandbox.project(),
        "lca-bug-",
        "-summary.zip",
        Duration::from_secs(10),
    );
    let name = zip
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    assert!(
        name.ends_with("-summary.zip"),
        "the filename labels summary: {name}"
    );
    let (names, bodies) = zip_entries(&zip);
    assert_eq!(names, vec!["meta.json", "report.txt", "summary.md"]);
    for (entry, body) in &bodies {
        assert!(
            !body.contains("PROPRIETARY-TRANSCRIPT-411"),
            "no transcript row rides in {entry}:\n{body}"
        );
    }
    let report = bodies
        .iter()
        .find(|(name, _)| name == "report.txt")
        .map(|(_, body)| body.as_str())
        .expect("report");
    assert!(
        report.contains("NOT a transcript") && report.contains("the summary lost my draft"),
        "the report labels the summary and carries the answers:\n{report}"
    );
    let meta: serde_json::Value = serde_json::from_str(
        bodies
            .iter()
            .find(|(name, _)| name == "meta.json")
            .map(|(_, body)| body.as_str())
            .expect("meta"),
    )
    .expect("meta json");
    assert_eq!(
        meta.get("mode").and_then(serde_json::Value::as_str),
        Some("summary")
    );
    assert_eq!(
        meta.get("transcript").and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        meta.get("summary").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let summary_entry = bodies
        .iter()
        .find(|(name, _)| name == "summary.md")
        .map(|(_, body)| body.as_str())
        .expect("summary.md");
    assert!(
        summary_entry.contains("Model-generated summary (not a transcript)")
            && summary_entry.contains("MODEL-SUMMARY-411"),
        "the summary file labels itself:\n{summary_entry}"
    );

    let bodies = mock.bodies();
    assert_eq!(
        bodies.len(),
        2,
        "one turn call plus one summary call: {bodies:#?}"
    );
    assert!(
        bodies[1].contains("PROPRIETARY-TRANSCRIPT-411"),
        "the summary call sent the transcript through the active provider:\n{}",
        bodies[1]
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, Duration::from_secs(15));
}

// Verifies: gh #411 AC3's refusal - with no model configured/available, the
// summary choice is refused by name with the remedy and writes nothing.
#[cfg(unix)]
#[test]
fn summary_without_a_model_refuses_by_name_and_writes_nothing() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal rows are Unix-only)");
        return;
    }
    let sandbox = sandbox("bug-411-nomodel");
    let tmp = sandbox.root.join("tmp");
    std::fs::create_dir_all(&tmp).expect("mkdir tmp");
    let tmp_env = tmp.to_string_lossy().into_owned();
    let env = [("TMPDIR", tmp_env.as_str())];

    let session = Tmux::new("bug-411-nomodel");
    session.spawn(&sandbox, None, false, &env, &[]);
    session.wait_for("[session in", Duration::from_secs(30));
    session.wait_for_input_ready(Duration::from_secs(20));

    session.send(&["/bug", "Enter"]);
    session.wait_for("bug report - what happened?", Duration::from_secs(20));
    session.send(&["Enter"]);
    session.wait_for("bug report - what did you expect?", Duration::from_secs(20));
    session.send(&["Enter"]);
    session.wait_for("include transcript or summarize?", Duration::from_secs(20));
    session.send(&["s"]);
    let pane = session.wait_for("cannot summarize instead", Duration::from_secs(20));
    for fact in ["/login", "/model", "include the transcript instead"] {
        assert!(
            pane.contains(fact),
            "the refusal names the remedy {fact:?}:\n{pane}"
        );
    }
    assert!(
        pane.contains("include transcript or summarize?"),
        "the mode screen stays up, so the user can choose explicitly:\n{pane}"
    );
    let project_files: Vec<String> = std::fs::read_dir(sandbox.project())
        .expect("project dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("lca-bug-"))
        .collect();
    assert!(
        project_files.is_empty(),
        "nothing was written: {project_files:?}"
    );
    let staged: Vec<String> = std::fs::read_dir(&tmp)
        .expect("tmp dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("lca-bug-stage-"))
        .collect();
    assert!(staged.is_empty(), "nothing was staged: {staged:?}");
    session.send(&["Escape"]);
    session.wait_until_painted(Duration::from_secs(15));
    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, Duration::from_secs(15));
}
