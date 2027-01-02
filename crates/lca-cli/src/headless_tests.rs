//! `HeadlessSink`'s own test rows: the JSONL shape per event kind, the
//! plain-text path, and the drift guard that reads `docs/headless.md`'s event
//! table and fails when a documented kind has no producer.
//!
//! Split from `headless.rs` for the workspace's 1,200-line ceiling (gate 11)
//! when gh #264 added the `extension-event` rows; behaviour unchanged.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use crate::headless::*;
use lca_protocol::{StopReason, TurnEvent, TurnOutcome, TurnStatus, Usage};

/// A sink over a buffer, so an assertion can read the emitted JSONL.
///
/// Reuses the buffer writer `sink_tests` already carries rather than
/// duplicating it.
fn buffered(json: bool) -> (HeadlessSink, std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
    let buffer = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink =
        HeadlessSink::with_writer(json, false, Box::new(sink_tests::VecWriter(buffer.clone())));
    (sink, buffer)
}

/// The lines a sink emitted, parsed.
fn lines(buffer: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> Vec<serde_json::Value> {
    let bytes = buffer
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    String::from_utf8(bytes)
        .expect("utf-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("each line is JSON"))
        .collect()
}

/// An extension lifecycle event, the shape `lca-core` and `lca-cli` emit.
fn extension_event() -> TurnEvent {
    TurnEvent::ExtensionEvent {
        extension: "conformance".to_string(),
        event: "disabled".to_string(),
        detail: "tapd at call 3".to_string(),
    }
}

// A tool-using turn emits one assistant message before the tool and one
// after; plain headless glued them into one run-on line.
#[test]
fn plain_headless_separates_multiple_assistant_messages() {
    let mut sink = HeadlessSink::new(false, false);
    sink.on_event(TurnEvent::AssistantText("I'll read the file.".into()));
    sink.on_event(TurnEvent::AssistantText("The answer is 42.".into()));
    assert_eq!(sink.plain, "I'll read the file.\n\nThe answer is 42.");
}

// Verifies: gh #264 acceptance 1/2 - `--mode json` emits the documented
// `extension-event` row, with exactly the fields `docs/headless.md`'s
// table names (`extension`, `event`, `detail`).
#[test]
fn json_mode_emits_a_documented_extension_event() {
    let (mut sink, buffer) = buffered(true);
    sink.on_event(extension_event());
    let rows = lines(&buffer);
    assert_eq!(rows.len(), 1, "one event, one row: {rows:?}");
    assert_eq!(
        rows[0],
        serde_json::json!({
            "type": "extension-event",
            "extension": "conformance",
            "event": "disabled",
            "detail": "tapd at call 3",
        }),
        "the documented shape, field for field"
    );
}

// Verifies: gh #264 - the text path stays silent. An extension event is a
// JSON-mode record; printing it would put host diagnostics in the middle
// of the answer a script reads from stdout.
#[test]
fn plain_mode_emits_no_extension_event() {
    let (mut sink, buffer) = buffered(false);
    sink.on_event(extension_event());
    assert!(
        buffer
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty(),
        "text mode writes the event nowhere"
    );
}

// Verifies: gh #264 - arrival order is preserved and nothing coalesces:
// two events are two rows, in the order the engine emitted them.
#[test]
fn extension_events_keep_arrival_order_and_do_not_coalesce() {
    let (mut sink, buffer) = buffered(true);
    for (extension, event) in [("a", "load"), ("b", "disabled")] {
        sink.on_event(TurnEvent::ExtensionEvent {
            extension: extension.to_string(),
            event: event.to_string(),
            detail: String::new(),
        });
    }
    let rows = lines(&buffer);
    let named: Vec<(&str, &str)> = rows
        .iter()
        .map(|row| {
            (
                row["extension"].as_str().expect("extension"),
                row["event"].as_str().expect("event"),
            )
        })
        .collect();
    assert_eq!(named, vec![("a", "load"), ("b", "disabled")]);
}

// Verifies: gh #264 - the vocabulary-drift guard. Every `type` value
// `docs/headless.md`'s event table documents has a producer in this file,
// so a future refactor of `on_event` cannot silently drop a documented
// kind the way #264's `_ => {}` dropped `extension-event`.
//
// The table is read from the doc itself rather than restated here: a row
// added to the docs and forgotten in the sink fails this test, which is
// the drift the guard exists for.
#[test]
fn every_documented_event_type_has_a_producer() {
    // Kinds documented but deliberately produced outside `on_event`:
    // `session-start` opens the stream before any turn. `queue-queued` used
    // to be listed here as a known gap (gh #264 recorded it, gh #426 fixed
    // it): the accept is now emitted by `HeadlessSink::emit_queue_queued`,
    // the same sink that emits the `queue-flushed` drain. An entry in this
    // list is a decision, an omission is a bug - so the list is now the one
    // kind that genuinely has no turn event behind it.
    const PRODUCED_ELSEWHERE: &[&str] = &["session-start"];

    let doc = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/headless.md"),
    )
    .expect("docs/headless.md is readable");
    // Gh #689: the mapping moved below `lca-cli`; the guard follows it.
    let source = include_str!("../../lca-protocol/src/envelope.rs");

    // The event table is one section: `## The event stream` up to the
    // `### Pi-shape mapping` sub-table, whose left column is pi's names.
    // Scoping to it is what keeps this row about `type` values.
    let section = doc
        .split("## The event stream")
        .nth(1)
        .expect("the event-stream section exists")
        .split("### Pi-shape mapping")
        .next()
        .expect("the section ends at the mapping table");

    let mut missing = Vec::new();
    let mut documented = 0;
    for line in section.lines() {
        let Some(rest) = line.strip_prefix("| `") else {
            continue;
        };
        let Some((kind, _)) = rest.split_once('`') else {
            continue;
        };
        // The header row is `| \`type\` | Fields | Meaning |`.
        if kind == "type" {
            continue;
        }
        documented += 1;
        if PRODUCED_ELSEWHERE.contains(&kind) {
            continue;
        }
        if !source.contains(&format!("\"type\": \"{kind}\"")) {
            missing.push(kind.to_string());
        }
    }
    assert!(
        documented >= 18,
        "the doc table was parsed ({documented} rows); a parse break must not silently pass"
    );
    assert!(
        missing.is_empty(),
        "documented event types with no producer in `on_event`: {missing:?}"
    );
}

// Verifies: gh #626 item 2 - the error class belongs to the turn that produced
// it. A non-fatal error from the first prompt stays with that turn; the second
// prompt's exit code comes from the second prompt's own outcome, so an internal
// failure is internal and a fatal class is that class.
//
// Before the fix the sink kept one `last_error_class` for the whole run; a
// first-prompt "transport" could be read as the second prompt's verdict.
#[test]
fn the_second_prompt_of_a_headless_run_reports_its_own_error_class() {
    fn outcome(status: TurnStatus, stop: StopReason, class: Option<&str>) -> TurnOutcome {
        TurnOutcome {
            status,
            stop_reason: stop,
            usage: Usage::default(),
            error: class.map(|class| format!("{class} failure")),
            error_class: class.map(str::to_string),
        }
    }

    // Turn 1: a non-fatal error event, then a clean end. The sink sees the
    // class, but it is the turn's, not the run's.
    let mut sink = HeadlessSink::new(true, false);
    sink.on_event(TurnEvent::Error {
        message: "a non-fatal note".to_string(),
        class: "transport".to_string(),
        retryable: true,
    });
    let first = outcome(TurnStatus::Ok, StopReason::Stop, None);
    assert_eq!(exit_code(&first, false), crate::exit::OK);

    // Turn 2: an internal failure that emitted no error event of its own. The
    // old latch would report turn 1's "transport" here (a provider error).
    let second = outcome(TurnStatus::Error, StopReason::Error, Some("internal"));
    assert_eq!(
        exit_code(&second, false),
        crate::exit::INTERNAL,
        "the first prompt's class must not decide the second prompt's code"
    );

    // The inverse: a fatal class on the second turn is reported as that class.
    let third = outcome(TurnStatus::Error, StopReason::Error, Some("auth"));
    assert_eq!(exit_code(&third, false), crate::exit::PROVIDER);
}

// Verifies: gh #690 - `lca_sdk::setup::agent_config` fills every
// config-derived field exactly as headless `wire` does for the same config and
// model list, so the terminal and web agents cannot drift.
#[test]
fn the_sdk_and_headless_agent_configs_agree() {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
    use lca_protocol::{CommandSpec, DispatchError, IMAGE_VISION_EXTRA, ModelInfo, ToolCall};

    struct StubProvider;

    impl ExtensionDispatch for StubProvider {
        fn name(&self) -> &str {
            "stub"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::Provider]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Ok(Vec::new())
        }

        fn execute_tool<'a>(
            &'a self,
            _call: &'a ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "stub".to_string(),
                world: "tool",
            })))
        }

        fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
            Ok(Vec::new())
        }

        fn provider_models(
            &self,
            _settings: &[(String, String)],
        ) -> Result<Vec<ModelInfo>, DispatchError> {
            Ok(vec![ModelInfo {
                id: "model-a".to_string(),
                name: "Model A".to_string(),
                context_window: 1_000_000,
                max_tokens: 8_192,
                extras: BTreeMap::from([(IMAGE_VISION_EXTRA.to_string(), "true".to_string())]),
            }])
        }

        fn stream_completion<'a>(
            &'a self,
            _request: lca_protocol::CompletionRequest,
            _sink: &'a dyn lca_protocol::EventSink,
        ) -> DispatchFuture<'a, Result<(), DispatchError>> {
            Box::pin(std::future::ready(Ok(())))
        }
    }

    let mut flags = BTreeMap::new();
    for (key, value) in [
        ("provider", "stub"),
        ("model", "model-a"),
        ("compaction.threshold", "0.7"),
        ("compaction.reserve_tokens", "1000"),
        ("compaction.keep_recent_tokens", "500"),
        ("provider.retry_limit", "4"),
        ("provider.retry_base_delay_ms", "10"),
        ("provider.retry_max_delay_ms", "99"),
        ("tool.max_iterations", "6"),
        ("queue.steering_mode", "one-at-a-time"),
        ("thinking", "high"),
        ("skills.inject_matched", "true"),
        ("tool.edit_requires_read", "true"),
        ("images.auto_resize", "false"),
    ] {
        flags.insert(key.to_string(), value.to_string());
    }
    let config = lca_config::Config::load(&lca_config::LoadInput {
        flags,
        ..Default::default()
    })
    .expect("config loads");

    let root = lca_testkit::scratch_path("headless-sdk-config-agree");
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    let temp = root.join("temp");
    std::fs::create_dir_all(&project).expect("mkdir project");
    std::fs::create_dir_all(&temp).expect("mkdir temp");
    let store = lca_session::SessionStore::new(root.join("data"));
    let session = store.new_pending(&project, "t");
    let grants = Arc::new(std::sync::Mutex::new(
        lca_permissions::GrantStore::open(&root.join("grants.json")).expect("grants"),
    ));
    let mut registry = lca_core::ExtensionRegistry::new();
    registry.register(Arc::new(StubProvider));
    let shared_prompt = lca_permissions::SharedPrompt::default();
    let (wire_config, provider) = wire(
        &project,
        &config,
        None,
        None,
        &grants,
        &shared_prompt,
        &session,
        "stub",
        &crate::CliFlags::default(),
        registry,
        &temp,
        lca_tools::DelegatePolicy::default(),
        &BTreeMap::new(),
    )
    .expect("headless wire succeeds");
    let sdk_config =
        lca_sdk::setup::agent_config(&config, &provider.list_models(), &wire_config.model);

    assert_eq!(sdk_config.image_policy, wire_config.image_policy);
    assert_eq!(sdk_config.retry_limit, wire_config.retry_limit);
    assert_eq!(sdk_config.retry_base_delay, wire_config.retry_base_delay);
    assert_eq!(sdk_config.retry_max_delay, wire_config.retry_max_delay);
    assert_eq!(sdk_config.max_iterations, wire_config.max_iterations);
    assert_eq!(sdk_config.steering_mode, wire_config.steering_mode);
    assert_eq!(
        sdk_config.compaction_threshold,
        wire_config.compaction_threshold
    );
    assert_eq!(
        sdk_config.compaction_enabled,
        wire_config.compaction_enabled
    );
    assert_eq!(
        sdk_config.compaction_reserve_tokens,
        wire_config.compaction_reserve_tokens
    );
    assert_eq!(
        sdk_config.compaction_keep_recent_tokens,
        wire_config.compaction_keep_recent_tokens
    );
    assert_eq!(
        sdk_config.model_context_window,
        wire_config.model_context_window
    );
    assert_eq!(
        sdk_config.skills_inject_matched,
        wire_config.skills_inject_matched
    );
    assert_eq!(
        sdk_config.edit_requires_read,
        wire_config.edit_requires_read
    );
    assert_eq!(
        sdk_config.auto_resize_images,
        wire_config.auto_resize_images
    );
    assert_eq!(sdk_config.reasoning_effort, wire_config.reasoning_effort);
    assert_eq!(sdk_config.thinking_budget, wire_config.thinking_budget);
    let _ = std::fs::remove_dir_all(&root);
}
