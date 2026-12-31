//! Shared doubles for audit batch 2's gh #36/#45 rows: the real
//! `compaction-default` strategy fixture and small hook/strategy doubles.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_core::ext_provider::ProviderBackend;
use lca_core::{AgentConfig, ExtensionRegistry};
use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_permissions::{Action, Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ContentBlock, DispatchError, Record};
use lca_session::{Session, SessionStore};
use lca_testkit::FakeProvider;
use lca_tools::{Capabilities, CompletionBackend};

use super::{Harness, default_config, harness, scratch};

/// Recorded `(reason, error)` pairs from `session_compact_failed`.
pub type FailureLog = Arc<Mutex<Vec<(String, Option<String>)>>>;

struct QuietPrompt;

impl PermissionPrompt for QuietPrompt {
    fn ask(&mut self, _action: &Action) -> Decision {
        Decision::Denied
    }

    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn strategy_roots(root: &std::path::Path) -> ScopeRoots {
    ScopeRoots {
        workspace: root.join("project"),
        private: root.join("private"),
        home_config: root.join("config"),
        temp: root.join("tmp"),
        state_dir: root.join("data"),
    }
}

/// One session wired to the real `compaction-default` strategy and a fake
/// provider, so rows can assert the actual summary request.
pub struct DefaultFixture {
    pub store: Arc<SessionStore>,
    pub session: Session,
    pub extensions: Arc<ExtensionRegistry>,
    pub backend: Arc<ProviderBackend>,
    pub provider: Arc<FakeProvider>,
}

pub fn default_fixture(name: &str, provider: FakeProvider) -> DefaultFixture {
    let root = scratch(name);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let provider = Arc::new(provider);
    let backend = Arc::new(ProviderBackend::new(
        provider.clone(),
        "faux-1",
        "gh36-instructions",
    ));
    let cap = Arc::new(Capabilities::new(
        "compaction-default",
        compaction_default::manifest_grants(),
        strategy_roots(&root),
        Arc::new(Mutex::new(QuietPrompt)),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grants"),
        )),
        root.join("project"),
        None,
    ));
    cap.set_completion(backend.clone());
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(compaction_default::CompactionDefault::new(cap)));
    let store = Arc::new(SessionStore::new(root.join("data")));
    let session = store.create_session(&project, "test").expect("session");
    for (id, content) in [("u1", "first request"), ("u2", "second request")] {
        store
            .append(
                &session,
                Record::User {
                    v: lca_protocol::FORMAT_VERSION,
                    ts: 1_700_000_000_000,
                    id: id.to_string(),
                    parent: None,
                    content: content.to_string(),
                    attachments: Vec::new(),
                    queue: None,
                },
            )
            .expect("append");
    }
    DefaultFixture {
        store,
        session,
        extensions: Arc::new(registry),
        backend,
        provider,
    }
}

pub fn compact_with(f: &DefaultFixture, instructions: Option<&str>) -> Result<String, String> {
    lca_core::compact_now(
        f.store.clone(),
        f.session.clone(),
        f.extensions.clone(),
        Some(f.backend.clone() as Arc<dyn CompletionBackend>),
        None,
        instructions.map(str::to_string),
    )
}

pub fn summary_request(provider: &FakeProvider) -> String {
    provider
        .last_request()
        .expect("a summary request")
        .messages
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// A `hooks-compaction` double that optionally vetoes and records failure
/// observations.
pub struct RecordingHook {
    pub deny: Option<&'static str>,
    pub before: Arc<Mutex<Vec<String>>>,
    pub failures: FailureLog,
}

impl ExtensionDispatch for RecordingHook {
    fn name(&self) -> &str {
        "recording-hook"
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::HooksCompaction]
    }
    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a lca_protocol::ToolCall,
    ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "tool",
        })))
    }
    fn on_session_before_compact<'a>(
        &'a self,
        reason: &'a str,
    ) -> DispatchFuture<'a, Result<lca_protocol::CompactVerdict, DispatchError>> {
        self.before.lock().expect("before").push(reason.to_string());
        let verdict = match self.deny {
            Some(reason) => lca_protocol::CompactVerdict::Deny(reason.to_string()),
            None => lca_protocol::CompactVerdict::Allow,
        };
        Box::pin(std::future::ready(Ok(verdict)))
    }
    fn on_session_compact_failed<'a>(
        &'a self,
        reason: &'a str,
        error: Option<&'a str>,
    ) -> DispatchFuture<'a, Result<(), DispatchError>> {
        self.failures
            .lock()
            .expect("failures")
            .push((reason.to_string(), error.map(str::to_string)));
        Box::pin(std::future::ready(Ok(())))
    }
}

/// A compaction strategy whose `compact` always fails.
pub struct FailingCompact;

impl ExtensionDispatch for FailingCompact {
    fn name(&self) -> &str {
        "failing-compact"
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::Compaction]
    }
    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a lca_protocol::ToolCall,
    ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "tool",
        })))
    }
    fn compact(
        &self,
        _records: &[Record],
    ) -> DispatchFuture<'static, Result<String, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::Failed(
            "summary exploded".to_string(),
        ))))
    }
}

/// A two-record session and harness around a supplied registry.
pub fn manual_fixture(
    name: &str,
    registry: ExtensionRegistry,
) -> (Arc<SessionStore>, Session, Harness) {
    let provider = FakeProvider::builder().build();
    let config: AgentConfig = AgentConfig {
        extensions: Arc::new(registry),
        ..default_config()
    };
    let h = harness(name, provider, config);
    let store = Arc::new(SessionStore::new(h.root.join("data")));
    let session = store.session(&h.project, h.session.id()).expect("reattach");
    for id in ["u1", "u2"] {
        store
            .append(
                &session,
                Record::User {
                    v: lca_protocol::FORMAT_VERSION,
                    ts: 1,
                    id: id.to_string(),
                    parent: None,
                    content: format!("prompt {id}"),
                    attachments: Vec::new(),
                    queue: None,
                },
            )
            .expect("append");
    }
    (store, session, h)
}
