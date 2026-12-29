//! Gh #743: a large PTY write reports how much was accepted, a kill reaches a
//! program whose writer waits, and sending the rest loses no byte.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lca_permissions::{
    Decision, FsMode, GrantStore, PermissionPrompt, ProposalDiff, ScopeGrant, ScopeRoots,
};
use lca_protocol::CapabilityError;
use lca_tools::{Capabilities, CapabilityGrants};

struct Allow;

impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        true
    }
}

fn engine(name: &str) -> Arc<Capabilities> {
    let root = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    let grants = CapabilityGrants {
        pty: true,
        fs_declared: true,
        fs: vec![ScopeGrant {
            scope: "workspace",
            mode: FsMode::ReadWrite,
        }],
        ..CapabilityGrants::default()
    };
    Arc::new(Capabilities::new(
        name,
        grants,
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Allow)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    ))
}

fn read_until_ready(cap: &Capabilities, handle: u32) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut out = Vec::new();
    while !String::from_utf8_lossy(&out).contains("ready") {
        assert!(Instant::now() < deadline, "the pty never said ready");
        match cap.pty_read(handle, 4096).expect("read") {
            Some(bytes) => out.extend_from_slice(&bytes),
            None => break,
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn spawn_sleeping_pty(name: &str, script: &str) -> (Arc<Capabilities>, u32) {
    let cap = engine(name);
    let handle = cap
        .pty_spawn("sh", &["-c".into(), script.into()], "workspace", 24, 80)
        .expect("pty spawn");
    let ready = read_until_ready(&cap, handle);
    assert!(ready.contains("ready"), "got {ready:?}");
    (cap, handle)
}

fn cksum_of(bytes: &[u8]) -> String {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg("cksum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn cksum");
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        stdin.write_all(bytes).expect("write cksum input");
    }
    let output = child.wait_with_output().expect("cksum output");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

// Verifies: gh #743 - a large write returns the accepted count, and a second
// write while the buffer is full returns 0 after about a second.
#[test]
fn a_large_pty_write_reports_how_many_bytes_were_accepted() {
    let (cap, handle) = spawn_sleeping_pty("743-pty-large", "stty raw -echo; echo ready; sleep 30");
    let input = vec![b'x'; 1024 * 1024];
    let first = cap.pty_write(handle, &input).expect("first write");
    assert!(
        first > 0 && first < input.len() as u64,
        "accepted {first} of {}",
        input.len()
    );
    let waited = loop {
        let started = Instant::now();
        let sent = cap.pty_write(handle, &input).expect("write again");
        if sent == 0 {
            break started.elapsed();
        }
    };
    assert!(
        waited >= Duration::from_millis(800) && waited <= Duration::from_secs(2),
        "the wait took {waited:?}"
    );
    let _ = cap.pty_kill(handle);
}

// Verifies: gh #743 - a kill during a waiting write lands at once and the
// waiting writer sees the handle is gone.
#[test]
fn a_kill_reaches_a_program_whose_writer_waits() {
    let (cap, handle) = spawn_sleeping_pty("743-pty-kill", "stty raw -echo; echo ready; sleep 30");
    let input = vec![b'y'; 1024 * 1024];
    while cap.pty_write(handle, &input).expect("fill the buffer") > 0 {}
    let writer_cap = cap.clone();
    let writer = std::thread::spawn(move || writer_cap.pty_write(handle, &input));
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    cap.pty_kill(handle).expect("kill during the wait");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(200),
        "the kill took {elapsed:?}"
    );
    let result = writer.join().expect("writer thread");
    assert!(
        matches!(result, Err(CapabilityError::NotFound(_))),
        "the waiting writer sees the killed handle: {result:?}"
    );
}

// Verifies: gh #743 - sending the rest until it is accepted delivers every
// byte exactly once.
#[test]
fn every_byte_arrives_once_when_the_rest_is_sent_again() {
    let (cap, handle) = spawn_sleeping_pty(
        "743-pty-checksum",
        "stty raw -echo; echo ready; sleep 1; head -c 1048576 | cksum",
    );
    let input: Vec<u8> = (0..1048576usize).map(|i| (i % 251) as u8).collect();
    let expected = cksum_of(&input);
    let reader_cap = cap.clone();
    let reader = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut out = Vec::new();
        while Instant::now() < deadline {
            match reader_cap.pty_read(handle, 4096).expect("read") {
                Some(bytes) if !bytes.is_empty() => {
                    out.extend_from_slice(&bytes);
                    if String::from_utf8_lossy(&out).contains("1048576") {
                        break;
                    }
                }
                Some(_) => {}
                None => break,
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        String::from_utf8_lossy(&out).into_owned()
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut offset = 0usize;
    while offset < input.len() {
        assert!(
            Instant::now() < deadline,
            "accepted {offset} of {} bytes",
            input.len()
        );
        let sent = cap
            .pty_write(handle, &input[offset..])
            .expect("write the rest") as usize;
        offset += sent;
    }
    let output = reader.join().expect("reader thread");
    assert!(
        output.contains(&expected),
        "expected checksum {expected:?}, got {output:?}"
    );
    let _ = cap.pty_kill(handle);
}
