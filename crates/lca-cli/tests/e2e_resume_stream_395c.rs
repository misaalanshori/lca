//! Gh #395 slice 3 on a real pane: a large store streams in with a `Loading n/m`
//! header, and the cursor stays on the session the reader touched while batches
//! keep landing.
//!
//! The store is seeded with **one real session** (a real headless turn, so the
//! format is the product's) and then replicated: each copy is a real session
//! directory with a longer log, which is what makes the stream last longer than a
//! single frame. Replicating a directory is a fixture, not a second writer: the
//! format comes from the binary.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// How many sessions the seeded store holds. Large enough that the header is
/// visible on a real pane and the cursor can be touched mid-stream.
#[cfg(unix)]
const SESSIONS: usize = 180;
/// Records per replicated session. This is the fixture's lever on how long the
/// store takes to read: without it the whole stream finishes between two pane
/// captures, and a `Loading` frame could never be observed.
#[cfg(unix)]
const RECORDS_PER_SESSION: usize = 600;

/// The project's session directory (the one the real run created).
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

/// Replicate the seeded session `SESSIONS` times, with varied titles, timestamps
/// and a longer log (the stream's duration lever).
#[cfg(unix)]
fn seed_store(sandbox: &common::Sandbox) {
    let project = session_root(sandbox);
    let template = std::fs::read_dir(&project)
        .expect("session dir")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.join("log.jsonl").is_file())
        .expect("the seeded session");
    let meta = std::fs::read_to_string(template.join("meta.json")).expect("meta");
    for index in 0..SESSIONS {
        let id = format!("1700000000000-{:08x}", index + 1);
        let dir = project.join(&id);
        std::fs::create_dir_all(&dir).expect("mkdir");
        // The meta's title is what the row shows (a real session's own meta).
        let titled = meta.replacen(
            "\"title\": \"",
            &format!("\"title\": \"Streamed session {index:03} "),
            1,
        );
        std::fs::write(dir.join("meta.json"), titled).expect("meta write");
        // A log the reader actually has to parse: `RECORDS_PER_SESSION` real
        // user/assistant-shaped records with their own ids and timestamps.
        let mut log = String::from(concat!(
            "{\"t\":\"session-start\",\"v\":1,\"ts\":1700000000000,",
            "\"agent_version\":\"0.7.0\",\"abi_version\":\"0.7\",",
            "\"working_dir\":\"/tmp/streamed\"}\n"
        ));
        // Recent stamps, one minute apart per session, so the rows read as ages
        // and the order is deterministic: session 0 is the newest.
        let base = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(1_700_000_000_000);
        for record in 0..RECORDS_PER_SESSION {
            let ts = base - (index as u64) * 60_000 + record as u64;
            let rid = format!("1700000000000-{index:08x}-{record:06}");
            // The two real shapes: a user record's content is a string, an
            // assistant record's is a list of content blocks (checked against a
            // log the product wrote).
            if record % 2 == 0 {
                log.push_str(&format!(
                    "{{\"t\":\"user\",\"v\":1,\"ts\":{ts},\"id\":\"{rid}\",\"content\":\"record {record}\"}}\n"
                ));
            } else {
                log.push_str(&format!(
                    "{{\"t\":\"assistant\",\"v\":1,\"ts\":{ts},\"id\":\"{rid}\",\"content\":[{{\"type\":\"text\",\"text\":\"reply {record}\"}}]}}\n"
                ));
            }
        }
        std::fs::write(dir.join("log.jsonl"), log).expect("log write");
    }
}

/// The picker's session rows, in paint order: `(title, selected)`.
///
/// A row line inside the box is `│ > <title> (N messages, age)…` or
/// `│   <title> (N messages, age)…`; the cursor cell is the first three
/// characters after the left rule.
#[cfg(unix)]
fn rows(frame: &str) -> Vec<(String, bool)> {
    frame
        .lines()
        .filter_map(|line| {
            if !line.contains(" messages, ") {
                return None;
            }
            let content = line.split('│').nth(1)?;
            let (cursor, rest) = content.split_at(content.len().min(3));
            let title = rest.split(" (").next().unwrap_or(rest).trim().to_string();
            Some((title, cursor.trim_start().starts_with('>')))
        })
        .collect()
}

/// The title on the picker's selected row.
#[cfg(unix)]
fn selected_row(frame: &str) -> Option<String> {
    rows(frame)
        .into_iter()
        .find(|(_, selected)| *selected)
        .map(|(title, _)| title)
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
fn a_large_store_streams_in_and_the_cursor_stays_on_the_touched_row() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("seeded"))]));
    let sandbox = sandbox("resume-stream-395c");
    // One real session, written by the product.
    let seeded = sandbox.run(Some(&mock), &["--model", "zen-free", "-p", "seed"]);
    assert_eq!(
        seeded.status.code(),
        Some(0),
        "seed stderr: {}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    seed_store(&sandbox);

    let session = Tmux::new("resume-stream-395c");
    session.spawn(&sandbox, Some(&mock), true, &[], &[]);
    session.wait_for("test-model", std::time::Duration::from_secs(30));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));
    session.send(&["/resume", "Enter"]);

    // The header appears while the store is still being read: this is the
    // streaming receipt. Capture tightly, because a local store can finish fast.
    let mut loading = String::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        let frame = session.capture();
        if frame.contains("Loading ") {
            loading = frame;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        !loading.is_empty(),
        "the pane never painted a `Loading n/m` header; the stream finished between captures \
         (raise RECORDS_PER_SESSION if this is not a product failure)"
    );

    // Wait for enough rows to move between, then touch the selection **while the
    // list is still arriving** and remember the session the reader is looking at.
    wait_until(
        &session,
        "painted two rows while loading",
        std::time::Duration::from_secs(20),
        |frame| frame.contains("Loading ") && rows(frame).len() >= 2,
    );
    session.send(&["Down"]);
    // The touch is proven by **where** the cursor is, not by a title change: a
    // batch reordering an untouched list also changes the selected title, but it
    // keeps the cursor on the top row. Off the top row means the key landed.
    let touched = wait_until(
        &session,
        "moved the cursor off the top row while loading",
        std::time::Duration::from_secs(10),
        |frame| {
            let painted = rows(frame);
            painted
                .iter()
                .position(|(_, selected)| *selected)
                .is_some_and(|at| at > 0)
        },
    );
    let anchored = selected_row(&touched).expect("a selected row");

    // Wait for the stream to finish (the header leaves), then read the selection
    // again: the batches that landed in between must not have moved it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if !session.capture().contains("Loading ") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the stream never finished; the header stayed up"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let finished = session.capture();
    assert_eq!(
        selected_row(&finished).as_deref(),
        Some(anchored.as_str()),
        "the cursor stayed on the touched session while batches landed:\n{finished}"
    );
    assert!(
        finished.contains("Streamed session"),
        "the replicated store is what the list shows:\n{finished}"
    );

    session.send(&["Escape"]);
    session.wait_for_gone("type to filter", std::time::Duration::from_secs(15));
    session.send(&["/exit"]);
    session.send(&["Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
