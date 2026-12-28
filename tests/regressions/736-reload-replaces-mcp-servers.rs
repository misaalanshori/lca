//! Gh #736: a `/reload` must stop the old MCP servers before starting the new
//! ones, so no second copy survives and a fixed-port server is available again.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn python3_available() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

fn fixture() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("crates/lca-mcp/fixtures/spawn-probe-mcp-server.py")
        .to_string_lossy()
        .replace('\\', "/")
}

fn engine(name: &str) -> Arc<lca_tools::Capabilities> {
    use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
    struct Always;
    impl PermissionPrompt for Always {
        fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
            Decision::Always
        }
        fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
            false
        }
    }
    let root = lca_testkit::scratch_path(&format!("regression-736-{name}"));
    for part in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(part)).expect("mkdir");
    }
    Arc::new(lca_tools::Capabilities::new(
        "mcp",
        lca_mcp::manifest_grants(),
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Always)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grants"),
        )),
        root.join("project"),
        None,
    ))
}

fn entry(marker: &Path, extra: &[(&str, &str)]) -> lca_mcp::config::ServerEntry {
    let mut env = std::collections::BTreeMap::new();
    env.insert(
        "LCA_SPAWN_MARKER".to_string(),
        marker.to_string_lossy().into_owned(),
    );
    for (key, value) in extra {
        env.insert((*key).to_string(), (*value).to_string());
    }
    lca_mcp::config::ServerEntry {
        name: "srv".to_string(),
        kind: lca_mcp::config::EntryKind::Stdio {
            command: "python3".to_string(),
            args: vec![fixture()],
            cwd: None,
            env,
        },
        enabled: true,
        exposure: lca_mcp::config::McpExposure::Direct,
        tool_exposure: Vec::new(),
        description: String::new(),
        source: lca_mcp::config::ServerSource::User,
    }
}

fn marker_pids(marker: &Path) -> Vec<u32> {
    let text = std::fs::read_to_string(marker).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            line.split_whitespace()
                .find_map(|part| part.strip_prefix("pid="))
        })
        .filter_map(|pid| pid.parse::<u32>().ok())
        .collect()
}

fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()))
            .unwrap_or(false)
    }
}

fn wait_dead(pid: u32) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if !alive(pid) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("process {pid} is still alive");
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind free port");
    listener.local_addr().expect("addr").port()
}

fn load(entry: &lca_mcp::config::ServerEntry, tag: &str) -> lca_mcp::McpManager {
    let root = lca_testkit::scratch_path(&format!("regression-736-load-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    lca_mcp::McpManager::load(
        engine(tag),
        root.join("mcp.json"),
        None,
        vec![entry.clone()],
    )
}

// Verifies: gh #736 - after repeated shutdown/load rounds with one fixed port,
// each round connects and only its newest process is alive.
#[test]
fn a_reload_leaves_one_running_copy_of_each_stdio_server() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let root = lca_testkit::scratch_path("regression-736-reload");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let marker = root.join("spawn.log");
    let port = free_port();
    let entry = entry(&marker, &[("LCA_PROBE_PORT", &port.to_string())]);
    let mut all_pids = Vec::new();
    for round in 0..3 {
        let manager = load(&entry, &format!("reload-{round}"));
        assert!(
            manager
                .wait_until_settled(std::time::Duration::from_secs(20))
                .is_empty(),
            "round {round} connects"
        );
        let status = manager.bridge().statuses().remove(0);
        assert!(
            matches!(status.state, lca_mcp::ServerStateKind::Connected),
            "round {round} is connected: {:?}",
            status.state
        );
        let pids = marker_pids(&marker);
        let latest = *pids.last().expect("the fixture wrote its pid");
        all_pids.extend(pids.iter().copied());
        assert!(alive(latest), "the newest process is running");
        assert_eq!(
            all_pids.iter().filter(|pid| alive(**pid)).count(),
            1,
            "round {round}: exactly one old process may be alive: {all_pids:?}"
        );
        manager.shutdown();
        assert!(
            manager.bridge().statuses().is_empty(),
            "shutdown leaves no rows behind"
        );
        wait_dead(latest);
    }
}

// Verifies: gh #736 - a server still in its slow handshake does not survive
// shutdown.
#[test]
fn a_server_still_connecting_does_not_survive_a_shutdown() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let root = lca_testkit::scratch_path("regression-736-connecting");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let marker = root.join("spawn.log");
    let entry = entry(&marker, &[("LCA_PROBE_DELAY", "5")]);
    let manager = load(&entry, "connecting");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while marker_pids(&marker).is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let pid = *marker_pids(&marker).last().expect("the handshake started");
    std::thread::sleep(std::time::Duration::from_millis(200));
    manager.shutdown();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while alive(pid) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!alive(pid), "the connecting child was killed on shutdown");
}

// Verifies: gh #736 - a reload that fails gets the old servers back and a
// tool call works.
#[test]
fn a_failed_reload_gets_its_servers_back() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let root = lca_testkit::scratch_path("regression-736-restart");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("mkdir");
    let marker = root.join("spawn.log");
    let entry = entry(&marker, &[]);
    let manager = load(&entry, "restart");
    assert!(
        manager
            .wait_until_settled(std::time::Duration::from_secs(20))
            .is_empty(),
        "the old server connects"
    );
    let old_pid = *marker_pids(&marker).last().expect("old pid");
    manager.shutdown();
    wait_dead(old_pid);
    manager.restart();
    assert!(
        manager
            .wait_until_settled(std::time::Duration::from_secs(20))
            .is_empty(),
        "the restarted server connects"
    );
    let status = manager.bridge().statuses().remove(0);
    assert!(matches!(status.state, lca_mcp::ServerStateKind::Connected));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let call = lca_protocol::ToolCall {
        call_id: "c1".to_string(),
        name: "mcp__srv__probe".to_string(),
        arguments: "{}".to_string(),
        parent_call_id: None,
    };
    let result = runtime
        .block_on(manager.bridge().execute_tool(&call))
        .expect("the restarted server's tool answers");
    assert_eq!(result.content, "pong");
    assert!(
        marker_pids(&marker).len() >= 2,
        "a fresh process was started: {:?}",
        marker_pids(&marker)
    );
}
