//! Gh #194: live mid-stream interception for `stream-guard` (TTSR).
//!
//! The mock provider streams a forbidden token between clean deltas; the real
//! `stream-guard` native handle is consulted through the host's
//! `hooks-stream-guard` surface. A trip cancels the stream before the rest of
//! the completion arrives, keeps the partial text already painted, emits a
//! notice naming the rule id, records the extension event, and queues the
//! reminder as a follow-up for the next turn.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::CollectingSink;
use common::hooks::{PromptSpy, harness, turn};
use lca_core::{ExtensionRegistry, StopReason, TurnEvent, TurnStatus};
use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_permissions::{GrantStore, PermissionPrompt, ScopeRoots};
use lca_protocol::{
    CommandEffect, CommandSpec, DispatchError, StreamGuardTrip, StreamGuardVerdict, SubmitMode,
    ToolCall, ToolResult, ToolSpec,
};
use lca_session::ViewMode;
use lca_testkit::{FakeProvider, fake_usage};

const RULES: &str = r#"
[[rule]]
id = "no-unwrap"
pattern = '\.unwrap\(\)'
reminder = "Avoid .unwrap(); return a Result with ? instead."

[[rule]]
id = "no-box-leak"
pattern = 'Box::leak\b'
reminder = "Do not use Box::leak; use Arc instead."
"#;

fn write_private_rules(root: &std::path::Path, rules: &str) {
    let dir = root.join("private").join("stream-guard");
    std::fs::create_dir_all(&dir).expect("mkdir private rules");
    std::fs::write(dir.join("rules.toml"), rules).expect("write private rules");
}

fn write_project_rules(root: &std::path::Path, rules: &str) {
    let path = root
        .join("project")
        .join(".lca")
        .join("extensions")
        .join("stream-guard")
        .join("rules.toml");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir project rules");
    std::fs::write(path, rules).expect("write project rules");
}

fn real_guard(root: &std::path::Path, project_trusted: bool) -> Arc<dyn ExtensionDispatch> {
    let prompt: Arc<Mutex<dyn PermissionPrompt>> = Arc::new(Mutex::new(PromptSpy::default()));
    let store = Arc::new(Mutex::new(
        GrantStore::open(&root.join("grants-194.json")).expect("grant store"),
    ));
    let cap = Arc::new(lca_tools::Capabilities::new(
        "stream-guard",
        stream_guard::manifest_grants(),
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt,
        store,
        root.join("project"),
        None,
    ));
    Arc::new(stream_guard::StreamGuard::new(cap, project_trusted))
}

fn registry_with(handle: Arc<dyn ExtensionDispatch>) -> ExtensionRegistry {
    let mut registry = ExtensionRegistry::new();
    registry.register(handle);
    registry
}

fn messages_text(request: &lca_provider::CompletionRequest) -> String {
    request
        .messages
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            lca_protocol::ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn extension_events(sink: &CollectingSink) -> Vec<(String, String, String)> {
    sink.events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ExtensionEvent {
                extension,
                event,
                detail,
            } => Some((extension.clone(), event.clone(), detail.clone())),
            _ => None,
        })
        .collect()
}

// Verifies: gh #194 AC2 - a streaming delta matching a rule cancels the stream
// before the turn completes; the rest of the scripted completion never arrives,
// and the turn ends in the same cancelled shape as a user cancel.
#[tokio::test]
async fn a_streaming_delta_matching_a_rule_cancels_the_stream_before_the_turn_completes() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("prefix ")
                .text("let x = opt.unwrap();")
                .text(" forbidden tail that must never arrive")
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("unused retry").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("live-guard-cancel", provider, ExtensionRegistry::new());
    write_private_rules(&h.root, RULES);
    h.config.extensions = Arc::new(registry_with(real_guard(&h.root, false)));
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "start", &mut sink).await;

    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    assert_eq!(outcome.status, TurnStatus::Ok);
    assert_eq!(
        h.provider.call_count(),
        1,
        "a cancelled attempt is not retried"
    );
    assert_eq!(sink.texts(), "prefix ");
    assert!(
        !sink.texts().contains("forbidden tail"),
        "the rest of the completion did not arrive: {:?}",
        sink.texts()
    );
    assert!(
        !sink
            .events
            .iter()
            .any(|event| matches!(event, TurnEvent::Error { .. })),
        "a guard cancellation is the user-cancel shape, not an error"
    );
}

// Verifies: gh #194 AC2 - a pattern split across two deltas is caught by the
// host's bounded sliding tail (the window is the unit, not the delta).
#[tokio::test]
async fn a_pattern_split_across_two_deltas_is_caught_by_the_sliding_window() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("call Box")
                .text("::leak(x)")
                .text(" trailing text")
                .usage(fake_usage(10, 5, 0, 0))
        })
        .build();
    let mut h = harness("live-guard-split", provider, ExtensionRegistry::new());
    write_private_rules(&h.root, RULES);
    h.config.extensions = Arc::new(registry_with(real_guard(&h.root, false)));
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "start", &mut sink).await;

    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    assert_eq!(sink.texts(), "call Box");
    assert!(
        !sink.texts().contains("trailing text"),
        "the matching delta and everything after it were stopped"
    );
    let events = extension_events(&sink);
    assert!(
        events
            .iter()
            .any(|(extension, event, detail)| extension == "stream-guard"
                && event == "notice"
                && detail.contains("no-box-leak")),
        "the split pattern named its rule: {events:?}"
    );
}

// Verifies: gh #194 AC3 - the tripped rule's reminder is queued as a follow-up
// in the existing steer/follow-up queue, and the next turn's request visibly
// carries it.
#[tokio::test]
async fn the_tripped_rules_reminder_is_queued_as_a_follow_up_and_reaches_the_next_request() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("call opt.unwrap(); now")
                .text(" this tail is dropped")
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("corrected").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("live-guard-followup", provider, ExtensionRegistry::new());
    write_private_rules(&h.root, RULES);
    h.config.extensions = Arc::new(registry_with(real_guard(&h.root, false)));
    let mut sink = CollectingSink::default();
    let first = turn(&mut h, "start", &mut sink).await;
    assert_eq!(first.stop_reason, StopReason::Cancelled);

    {
        let queue = h.config.steer.lock().expect("queue");
        assert_eq!(queue.len(), 1, "exactly one reminder queued: {queue:?}");
        assert_eq!(queue[0].mode, SubmitMode::FollowUp);
        assert!(queue[0].text.contains("Result with ?"));
    }

    let mut second_sink = CollectingSink::default();
    let second = turn(&mut h, "continue", &mut second_sink).await;
    assert_eq!(second.status, TurnStatus::Ok);
    assert_eq!(second.stop_reason, StopReason::Stop);
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2, "the follow-up turn made its own request");
    let carried = messages_text(&requests[1]);
    assert!(
        carried.contains("Avoid .unwrap(); return a Result with ? instead."),
        "the next request carries the reminder: {carried}"
    );
    assert!(
        second_sink.events.iter().any(|event| matches!(
            event,
            TurnEvent::UserInjected { text, mode }
                if text.contains("Result with ?") && mode == "follow-up"
        )),
        "the reminder crossed the boundary with its follow-up marker: {:?}",
        second_sink.events
    );
    let log = h
        .store
        .read_with(&h.session, ViewMode::Display)
        .expect("read")
        .records;
    assert!(
        log.iter().any(|record| matches!(
            record,
            lca_protocol::Record::User {
                content,
                queue: Some(marker),
                ..
            } if content.contains("Result with ?") && marker == "follow-up"
        )),
        "the reminder is recorded in the session history with its marker"
    );
}

// Verifies: gh #194 AC4 - a trip emits a visible notice naming the rule id and
// reminder (never the matched secret text), records an extension event, and
// the partial text already streamed remains on screen.
#[tokio::test]
async fn a_tripped_rule_emits_a_notice_naming_the_rule_id_and_the_turn_shows_its_partial_text() {
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.text("visible prefix ")
                .text("ghp_SUPERSECRETTOKEN123456789012345678")
                .text(" after")
                .usage(fake_usage(10, 5, 0, 0))
        })
        .build();
    let rules = "[[rule]]\nid = \"secret-leak\"\npattern = 'ghp_[A-Za-z0-9]{20}'\nreminder = \"Never emit hardcoded API tokens.\"\n";
    let mut h = harness("live-guard-notice", provider, ExtensionRegistry::new());
    write_private_rules(&h.root, rules);
    h.config.extensions = Arc::new(registry_with(real_guard(&h.root, false)));
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "start", &mut sink).await;

    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    assert_eq!(
        sink.texts(),
        "visible prefix ",
        "the already-painted partial text is kept, the matching delta is not"
    );
    let events = extension_events(&sink);
    let notice = events
        .iter()
        .find(|(extension, event, _)| extension == "stream-guard" && event == "notice")
        .unwrap_or_else(|| panic!("a visible notice was emitted: {events:?}"));
    assert!(notice.2.contains("secret-leak"), "{}", notice.2);
    assert!(
        notice.2.contains("Never emit hardcoded API tokens."),
        "{}",
        notice.2
    );
    assert!(
        !notice.2.contains("ghp_"),
        "the notice never echoes the matched secret: {}",
        notice.2
    );
    let log = h
        .store
        .read_with(&h.session, ViewMode::Audit)
        .expect("read")
        .records;
    let record = log
        .iter()
        .find_map(|record| match record {
            lca_protocol::Record::ExtensionEvent {
                extension, detail, ..
            } if extension == "stream-guard" => Some(detail.clone()),
            _ => None,
        })
        .expect("the trip is on record as an extension event");
    assert!(record.contains("secret-leak"), "{record}");
    assert!(!record.contains("ghp_"), "{record}");
}

// Verifies: gh #194 AC1/AC5 - an untrusted project's rules are not active while
// the user's own private rules are; a trusted project's rules are active.
#[tokio::test]
async fn a_rule_in_an_untrusted_project_is_not_active_while_private_rules_are() {
    let project_rules = "[[rule]]\nid = \"project-rule\"\npattern = 'PROJECT_FORBIDDEN'\nreminder = \"project reminder\"\n";
    let private_rules = "[[rule]]\nid = \"private-rule\"\npattern = 'PRIVATE_FORBIDDEN'\nreminder = \"private reminder\"\n";
    let provider = FakeProvider::builder()
        .turn(|t| t.text("PROJECT_FORBIDDEN").usage(fake_usage(1, 1, 0, 0)))
        .turn(|t| t.text("PRIVATE_FORBIDDEN").usage(fake_usage(1, 1, 0, 0)))
        .build();
    let mut h = harness("live-guard-trust", provider, ExtensionRegistry::new());
    write_project_rules(&h.root, project_rules);
    write_private_rules(&h.root, private_rules);
    h.config.extensions = Arc::new(registry_with(real_guard(&h.root, false)));
    let mut sink = CollectingSink::default();

    let untrusted = turn(&mut h, "first", &mut sink).await;
    assert_eq!(
        untrusted.stop_reason,
        StopReason::Stop,
        "an untrusted project's rule is inactive"
    );
    assert_eq!(sink.texts(), "PROJECT_FORBIDDEN");

    let private = turn(&mut h, "second", &mut sink).await;
    assert_eq!(
        private.stop_reason,
        StopReason::Cancelled,
        "the private rule is active"
    );
    assert!(
        extension_events(&sink)
            .iter()
            .any(|(_, event, detail)| { event == "notice" && detail.contains("private-rule") })
    );

    // Trusted: the project rule loads and trips too.
    let provider = FakeProvider::builder()
        .turn(|t| t.text("PROJECT_FORBIDDEN").usage(fake_usage(1, 1, 0, 0)))
        .build();
    let mut trusted = harness("live-guard-trusted", provider, ExtensionRegistry::new());
    write_project_rules(&trusted.root, project_rules);
    write_private_rules(&trusted.root, private_rules);
    trusted.config.extensions = Arc::new(registry_with(real_guard(&trusted.root, true)));
    let mut trusted_sink = CollectingSink::default();
    let outcome = turn(&mut trusted, "go", &mut trusted_sink).await;
    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    assert!(
        extension_events(&trusted_sink)
            .iter()
            .any(|(_, event, detail)| { event == "notice" && detail.contains("project-rule") })
    );
}

// Verifies: gh #194 AC2/AC5 - a clean stream triggers no rule, emits no notice
// and queues nothing; the zero-guard case (no extension registered) completes
// normally with no extra events.
#[tokio::test]
async fn a_clean_stream_triggers_no_rule_and_completes_normally() {
    let provider = || {
        FakeProvider::builder()
            .turn(|t| {
                t.text("all good ")
                    .text("nothing forbidden here")
                    .usage(fake_usage(10, 5, 0, 0))
            })
            .build()
    };
    let mut h = harness("live-guard-clean", provider(), ExtensionRegistry::new());
    write_private_rules(&h.root, RULES);
    h.config.extensions = Arc::new(registry_with(real_guard(&h.root, false)));
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "start", &mut sink).await;

    assert_eq!(outcome.status, TurnStatus::Ok);
    assert_eq!(outcome.stop_reason, StopReason::Stop);
    assert_eq!(sink.texts(), "all good nothing forbidden here");
    assert!(
        extension_events(&sink).is_empty(),
        "a clean stream emits nothing: {:?}",
        extension_events(&sink)
    );
    assert!(h.config.steer.lock().expect("queue").is_empty());

    let zero_provider = FakeProvider::builder()
        .turn(|t| t.text("zero guard clean").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut zero = harness("live-guard-zero", zero_provider, ExtensionRegistry::new());
    let mut zero_sink = CollectingSink::default();
    let zero_outcome = turn(&mut zero, "start", &mut zero_sink).await;
    assert_eq!(zero_outcome.status, TurnStatus::Ok);
    assert_eq!(zero_outcome.stop_reason, StopReason::Stop);
    assert_eq!(zero_sink.texts(), "zero guard clean");
    assert!(extension_events(&zero_sink).is_empty());
}

/// A guard double with a scripted failure/slowness mode.
struct BrokenGuard {
    name: &'static str,
    slow: bool,
}

impl ExtensionDispatch for BrokenGuard {
    fn name(&self) -> &str {
        self.name
    }
    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<World> {
        vec![World::HooksStreamGuard]
    }
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: self.name.to_string(),
            world: "tool",
        })
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: self.name.to_string(),
            world: "tool",
        })))
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: self.name.to_string(),
            world: "command",
        })
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: self.name.to_string(),
            world: "command",
        })
    }
    fn stream_guard_check<'a>(
        &'a self,
        _tail: &'a str,
        _window_dropped: bool,
    ) -> DispatchFuture<'a, Result<StreamGuardVerdict, DispatchError>> {
        let name = self.name;
        let slow = self.slow;
        Box::pin(async move {
            if slow {
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok(StreamGuardVerdict::Trip(StreamGuardTrip {
                    rule_id: "late".to_string(),
                    reminder: "should never fire".to_string(),
                }))
            } else {
                Err(DispatchError::Failed(format!("{name} broke")))
            }
        })
    }
}

// Verifies: gh #194 AC5 - a guard that errors or is slow never stalls or
// corrupts the stream: it is skipped after one notice and the stream completes
// with its full text.
#[tokio::test]
async fn a_failing_or_slow_guard_never_stalls_or_corrupts_the_stream() {
    let provider = || {
        FakeProvider::builder()
            .turn(|t| {
                t.text("one ")
                    .text("two ")
                    .text("three")
                    .usage(fake_usage(3, 3, 0, 0))
            })
            .build()
    };

    let mut failing = harness("live-guard-fails", provider(), ExtensionRegistry::new());
    failing.config.extensions = Arc::new(registry_with(Arc::new(BrokenGuard {
        name: "failing-guard",
        slow: false,
    })));
    let mut failing_sink = CollectingSink::default();
    let failing_outcome = turn(&mut failing, "go", &mut failing_sink).await;
    assert_eq!(failing_outcome.status, TurnStatus::Ok);
    assert_eq!(failing_outcome.stop_reason, StopReason::Stop);
    assert_eq!(failing_sink.texts(), "one two three");
    let failure_events = extension_events(&failing_sink);
    assert_eq!(
        failure_events.len(),
        1,
        "one notice for one failing guard: {failure_events:?}"
    );
    assert_eq!(failure_events[0].1, "error");

    let mut slow = harness("live-guard-slow", provider(), ExtensionRegistry::new());
    slow.config.extensions = Arc::new(registry_with(Arc::new(BrokenGuard {
        name: "slow-guard",
        slow: true,
    })));
    let mut slow_sink = CollectingSink::default();
    let slow_outcome = tokio::time::timeout(
        Duration::from_secs(2),
        turn(&mut slow, "go", &mut slow_sink),
    )
    .await
    .expect("a slow guard is bounded and never stalls the stream");
    assert_eq!(slow_outcome.status, TurnStatus::Ok);
    assert_eq!(slow_outcome.stop_reason, StopReason::Stop);
    assert_eq!(slow_sink.texts(), "one two three");
    let slow_events = extension_events(&slow_sink);
    assert_eq!(
        slow_events.len(),
        1,
        "one notice for the timed-out guard: {slow_events:?}"
    );
    assert!(slow_events[0].2.contains("timed out"), "{slow_events:?}");
    assert!(slow.config.steer.lock().expect("queue").is_empty());
}
