//! gh #53 phase 3: the host manager - trust-gated loading, verbs,
//! persistence, and the prompt section (the echo fixture drives the
//! live paths).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

// gh #418 Phase B: this file moved from `crates/lca-cli/tests/mcp_manager.rs`
// with the logic it drives; only the import paths changed.
use lca_mcp::config::load_entries;
use lca_mcp::manager::{McpManager, servers_section};

fn root(name: &str) -> PathBuf {
    let dir = lca_testkit::scratch_path(&format!("lca-mcp-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    for part in ["project", "project/.lca", "data"] {
        std::fs::create_dir_all(dir.join(part)).expect("mkdir");
    }
    dir
}

fn fixture() -> String {
    // Forward slashes on every platform: a Windows path's
    // backslashes would read as JSON escapes in mcp.json.
    // gh #418 Phase A: path-constant update only (the crate moved to
    // `crates/lca-mcp`); no assertion changed.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../lca-mcp/fixtures/echo-mcp-server.py")
        .to_string_lossy()
        .into_owned()
        .replace('\\', "/")
}

fn python3_available() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

struct Always;
impl lca_permissions::PermissionPrompt for Always {
    fn ask(&mut self, _action: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _diff: &lca_permissions::ProposalDiff) -> bool {
        false
    }
}

fn engine(name: &str) -> Arc<lca_tools::Capabilities> {
    let dir = lca_testkit::scratch_path(&format!("lca-mcp-eng-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    for part in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(dir.join(part)).expect("mkdir");
    }
    let mut grants = lca_mcp::manifest_grants();
    grants.oauth = Some(lca_permissions::OAuthSettings {
        redirect_path: "/callback".to_string(),
        timeout_seconds: 30,
    });
    grants.credentials = true;
    Arc::new(lca_tools::Capabilities::new(
        "mcp",
        grants,
        lca_permissions::ScopeRoots {
            workspace: dir.join("project"),
            private: dir.join("private"),
            home_config: dir.join("config"),
            temp: dir.join("tmp"),
            state_dir: dir.join("data"),
        },
        Arc::new(Mutex::new(Always)),
        Arc::new(Mutex::new(
            lca_permissions::GrantStore::open(&dir.join("grants.json")).expect("grants"),
        )),
        dir.join("project"),
        None,
    ))
}

fn write(path: &PathBuf, text: &str) {
    std::fs::write(path, text).expect("write");
}

// Verifies: gh #53 - user entries load; the trusted project's patch
// the user file; the untrusted project's are ignored silently.
#[test]
fn project_files_load_only_when_trusted() {
    let dir = root("trust");
    write(
        &dir.join("data/mcp.json"),
        &format!(
            r#"{{"mcpServers": {{"echo": {{"command": "python3", "args": ["{f}"], "exposure": "direct"}}}}}}"#,
            f = fixture()
        ),
    );
    write(
        &dir.join("project/.lca/mcp.json"),
        r#"{"mcpServers": {"echo": {"enabled": false}}}"#,
    );
    let project = dir.join("project");
    let data = dir.join("data");

    let untrusted = load_entries(&data, &project, false);
    assert_eq!(untrusted.entries.len(), 1);
    assert!(untrusted.entries[0].enabled, "untrusted project ignored");

    let trusted = load_entries(&data, &project, true);
    assert_eq!(trusted.entries.len(), 1);
    assert!(!trusted.entries[0].enabled, "trusted project patches");
    assert_eq!(
        trusted.entries[0].source,
        lca_mcp::config::ServerSource::Project
    );
}

// Verifies: gh #53 - the verbs: status names the server, disable
// persists to the user file, exposure cycles, reconnect reports.
#[test]
fn verbs_act_and_persist() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let dir = root("verbs");
    write(
        &dir.join("data/mcp.json"),
        &format!(
            r#"{{"mcpServers": {{"echo": {{"command": "python3", "args": ["{f}"]}}}}}}"#,
            f = fixture()
        ),
    );
    let loaded = load_entries(&dir.join("data"), &dir.join("project"), false);
    let manager = McpManager::load(
        engine("verbs"),
        dir.join("data/mcp.json"),
        None,
        loaded.entries,
    );
    // gh #418 Phase E: the bridge connects in the background, so settle
    // before reading the state row.
    manager.wait_until_settled(std::time::Duration::from_secs(30));
    let status = manager.act("", "");
    assert!(status.contains("echo"), "{status}");
    assert!(status.contains("connected"), "{status}");

    assert_eq!(manager.act("disable", "echo"), "`echo` disabled");
    let file: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("data/mcp.json")).expect("read"))
            .expect("json");
    assert_eq!(file["mcpServers"]["echo"]["enabled"], false);
    assert!(manager.act("", "").contains("disabled"));

    assert_eq!(manager.act("enable", "echo"), "`echo` enabled");
    assert!(manager.act("exposure", "echo").contains("deferred"));
    assert!(
        manager
            .act("exposure", "echo deferred")
            .contains("deferred")
    );
    // SANCTIONED CHANGE (gh #418 Phase E): this row asserted
    // `contains("reconnected")`, which was true only while `reconnect` blocked
    // on the handshake. A reconnect is now a background round, so the honest
    // report is "reconnecting" until the server lands; asserting the old word
    // would require either blocking again (the defect) or a false claim.
    let reconnected = manager.act("reconnect", "echo");
    assert!(
        reconnected.contains("reconnecting"),
        "a started round is reported as reconnecting: {reconnected}"
    );
    manager.wait_until_settled(std::time::Duration::from_secs(30));
    let landed = manager.act("", "");
    assert!(
        landed.contains("connected"),
        "and the reconnect does land: {landed}"
    );
    assert!(
        manager.act("frobnicate", "echo").contains("unknown"),
        "unknown verbs name themselves"
    );
}

// Verifies: gh #53 - a user-level server edited under a trusted
// project writes a knob-only override (the user file keeps the
// transport), and later edits stay in the override.
#[test]
fn trusted_edits_write_project_overrides() {
    if !python3_available() {
        eprintln!("skip: python3 is not installed");
        return;
    }
    let dir = root("override");
    write(
        &dir.join("data/mcp.json"),
        &format!(
            r#"{{"mcpServers": {{"echo": {{"command": "python3", "args": ["{f}"]}}}}}}"#,
            f = fixture()
        ),
    );
    let project = dir.join("project");
    let loaded = load_entries(&dir.join("data"), &project, true);
    let manager = McpManager::load(
        engine("override"),
        dir.join("data/mcp.json"),
        Some(project.join(".lca/mcp.json")),
        loaded.entries,
    );
    assert_eq!(manager.act("disable", "echo"), "`echo` disabled");
    let user: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("data/mcp.json")).expect("read"))
            .expect("json");
    assert!(
        user["mcpServers"]["echo"].get("enabled").is_none(),
        "the user file keeps no knob: {user}"
    );
    let project_file: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(project.join(".lca/mcp.json")).expect("read"),
    )
    .expect("json");
    assert_eq!(project_file["mcpServers"]["echo"]["enabled"], false);
    assert!(
        project_file["mcpServers"]["echo"].get("command").is_none(),
        "knobs only: {project_file}"
    );
}

// Verifies: gh #53 - planning under a trusted project without a file
// still hands the manager an override target (creation, not just
// edits).
#[test]
fn plan_points_at_a_missing_project_file() {
    let dir = root("plan");
    write(
        &dir.join("data/mcp.json"),
        r#"{"mcpServers": {"echo": {"command": "true"}}}"#,
    );
    let project = dir.join("project");
    let (_entries, _grants, _warnings, _user, project_path) =
        McpManager::plan(&dir.join("data"), &project, true);
    assert_eq!(project_path, Some(project.join(".lca/mcp.json")));
    let (_entries, _grants, _warnings, _user, untrusted) =
        McpManager::plan(&dir.join("data"), &project, false);
    assert_eq!(untrusted, None);
}

// Verifies: gh #53 - the prompt section lists reachable servers only
// (codemode/deferred, enabled), with their reachability line.
#[test]
fn prompt_section_lists_reachable_servers() {
    let dir = root("section");
    write(
        &dir.join("data/mcp.json"),
        r#"{"mcpServers": {
            "echo": {"command": "true", "exposure": "deferred", "description": "Echo."},
            "loud": {"command": "true", "exposure": "direct"},
            "off": {"command": "true", "exposure": "codemode", "enabled": false}
        }}"#,
    );
    let loaded = load_entries(&dir.join("data"), &dir.join("project"), false);
    let section = servers_section(&loaded.entries).expect("section");
    assert!(
        section.contains("- echo: Echo. (load with tool_search, then call directly)."),
        "{section}"
    );
    assert!(!section.contains("loud"), "direct tools declare themselves");
    assert!(!section.contains("off"), "disabled stays silent");
}

// Verifies: gh #418 Phase D (gh #290) - the grant assembly covers the hosts a
// sign-in legitimately needs: the server's own host *and* the OAuth metadata
// host the user configured in `mcp.json`. Configuration is the consent, the
// same rule the server URL already follows (FR-PERM-16); a host that is only
// *discovered* stays flow-scoped instead, because the user never named it.
#[test]
fn the_manager_grants_the_configured_oauth_metadata_host() {
    let dir = root("oauth-grants");
    write(
        &dir.join("data/mcp.json"),
        r#"{"mcpServers": {
            "remote": {
                "url": "https://mcp.example.com/mcp",
                "oauth": { "authServerMetadataUrl": "https://idp.example.net/.well-known/oauth-authorization-server" }
            },
            "plain": { "url": "https://plain.example.com/mcp" }
        }}"#,
    );
    let loaded = load_entries(&dir.join("data"), &dir.join("project"), false);
    assert_eq!(loaded.warnings, Vec::<String>::new());
    let (grants, warnings) = lca_mcp::manager::manager_grants(&loaded.entries);
    assert_eq!(warnings, Vec::<String>::new(), "no warnings");
    let hosts: Vec<String> = grants.adhoc_net.iter().map(|p| p.to_string()).collect();
    assert_eq!(
        hosts.len(),
        3,
        "one per server plus the configured metadata host: {hosts:?}"
    );
    let joined = hosts.join(" ");
    for expected in ["mcp.example.com", "idp.example.net", "plain.example.com"] {
        assert!(
            joined.contains(expected),
            "{expected} is granted: {hosts:?}"
        );
    }
    // The flow-scoped rule is unchanged: nothing else is reachable.
    assert!(
        !joined.contains("evil"),
        "only named hosts are granted: {hosts:?}"
    );
}

// Verifies: gh #418 Phase D (gh #290) - the sign-in screen's copy names a
// discovered authorization host, so the user sees where the credential goes.
// An authorization server on the MCP server's own host says nothing extra.
#[test]
fn the_sign_in_copy_names_a_discovered_outside_host() {
    let server = lca_mcp::HttpServerConfig {
        name: "remote".to_string(),
        url: "https://mcp.example.com/mcp".to_string(),
        headers: Default::default(),
        timeout_secs: 0,
        oauth: None,
    };
    let outside = lca_mcp::oauth::via_copy(&server, &["idp.example.net:443".to_string()]);
    assert_eq!(
        outside, "via remote: authorization host idp.example.net:443",
        "the outside host is named"
    );
    let same = lca_mcp::oauth::via_copy(&server, &["mcp.example.com:443".to_string()]);
    assert_eq!(same, "", "the server's own host says nothing");
}

// Verifies: gh #734 - `/mcp` text, modal row and modal detail share one
// connected label that includes a cut-list note.
#[test]
fn the_mcp_status_and_modal_show_a_cut_list_note() {
    use std::sync::{Arc, Mutex};

    let server = lca_testkit::LoopbackServer::start(|request| {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let id = body.get("id").cloned().unwrap_or_default();
        let method = body
            .get("method")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        match method {
            "initialize" => lca_testkit::LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "cut", "version": "1"},
                },
            })),
            "notifications/initialized" => {
                lca_testkit::LoopbackResponse::new(202, "text/plain", "")
            }
            "tools/list" => lca_testkit::LoopbackResponse::json(&serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "tools": [{"name": "t1", "description": "", "inputSchema": {"type": "object"}}],
                    "nextCursor": "same",
                },
            })),
            _ => lca_testkit::LoopbackResponse::new(202, "text/plain", ""),
        }
    });
    let entry = lca_mcp::config::ServerEntry {
        name: "cut".to_string(),
        kind: lca_mcp::config::EntryKind::Http {
            url: format!("{}/mcp", server.url()),
            headers: Default::default(),
            timeout_secs: 5,
            oauth: None,
        },
        enabled: true,
        exposure: lca_mcp::config::McpExposure::Direct,
        tool_exposure: Vec::new(),
        description: String::new(),
        source: lca_mcp::config::ServerSource::User,
    };
    let (grants, _) = lca_mcp::manager::manager_grants(std::slice::from_ref(&entry));
    let root = lca_testkit::scratch_path("lca-mcp-cut-status");
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let caps = Arc::new(lca_tools::Capabilities::new(
        "mcp",
        grants,
        lca_permissions::ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(Always)),
        Arc::new(Mutex::new(
            lca_permissions::GrantStore::open(&root.join("grants.json")).expect("grants"),
        )),
        root.join("project"),
        None,
    ));
    let manager = McpManager::load(caps, root.join("mcp.json"), None, vec![entry]);
    manager.wait_until_settled(std::time::Duration::from_secs(10));
    let text = manager.status_text();
    assert!(
        text.contains("connected (2 tools; list cut short: the server repeated a page marker)"),
        "the /mcp text names the cut: {text}"
    );
    let rows = manager.modal_rows(&[]);
    assert!(
        rows.rows[0]
            .detail
            .contains("list cut short: the server repeated a page marker"),
        "{:?}",
        rows.rows
    );
    let detail = manager.modal_detail("cut").expect("detail");
    assert!(
        detail
            .detail
            .contains("list cut short: the server repeated a page marker"),
        "{}",
        detail.detail
    );
    let _ = std::fs::remove_dir_all(root);
}
