//! Gh #395 slice 5 on a real pane: a query that **only a message's text** matches
//! finds the session and the row says where, and typing stays responsive while a
//! large store is indexed.
//!
//! The store is seeded by the product: two real headless turns (one whose assistant
//! message carries the word the titles do not), plus a hundred replicated sessions
//! with long logs - the fixture's lever on how long the index pass takes, so the
//! `Indexing n/m` frame and the typing-under-load claim are observable at all.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// How many sessions the replicated part of the store holds. Large enough that
/// indexing all of them takes more than one frame.
#[cfg(unix)]
const SESSIONS: usize = 120;
/// Records per replicated session: the lever on how long each log takes to read.
#[cfg(unix)]
const RECORDS_PER_SESSION: usize = 600;

/// The project's session directory (the one the real runs created).
#[cfg(unix)]
fn session_root(sandbox: &common::Sandbox) -> std::path::PathBuf {
    let sessions = sandbox.state_dir().join("sessions");
    let mut stack = vec![sessions];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.join("log.jsonl").is_file() {
                    return path.parent().expect("the project dir").to_path_buf();
                }
                stack.push(path);
            }
        }
    }
    panic!("no session log under {}", sandbox.state_dir().display());
}

/// Replicate the first session directory `SESSIONS` times with long logs, so the
/// index pass has real work to do. The content is filler: none of it carries the
/// queried word, so the text match stays unique to the seeded session.
#[cfg(unix)]
fn seed_bulk(sandbox: &common::Sandbox) {
    let project = session_root(sandbox);
    let template = std::fs::read_dir(&project)
        .expect("session dir")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.join("log.jsonl").is_file())
        .expect("the seeded session");
    let meta = std::fs::read_to_string(template.join("meta.json")).expect("meta");
    let base = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(1_700_000_000_000);
    for index in 0..SESSIONS {
        let id = format!("1700000001000-{:08x}", index + 1);
        let dir = project.join(&id);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let titled = meta.replacen(
            "\"title\": \"",
            &format!("\"title\": \"Bulk session {index:03} "),
            1,
        );
        std::fs::write(dir.join("meta.json"), titled).expect("meta write");
        let mut log = String::from(concat!(
            "{\"t\":\"session-start\",\"v\":1,\"ts\":1700000001000,",
            "\"agent_version\":\"0.7.0\",\"abi_version\":\"0.7\",",
            "\"working_dir\":\"/tmp/indexed\"}\n"
        ));
        for record in 0..RECORDS_PER_SESSION {
            let ts = base - (index as u64) * 60_000 + record as u64;
            let rid = format!("1700000001000-{index:08x}-{record:06}");
            if record % 2 == 0 {
                log.push_str(&format!(
                    "{{\"t\":\"user\",\"v\":1,\"ts\":{ts},\"id\":\"{rid}\",\"content\":\"filler record {record}\"}}\n"
                ));
            } else {
                log.push_str(&format!(
                    "{{\"t\":\"assistant\",\"v\":1,\"ts\":{ts},\"id\":\"{rid}\",\"content\":[{{\"type\":\"text\",\"text\":\"filler reply {record}\"}}]}}\n"
                ));
            }
        }
        std::fs::write(dir.join("log.jsonl"), log).expect("log write");
    }
}

/// Wait for a fact about the pane, bounded, returning the frame that proved it.
#[cfg(unix)]
fn wait_until(
    session: &Tmux,
    what: &str,
    budget: std::time::Duration,
    mut ready: impl FnMut(&str) -> bool,
) -> String {
    let deadline = std::time::Instant::now() + budget;
    loop {
        let frame = session.capture();
        if ready(&frame) {
            return frame;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the pane never {what}:\n{frame}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn a_word_only_a_message_carries_finds_the_session_and_typing_stays_responsive() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        Reply::Sse(sse_text("seeded one")),
        Reply::Sse(sse_text("We decided the marmalade rollout waits")),
        Reply::Sse(sse_text("bulk")),
    ]));
    let sandbox = sandbox("resume-index-395e");
    // Two real sessions: the second one's assistant message carries the word, and
    // neither title does.
    let first = sandbox.run(Some(&mock), &["--model", "zen-free", "-p", "seed one"]);
    assert_eq!(
        first.status.code(),
        Some(0),
        "seed stderr: {}",
        stderr(&first)
    );
    let second = sandbox.run(Some(&mock), &["--model", "zen-free", "-p", "seed two"]);
    assert_eq!(
        second.status.code(),
        Some(0),
        "seed stderr: {}",
        stderr(&second)
    );
    seed_bulk(&sandbox);

    let session = Tmux::new("resume-index-395e");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("test-model", std::time::Duration::from_secs(30));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));
    session.send(&["/resume", "Enter"]);
    session.wait_for("ctrl+r rename", std::time::Duration::from_secs(20));

    // Type the word one character at a time. Every character must land in the
    // search box while the store is still being listed and indexed - the pane is
    // the only place that can show the keys were not starved.
    let typed = std::time::Instant::now();
    session.send(&["m", "a", "r", "m", "a", "l", "a", "d", "e"]);
    let query_row = wait_until(
        &session,
        "showed the whole query",
        std::time::Duration::from_secs(10),
        |frame| frame.contains("search: marmalade"),
    );
    assert!(
        typed.elapsed() < std::time::Duration::from_secs(10),
        "the query arrived in {:?}",
        typed.elapsed()
    );
    assert!(
        query_row.contains("scope:"),
        "the header is intact while the index runs:\n{query_row}"
    );

    // The index pass runs once the listing is complete, and the header says so - the
    // same row, one word different, so a reader can tell "the list is arriving" from
    // "the conversations are".
    let indexing = wait_until(
        &session,
        "showed the index's progress",
        std::time::Duration::from_secs(30),
        |frame| frame.contains("Indexing "),
    );
    assert!(
        indexing.contains("search: marmalade"),
        "the query stays in the field while the index runs:\n{indexing}"
    );

    // The session whose *message* carries the word appears, and the row shows the
    // line that matched instead of the title that did not.
    let hit = wait_until(
        &session,
        "listed the session by its message text",
        std::time::Duration::from_secs(30),
        |frame| frame.contains("marmalade rollout waits"),
    );
    assert!(
        hit.contains("> We decided the marmalade rollout waits"),
        "the matching line is the row, with the cursor on it:\n{hit}"
    );

    session.send(&["Escape"]);
    session.wait_for_gone("tab scope", std::time::Duration::from_secs(15));
    session.send(&["/exit"]);
    session.send(&["Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
