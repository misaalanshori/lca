//! Gh #743: four small robustness faults.
//!
//! The rows here need only public crates: concurrent session index rebuilds,
//! a fork surviving an unwritable index, and every handle-creating host import
//! naming the call that owns the handle.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_protocol::{FORMAT_VERSION, Record};
use lca_session::SessionStore;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn user(id: &str, content: &str) -> Record {
    Record::User {
        v: FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        content: content.to_string(),
        attachments: Vec::new(),
        queue: None,
    }
}

fn has_tmp(path: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(path).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = has_tmp(&path) {
                return Some(found);
            }
        } else if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".tmp"))
        {
            return Some(path);
        }
    }
    None
}

// Verifies: gh #743 - twenty processes listing and forking at once all succeed
// and leave no temporary index file behind.
#[test]
fn concurrent_index_rebuilds_all_succeed() {
    let data = lca_testkit::scratch_path("743-concurrent-data");
    let project = lca_testkit::scratch_path("743-concurrent-project");
    std::fs::create_dir_all(&project).expect("mkdir project");
    let store = SessionStore::new(data.clone());
    let base = store.create_session(&project, "base").expect("create base");
    store.append(&base, user("r1", "hello")).expect("append");

    let mut threads = Vec::new();
    for _ in 0..20 {
        let data = data.clone();
        let project = project.clone();
        let base = base.clone();
        threads.push(std::thread::spawn(move || {
            let store = SessionStore::new(data);
            for _ in 0..20 {
                store.list_sessions(&project).expect("listing succeeds");
                store.fork(&base, "r1").expect("fork succeeds");
            }
        }));
    }
    for thread in threads {
        thread.join().expect("worker thread");
    }
    let listed = store.list_sessions(&project).expect("final listing");
    assert_eq!(listed.len(), 401, "base plus 400 forks");
    assert_eq!(
        has_tmp(&store.sessions_dir()),
        None,
        "no temporary index file is left"
    );
}

// Verifies: gh #743 - a fork and a listing succeed when index.json cannot be
// replaced, and the fork is still listed.
#[test]
fn a_fork_survives_an_index_that_cannot_be_written() {
    let data = lca_testkit::scratch_path("743-unwritable-index-data");
    let project = lca_testkit::scratch_path("743-unwritable-index-project");
    std::fs::create_dir_all(&project).expect("mkdir project");
    let store = SessionStore::new(data);
    let base = store.create_session(&project, "base").expect("create base");
    store.append(&base, user("r1", "hello")).expect("append");
    let project_dir = base.dir().parent().expect("project key dir");
    let index = project_dir.join("index.json");
    std::fs::create_dir_all(index.join("child")).expect("make index.json a folder");
    std::fs::write(index.join("child/keep"), "x").expect("put a file in it");

    let child = store.fork(&base, "r1").expect("fork succeeds");
    let listed = store.list_sessions(&project).expect("listing succeeds");
    assert!(
        listed.iter().any(|summary| summary.id == child.id()),
        "the fork is in the listing: {listed:?}"
    );
}

fn enclosing_function(lines: &[String], line_idx: usize) -> String {
    let start = (0..=line_idx)
        .rev()
        .find(|&i| {
            let trimmed = lines[i].trim_start();
            trimmed.starts_with("fn ")
                || trimmed.starts_with("pub fn ")
                || trimmed.starts_with("pub(crate) fn ")
                || trimmed.starts_with("pub(super) fn ")
        })
        .unwrap_or_else(|| panic!("no enclosing function for line {}", line_idx + 1));
    let mut depth = 0i32;
    let mut seen = false;
    let mut body = String::new();
    for line in &lines[start..] {
        body.push_str(line);
        body.push('\n');
        for ch in line.chars() {
            if ch == '{' {
                depth += 1;
                seen = true;
            } else if ch == '}' {
                depth -= 1;
            }
        }
        if seen && depth == 0 {
            break;
        }
    }
    body
}

// Verifies: gh #743 - every host import that creates a handle hands it to the
// call that created it.
#[test]
fn every_created_handle_gets_its_call() {
    let dir = root().join("crates/lca-ext-host/src/host_imports");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("host_imports dir")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("rs"))
        .collect();
    files.sort();
    let calls = [
        "process_spawn(",
        "pty_spawn(",
        "net_request(",
        "net_request_asking_until(",
    ];
    let mut checked = 0;
    for file in files {
        let text = std::fs::read_to_string(&file).expect("read host import");
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        for (index, line) in lines.iter().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            if calls.iter().any(|call| line.contains(call)) {
                let function = enclosing_function(&lines, index);
                assert!(
                    function.contains("assign_handle("),
                    "{}:{} creates a handle without assign_handle:\n{function}",
                    file.display(),
                    index + 1
                );
                checked += 1;
            }
        }
    }
    assert!(checked >= 4, "found {checked} handle-creating calls");
}
