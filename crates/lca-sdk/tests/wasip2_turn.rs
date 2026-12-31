#![allow(missing_docs)] // cfg-off on native leaves an empty test crate
#![cfg(target_arch = "wasm32")]
//! Gh #688: one whole `lca_sdk::Session::send` turn on `wasm32-wasip2` under
//! wasmtime, on the single-thread executor. No thread, no blocking pool, no
//! Tokio runtime; a `#[tokio::test]` would build a runtime and trap.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_protocol::{
    ChatMessage, CommandEffect, CommandSpec, DispatchError, MessageRole, Record,
    StreamGuardVerdict, ToolCall, ToolResult, ToolSpec,
};
use lca_sdk::{Session, TurnEvent};
use lca_testkit::{FakeProvider, fake_usage};

fn root(name: &str) -> PathBuf {
    let root = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(root.join("project")).expect("mkdir project");
    root
}

fn data_dir(root: &Path) -> PathBuf {
    root.join("data")
}

fn project(root: &Path) -> PathBuf {
    root.join("project")
}

fn text_turn(t: lca_testkit::TurnBuilder, text: &str) -> lca_testkit::TurnBuilder {
    t.text(text).usage(fake_usage(10, 2, 0, 0))
}

fn tool_turn(t: lca_testkit::TurnBuilder, name: &str, arguments: &str) -> lca_testkit::TurnBuilder {
    t.tool_call(name, arguments).usage(fake_usage(10, 2, 0, 0))
}

fn records(root: &Path, session: &Session) -> Vec<Record> {
    let store = lca_session::SessionStore::new(data_dir(root));
    let stored = store
        .session(&project(root), session.id())
        .expect("reattach");
    store.read(&stored).expect("read log").records
}

fn tool_result_texts(root: &Path, session: &Session) -> Vec<String> {
    records(root, session)
        .into_iter()
        .filter_map(|record| match record {
            Record::ToolResult { content, .. } => content,
            _ => None,
        })
        .collect()
}

fn events_of(
    session: &Session,
    mut receiver: tokio::sync::broadcast::Receiver<TurnEvent>,
) -> Vec<TurnEvent> {
    let _ = session;
    let mut events = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        events.push(event);
    }
    events
}

// A compaction strategy that calls the synchronous completion backend inside
// its own future poll, which is the nested `rt::block_on` path.
struct SyncCompletionStrategy {
    backend: Arc<lca_core::ext_provider::ProviderBackend>,
}

impl ExtensionDispatch for SyncCompletionStrategy {
    fn name(&self) -> &str {
        "sync-completion"
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::Compaction]
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: "sync-completion".to_string(),
            world: "tool",
        })))
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Ok(Vec::new())
    }
    fn compact(
        &self,
        _records: &[Record],
    ) -> DispatchFuture<'static, Result<String, DispatchError>> {
        let backend = self.backend.clone();
        Box::pin(async move {
            let messages = vec![ChatMessage::text(MessageRole::User, "summarize")];
            let (text, _usage) =
                lca_tools::CompletionBackend::complete(backend.as_ref(), &messages)
                    .map_err(|err| DispatchError::Failed(err.to_string()))?;
            Ok(text)
        })
    }
}

// A guard that never answers: its future never wakes, so only the rt timeout
// can end the wait.
struct SilentGuard;

impl ExtensionDispatch for SilentGuard {
    fn name(&self) -> &str {
        "silent-guard"
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::HooksStreamGuard]
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: "silent-guard".to_string(),
            world: "tool",
        })))
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Ok(Vec::new())
    }
    fn stream_guard_check<'a>(
        &'a self,
        _tail: &'a str,
        _window_dropped: bool,
    ) -> DispatchFuture<'a, Result<StreamGuardVerdict, DispatchError>> {
        Box::pin(std::future::pending())
    }
}

// Verifies: gh #688 - a whole scripted turn writes, reads and answers on
// wasm32-wasip2, and the log is readable from disk afterwards.
#[test]
fn a_scripted_turn_writes_reads_and_answers() {
    let root = root("wasi-turn");
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("write", r#"{"path":"out.txt","content":"hello wasm"}"#)
                .usage(fake_usage(10, 2, 0, 0))
        })
        .turn(|t| tool_turn(t, "read", r#"{"path":"out.txt"}"#))
        .turn(|t| text_turn(t, "answer is ready"))
        .build();
    let session = Session::create(
        project(&root),
        data_dir(&root),
        Arc::new(provider),
        "faux-1",
    )
    .expect("session starts")
    .with_permission_prompt(|_| lca_permissions::Decision::Always);
    let events = session.subscribe();
    let outcome = lca_tools::rt::block_on(session.send("go"));
    assert_eq!(
        outcome.stop_reason,
        lca_protocol::StopReason::Stop,
        "{outcome:?}"
    );
    assert_eq!(
        std::fs::read_to_string(project(&root).join("out.txt")).expect("written file"),
        "hello wasm"
    );
    let results = tool_result_texts(&root, &session);
    assert!(
        results.iter().any(|text| text.contains("hello wasm")),
        "the read saw the written bytes: {results:?}"
    );
    let events = events_of(&session, events);
    let answer: String = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::TextDelta(delta) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answer, "answer is ready");
    assert!(
        records(&root, &session)
            .iter()
            .any(|record| matches!(record, Record::Assistant { .. })),
        "the log holds the assistant record"
    );
}

// Verifies: gh #688 - a pause cancelled from a spawned local task ends the
// turn, and the next prompt on the same session runs.
#[test]
fn a_cancel_during_a_pause_ends_the_turn_and_the_next_prompt_runs() {
    let root = root("wasi-cancel");
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.pause(500)
                .text("never arrives")
                .usage(fake_usage(10, 2, 0, 0))
        })
        .turn(|t| text_turn(t, "second answer"))
        .build();
    let session = std::rc::Rc::new(
        Session::create(
            project(&root),
            data_dir(&root),
            Arc::new(provider),
            "faux-1",
        )
        .expect("session starts"),
    );
    let cancelling = session.clone();
    let _canceller = lca_tools::rt::spawn_local("cancel-after-pause", async move {
        lca_tools::rt::sleep(Duration::from_millis(50)).await;
        cancelling.cancel();
    });
    let first = lca_tools::rt::block_on(session.send("first"));
    assert_eq!(
        first.stop_reason,
        lca_protocol::StopReason::Cancelled,
        "{first:?}"
    );
    let second = lca_tools::rt::block_on(session.send("second"));
    assert_eq!(
        second.stop_reason,
        lca_protocol::StopReason::Stop,
        "{second:?}"
    );
    assert_eq!(second.status, lca_core::TurnStatus::Ok);
}

// Verifies: gh #688 - a write outside the workspace is denied by default and
// the denial is recorded in the session log.
#[test]
fn a_denied_write_outside_the_workspace_is_recorded() {
    let root = root("wasi-denied-write");
    let provider = FakeProvider::builder()
        .turn(|t| tool_turn(t, "write", r#"{"path":"../outside.txt","content":"nope"}"#))
        .turn(|t| text_turn(t, "done"))
        .build();
    let session = Session::create(
        project(&root),
        data_dir(&root),
        Arc::new(provider),
        "faux-1",
    )
    .expect("session starts");
    let outcome = lca_tools::rt::block_on(session.send("write outside"));
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    assert!(
        std::fs::read_to_string(root.join("outside.txt")).is_err(),
        "the denied write left no file"
    );
    assert!(
        records(&root, &session).iter().any(|record| matches!(
            record,
            Record::Permission {
                decision: lca_protocol::PermissionDecision::Denied,
                ..
            }
        )),
        "the denial is recorded"
    );
}

// Verifies: gh #688 - an "always" answer saved in one session is reloaded by
// the next session, which writes outside the workspace without a prompt.
#[test]
fn an_always_answer_is_saved_and_reloaded() {
    let root = root("wasi-always-grant");
    let path = root.join("outside.txt");
    let first_provider = FakeProvider::builder()
        .turn(|t| tool_turn(t, "write", r#"{"path":"../outside.txt","content":"first"}"#))
        .turn(|t| text_turn(t, "done"))
        .build();
    let first = Session::create(
        project(&root),
        data_dir(&root),
        Arc::new(first_provider),
        "faux-1",
    )
    .expect("session starts")
    .with_permission_prompt(|_| lca_permissions::Decision::Always);
    let outcome = lca_tools::rt::block_on(first.send("write outside"));
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    assert_eq!(
        std::fs::read_to_string(&path).expect("first write"),
        "first"
    );
    let stored =
        std::fs::read_to_string(data_dir(&root).join("grants.json")).expect("grant store saved");
    assert!(
        stored.contains("outside.txt"),
        "the grant was persisted: {stored}"
    );

    let second_provider = FakeProvider::builder()
        .turn(|t| {
            tool_turn(
                t,
                "write",
                r#"{"path":"../outside.txt","content":"second"}"#,
            )
        })
        .turn(|t| text_turn(t, "done"))
        .build();
    let second = Session::create(
        project(&root),
        data_dir(&root),
        Arc::new(second_provider),
        "faux-1",
    )
    .expect("second session starts");
    let outcome = lca_tools::rt::block_on(second.send("write outside again"));
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    assert_eq!(
        std::fs::read_to_string(&path).expect("second write"),
        "second",
        "the reloaded grant allowed the write with no prompt"
    );
}

// Verifies: gh #688 - compaction whose strategy calls the synchronous
// completion backend inside the turn finishes (nested block_on).
#[test]
fn a_compaction_that_completes_synchronously_inside_the_turn_finishes() {
    let root = root("wasi-compaction");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| t.text("first reply").usage(fake_usage(9000, 10, 0, 0)))
            .turn(|t| {
                t.text("SYNTHESIS: summary")
                    .usage(fake_usage(1000, 10, 0, 0))
            })
            .turn(|t| t.text("second reply").usage(fake_usage(10, 5, 0, 0)))
            .build(),
    );
    let backend = Arc::new(lca_core::ext_provider::ProviderBackend::new(
        provider.clone(),
        "faux-1",
        "wasi-session",
    ));
    let mut registry = lca_core::ExtensionRegistry::new();
    registry.register(Arc::new(SyncCompletionStrategy {
        backend: backend.clone(),
    }));
    let completion: Arc<dyn lca_tools::CompletionBackend> = backend.clone();
    let session = Session::create(project(&root), data_dir(&root), provider, "faux-1")
        .expect("session starts")
        .with_extensions(Arc::new(registry))
        .with_agent_config(move |config| {
            config.model_context_window = 10_000;
            config.compaction_threshold = 0.5;
            config.compaction_keep_recent_tokens = 0;
            config.completion_backend = Some(completion);
        });
    let first = lca_tools::rt::block_on(session.send("first"));
    assert_eq!(first.status, lca_core::TurnStatus::Ok, "{first:?}");
    let second = lca_tools::rt::block_on(session.send("second"));
    assert_eq!(second.status, lca_core::TurnStatus::Ok, "{second:?}");
    assert!(
        records(&root, &session)
            .iter()
            .any(|record| matches!(record, Record::Compaction { summary, .. } if summary.contains("SYNTHESIS"))),
        "the synchronous completion produced the compaction record"
    );
}

// Verifies: gh #688 - a retry waits out its backoff via rt::sleep.
#[test]
fn a_retry_waits_for_its_backoff() {
    let root = root("wasi-retry");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| t.error("overloaded", true).usage(fake_usage(1, 0, 0, 0)))
            .turn(|t| text_turn(t, "after retry"))
            .build(),
    );
    let session = Session::create(project(&root), data_dir(&root), provider.clone(), "faux-1")
        .expect("session starts")
        .with_agent_config(|config| {
            config.retry_limit = 2;
            config.retry_base_delay = Duration::from_millis(80);
            config.retry_max_delay = Duration::from_secs(1);
        });
    let started = Instant::now();
    let outcome = lca_tools::rt::block_on(session.send("hi"));
    let elapsed = started.elapsed();
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    assert_eq!(provider.call_count(), 2, "one retry ran");
    assert!(
        elapsed >= Duration::from_millis(50),
        "the turn waited for the 80 ms backoff, took {elapsed:?}"
    );
}

// Verifies: gh #688 - a stream guard that never answers fails open after its
// deadline instead of stalling the stream.
#[test]
fn a_guard_that_never_answers_fails_open_after_its_deadline() {
    let root = root("wasi-guard-timeout");
    let provider = FakeProvider::builder()
        .turn(|t| text_turn(t, "stream text"))
        .build();
    let mut registry = lca_core::ExtensionRegistry::new();
    registry.register(Arc::new(SilentGuard));
    let session = Session::create(
        project(&root),
        data_dir(&root),
        Arc::new(provider),
        "faux-1",
    )
    .expect("session starts")
    .with_extensions(Arc::new(registry));
    let events = session.subscribe();
    let started = Instant::now();
    let outcome = lca_tools::rt::block_on(session.send("go"));
    let elapsed = started.elapsed();
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    assert!(
        elapsed >= Duration::from_millis(150),
        "the guard deadline was waited out, took {elapsed:?}"
    );
    let events = events_of(&session, events);
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::TextDelta(delta) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "stream text");
}

// Verifies: gh #688 - glob and grep respect a .gitignore on wasm.
#[test]
fn glob_and_grep_respect_a_gitignore() {
    let root = root("wasi-gitignore");
    let work = project(&root);
    std::fs::write(work.join(".gitignore"), "ignored.txt\n").expect("write gitignore");
    std::fs::write(work.join("ignored.txt"), "needle ignored\n").expect("write ignored");
    std::fs::write(work.join("visible.txt"), "needle visible\n").expect("write visible");
    let provider = FakeProvider::builder()
        .turn(|t| tool_turn(t, "glob", r#"{"pattern":"*.txt"}"#))
        .turn(|t| tool_turn(t, "grep", r#"{"pattern":"needle"}"#))
        .turn(|t| text_turn(t, "done"))
        .build();
    let session = Session::create(work, data_dir(&root), Arc::new(provider), "faux-1")
        .expect("session starts");
    let outcome = lca_tools::rt::block_on(session.send("search"));
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    let results = tool_result_texts(&root, &session);
    let glob = results
        .iter()
        .find(|text| text.contains("visible.txt"))
        .expect("glob result");
    assert!(glob.contains("visible.txt"), "{glob}");
    assert!(!glob.contains("ignored.txt"), "{glob}");
    let grep = results
        .iter()
        .find(|text| text.contains("visible.txt:1:"))
        .expect("grep result");
    assert!(grep.contains("needle visible"), "{grep}");
    assert!(!grep.contains("needle ignored"), "{grep}");
}

// Verifies: gh #688 - a resumed session sends the earlier turns' content.
#[test]
fn a_resumed_session_sends_the_earlier_turns() {
    let root = root("wasi-resume");
    let first_provider = FakeProvider::builder()
        .turn(|t| text_turn(t, "first answer"))
        .build();
    let first = Session::create(
        project(&root),
        data_dir(&root),
        Arc::new(first_provider),
        "faux-1",
    )
    .expect("session starts");
    let id = first.id().to_string();
    let outcome = lca_tools::rt::block_on(first.send("remember this question"));
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    drop(first);

    let second_provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| text_turn(t, "second answer"))
            .build(),
    );
    let resumed = Session::resume(
        project(&root),
        data_dir(&root),
        &id,
        second_provider.clone(),
        "faux-1",
    )
    .expect("session resumes");
    let outcome = lca_tools::rt::block_on(resumed.send("next question"));
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");
    let request = second_provider.last_request().expect("request sent");
    let joined: String = request
        .messages
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            lca_protocol::ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("remember this question") && joined.contains("first answer"),
        "the resumed request carries the earlier turn: {joined}"
    );
}
