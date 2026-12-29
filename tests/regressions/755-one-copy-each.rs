//! Gh #755: provider adapters, lock helpers and empty command bodies exist once.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lca_ext_abi::World;
use lca_permissions::{GrantStore, ScopeRoots, SharedPrompt};
use lca_protocol::{DispatchError, IdentityOutcome};
use lca_tools::{Capabilities, CapabilityGrants};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path:?}: {err}"))
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if !name.ends_with("_tests.rs") {
                out.push(path);
            }
        }
    }
}

// Verifies: gh #755 - `fn lock<T` exists once outside tests.
#[test]
fn there_is_one_lock_helper() {
    let mut files = Vec::new();
    for base in ["crates", "extensions"] {
        let dir = root().join(base);
        for entry in std::fs::read_dir(&dir)
            .expect("workspace members")
            .flatten()
        {
            let src = entry.path().join("src");
            if src.is_dir() {
                rust_sources(&src, &mut files);
            }
        }
    }
    let mut holders = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).expect("read source");
        if text.contains("fn lock<T") {
            holders.push(
                file.strip_prefix(root())
                    .unwrap_or(&file)
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
    assert_eq!(
        holders,
        vec!["crates/lca-protocol/src/sync.rs"],
        "the lock helper has one home"
    );
}

// Verifies: gh #755 - the nine native provider files are declarations of one
// macro, not nine copies of the adapter.
#[test]
fn every_native_provider_is_a_declaration() {
    let names = [
        "anthropic",
        "antigravity",
        "codex",
        "github-copilot",
        "grok",
        "kimi-coding",
        "llama",
        "meta",
        "openrouter",
    ];
    for name in names {
        let text = read(&format!("extensions/{name}/src/native.rs"));
        assert!(
            text.contains("native_provider!"),
            "{name} declares native_provider!"
        );
        assert!(
            !text.contains("impl ExtensionDispatch"),
            "{name} does not write its own ExtensionDispatch"
        );
        assert!(
            text.lines().count() <= 45,
            "{name} native.rs is {} lines",
            text.lines().count()
        );
    }
}

fn capability() -> Arc<Capabilities> {
    let root = lca_testkit::scratch_path("755-native-provider");
    std::fs::create_dir_all(root.join("project")).expect("mkdir");
    Arc::new(Capabilities::new(
        "755-native-provider",
        CapabilityGrants {
            credentials: true,
            ..CapabilityGrants::default()
        },
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(std::sync::Mutex::new(SharedPrompt::default())),
        Arc::new(std::sync::Mutex::new(GrantStore::empty())),
        root.join("project"),
        None,
    ))
}

// Verifies: gh #755 - every native provider answers the same contract as before
// the macro: its name, its worlds, its MissingWorld tool text, its commands and
// a clean logout.
#[test]
fn every_native_provider_answers_like_before() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let handles: Vec<(&str, bool, Box<dyn lca_ext_abi::ExtensionDispatch>)> = vec![
        (
            "anthropic",
            false,
            Box::new(anthropic::Anthropic::new(capability())),
        ),
        (
            "antigravity",
            false,
            Box::new(antigravity::Antigravity::new(capability())),
        ),
        ("codex", false, Box::new(codex::Codex::new(capability()))),
        (
            "github-copilot",
            false,
            Box::new(github_copilot::GitHubCopilot::new(capability())),
        ),
        ("grok", false, Box::new(grok::Grok::new(capability()))),
        (
            "kimi-coding",
            false,
            Box::new(kimi_coding::KimiCoding::new(capability())),
        ),
        ("llama", true, Box::new(llama::Llama::new(capability()))),
        ("meta", false, Box::new(meta::Meta::new(capability()))),
        (
            "openrouter",
            false,
            Box::new(openrouter::OpenRouter::new(capability())),
        ),
    ];
    for (name, has_command, handle) in handles {
        assert_eq!(handle.name(), name);
        let worlds = handle.worlds();
        assert!(worlds.contains(&World::Provider), "{name} provider world");
        assert_eq!(
            worlds.contains(&World::Command),
            has_command,
            "{name} command world"
        );
        match handle.tool_specs() {
            Err(DispatchError::MissingWorld { extension, world }) => {
                assert_eq!(extension, name, "{name} MissingWorld extension");
                assert_eq!(world, "tool", "{name} MissingWorld world");
            }
            other => panic!("{name} tool_specs: {other:?}"),
        }
        let specs = handle.command_specs().expect("command_specs");
        if has_command {
            assert_eq!(specs.len(), 1, "{name} has one command");
        } else {
            assert!(specs.is_empty(), "{name} has no commands: {specs:?}");
        }
        let outcome = runtime
            .block_on(handle.identity_logout())
            .expect("identity_logout");
        assert!(
            matches!(outcome, IdentityOutcome::Ok),
            "{name} logout: {outcome:?}"
        );
    }
}
