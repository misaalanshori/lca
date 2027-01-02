//! The SDK's host setup without `lca-cli` (gh #690): trust reaches the system
//! prompt, opening writes nothing, and host configuration outranks the user
//! file.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lca_protocol::{ContentBlock, MessageRole};
use lca_sdk::ExtensionRegistry;
use lca_sdk::setup::{HostSetup, HostState, OpenRecord};
use lca_testkit::{FakeProvider, fake_usage};

fn scratch(name: &str) -> PathBuf {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("project")).expect("mkdir project");
    root
}

fn setup(root: &Path, config: BTreeMap<String, String>, trust_workspace: bool) -> HostSetup {
    HostSetup {
        cwd: root.join("project"),
        data_dir: root.join("data"),
        config,
        trust_workspace,
        allow_hosts: Vec::new(),
        platform: "a web browser".to_string(),
    }
}

fn provider() -> Arc<FakeProvider> {
    Arc::new(
        FakeProvider::builder()
            .turn(|t| t.text("done").usage(fake_usage(10, 2, 0, 0)))
            .build(),
    )
}

fn request_system_prompt(provider: &FakeProvider) -> String {
    let request = provider.last_request().expect("a request");
    let system = request
        .messages
        .iter()
        .find(|message| message.role == MessageRole::System)
        .expect("the request carries the system prompt");
    system
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// Verifies: gh #690 - with `trust_workspace`, the project's AGENTS.md is in
// the system prompt; without it, it is not.
#[tokio::test]
async fn session_trust_loads_project_instructions() {
    let root = scratch("sdk-setup-trust");
    std::fs::write(
        root.join("project/AGENTS.md"),
        "Trusted project instructions.\n",
    )
    .expect("write AGENTS.md");
    let trusted_provider = provider();
    let state = HostState::load(setup(&root, BTreeMap::new(), true)).expect("load");
    let trusted = state
        .open(
            OpenRecord::New,
            trusted_provider.clone(),
            "faux-1",
            ExtensionRegistry::new(),
        )
        .expect("open");
    trusted.send("hello").await;
    let prompt = request_system_prompt(&trusted_provider);
    assert!(
        prompt.contains("Trusted project instructions."),
        "trusted session prompt carries AGENTS.md:\n{prompt}"
    );

    let untrusted_provider = provider();
    let state = HostState::load(setup(&root, BTreeMap::new(), false)).expect("load");
    let untrusted = state
        .open(
            OpenRecord::New,
            untrusted_provider.clone(),
            "faux-1",
            ExtensionRegistry::new(),
        )
        .expect("open");
    untrusted.send("hello").await;
    let prompt = request_system_prompt(&untrusted_provider);
    assert!(
        !prompt.contains("Trusted project instructions."),
        "untrusted session prompt omits AGENTS.md:\n{prompt}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #690 - opening a pending session leaves no folder on disk; the
// first prompt materializes it.
#[tokio::test]
async fn an_opened_session_leaves_no_folder_until_the_first_prompt() {
    let root = scratch("sdk-setup-lazy");
    let data = root.join("data");
    let state = HostState::load(setup(&root, BTreeMap::new(), true)).expect("load");
    let session = state
        .open(
            OpenRecord::New,
            provider(),
            "faux-1",
            ExtensionRegistry::new(),
        )
        .expect("open");
    assert!(
        !data.join("sessions").exists(),
        "opening writes no session folder"
    );
    assert!(!session.id().is_empty());
    session.send("hello").await;
    assert!(
        data.join("sessions").exists(),
        "the first prompt materializes the session"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #690 - a host setting beats the user config file, and the user
// file is read from the host data dir.
#[test]
fn a_host_setting_outranks_the_user_file() {
    let root = scratch("sdk-setup-config");
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("mkdir data");
    std::fs::write(data.join("config.toml"), "model = \"from-user\"\n").expect("write");
    let mut host = BTreeMap::new();
    host.insert("model".to_string(), "from-host".to_string());
    let state = HostState::load(setup(&root, host, true)).expect("load");
    assert_eq!(
        state.config.model(),
        Some("from-host"),
        "the host flag layer wins over the user file"
    );
    let _ = std::fs::remove_dir_all(&root);
}
