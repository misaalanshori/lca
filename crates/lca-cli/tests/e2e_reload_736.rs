//! Gh #736 on a real terminal: three `/reload`s keep one copy of a fixed-port
//! MCP server alive, and it is the newest one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn pids(marker: &std::path::Path) -> Vec<u32> {
    std::fs::read_to_string(marker)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            line.split_whitespace()
                .find_map(|part| part.strip_prefix("pid="))
        })
        .filter_map(|pid| pid.parse::<u32>().ok())
        .collect()
}

#[cfg(unix)]
#[test]
fn three_reloads_keep_one_copy_of_an_mcp_server() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|out| !out.status.success())
        .unwrap_or(true)
    {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![Reply::Sse(sse_text("ok"))]));
    let box_ = sandbox("reload-736-mcp");
    box_.approve_loopback_net(serde_json::json!({}));
    let marker = box_.state_dir().join("mcp-spawn.log");
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind free port");
        listener.local_addr().expect("addr").port()
    };
    let fixture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../lca-mcp/fixtures/spawn-probe-mcp-server.py")
        .to_string_lossy()
        .replace('\\', "/");
    std::fs::create_dir_all(box_.state_dir()).expect("mkdir state");
    std::fs::write(
        box_.state_dir().join("mcp.json"),
        serde_json::json!({
            "mcpServers": {
                "probe": {
                    "command": "python3",
                    "args": [fixture],
                    "exposure": "direct",
                    "env": {
                        "LCA_SPAWN_MARKER": marker.to_string_lossy(),
                        "LCA_PROBE_PORT": port.to_string(),
                    }
                }
            }
        })
        .to_string(),
    )
    .expect("mcp.json");

    let session = Tmux::new("gh736-reload");
    session.spawn(&box_, Some(&mock), true, &[], &["--yolo"]);
    session.wait_for(
        "openai-compatible/test-model",
        std::time::Duration::from_secs(30),
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while pids(&marker).is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        !pids(&marker).is_empty(),
        "the launch server spawned (marker {}):\n{}",
        marker.display(),
        session.capture()
    );

    for round in 0..3 {
        session.wait_for_input_ready(std::time::Duration::from_secs(20));
        session.send(&["/reload", "Enter"]);
        session.wait_for("reloaded:", std::time::Duration::from_secs(30));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while pids(&marker).len() < round + 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            pids(&marker).len() >= round + 2,
            "reload {round} started a fresh server: {:?}",
            pids(&marker)
        );
        // The new copy must be the live one immediately after this reload: a
        // stale server holding the fixed port makes the new one exit 3.
        std::thread::sleep(std::time::Duration::from_millis(500));
        let all = pids(&marker);
        let latest = *all.last().expect("pids");
        let living: Vec<u32> = all.iter().copied().filter(|pid| alive(*pid)).collect();
        assert_eq!(
            living,
            vec![latest],
            "reload {round} left one live server, the newest: {all:?}"
        );
    }
    session.wait_for_input_ready(std::time::Duration::from_secs(20));
    std::thread::sleep(std::time::Duration::from_millis(500));
    let all = pids(&marker);
    let latest = *all.last().expect("pids");
    let living: Vec<u32> = all.iter().copied().filter(|pid| alive(*pid)).collect();
    assert_eq!(
        living,
        vec![latest],
        "after three reloads only the newest server is alive: {all:?}"
    );
}
