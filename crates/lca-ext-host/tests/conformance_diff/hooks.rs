//! The command, hook, and catalog surfaces in both delivery modes (FR-PROJ-*, FR-EXT-9, gh #45/#77).
//!
//! Gh #552 split `tests/conformance_diff.rs` (it was 1,180 lines, 20 under gate
//! 11's ceiling) at the world groups it already had, following the pattern its
//! two earlier siblings established (`args.rs`, `serve_http.rs`). The dual-mode
//! harness - `Fixture`, `both_modes`, `both_modes_keeping_wasm` - stays in the
//! barrel and is reached through `super`: it is what every row calls, and a copy
//! per file would recompile the ~6 s WASM fixture once more per row
//! (`tests/regressions/449`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::Arc;

use lca_ext_abi::World;
use lca_protocol::{CommandEffect, HookAction, ToolCall};

use super::Fixture;

/// A scripted turn feed (gh #354): the same source installed into both delivery
/// modes, so the comparison is over one answer reached two ways.
struct ScriptedTurns(Vec<Vec<lca_tools::TurnMessage>>);

impl lca_tools::TurnSource for ScriptedTurns {
    fn recent_turns(&self, max_turns: usize) -> Vec<Vec<lca_tools::TurnMessage>> {
        self.0.iter().take(max_turns).cloned().collect()
    }
}

fn turns_message(role: lca_protocol::MessageRole, text: &str) -> lca_tools::TurnMessage {
    lca_tools::TurnMessage {
        role,
        text: text.to_string(),
        ..Default::default()
    }
}
// Commands and hooks: same spec, same effects, same verdicts.
#[tokio::test]
async fn commands_and_hooks_agree_across_modes() {
    let fixture = Fixture::new("diff-hooks");
    let (wasm, native, _engine) = fixture.both_modes();

    assert_eq!(
        wasm.command_specs().expect("wasm"),
        native.command_specs().expect("native")
    );
    // Gh #123: the answer is an **ordered plan** now, and the fixture's two shapes
    // that only the plan can express are here - `chain` (two effects, in order) and
    // `deploy` (a confirm gate and the message behind it) - so the boundary is
    // proven in both delivery modes for the plan as well as for one effect.
    for argument in [
        "submit",
        "insert:hello",
        "chain",
        "deploy",
        "turns",
        "",
        "unknown",
    ] {
        assert_eq!(
            wasm.invoke_command("probe", argument).expect("wasm"),
            native.invoke_command("probe", argument).expect("native"),
            "command plan divergence for {argument:?}"
        );
    }
    // The ordered plan's *shape*, not only its equality between modes: a fixture
    // that lost the second effect on both sides would pass the loop above.
    let chain = native.invoke_command("probe", "chain").expect("native");
    assert_eq!(chain.len(), 2, "`chain` is two effects: {chain:?}");
    let deploy = native.invoke_command("probe", "deploy").expect("native");
    assert!(
        matches!(deploy.as_slice(), [_, CommandEffect::Confirm(question), _] if question.contains("deploy to production")),
        "`deploy` confirms before it sends: {deploy:?}"
    );
    // Gh #123: the answer is an ordered plan, so the shape is compared as a list
    // (the pair above already proved the two delivery modes agree).
    assert_eq!(
        wasm.invoke_command("probe", "submit").expect("effect"),
        vec![CommandEffect::SubmitPrompt(
            "conformance submitted".to_string()
        )]
    );
    // Gh #171 slice 6: the optional `command-argv` export agrees across modes
    // too, including boundaries the joined string would lose.
    let argv = vec![
        "argv".to_string(),
        "hello world".to_string(),
        String::new(),
        "tail".to_string(),
    ];
    let wasm_argv = wasm
        .invoke_command_argv("probe", "argv hello world  tail", &argv)
        .expect("wasm argv");
    let native_argv = native
        .invoke_command_argv("probe", "argv hello world  tail", &argv)
        .expect("native argv");
    assert_eq!(wasm_argv, native_argv, "argv command plan divergence");
    assert_eq!(
        native_argv,
        vec![CommandEffect::ShowWidget(
            "argc=4\n[0]=argv\n[1]=hello world\n[2]=\n[3]=tail".to_string()
        )]
    );

    for tool in ["read", "probe-deny-tool", "shell"] {
        let call = ToolCall {
            call_id: "c9".to_string(),
            name: tool.to_string(),
            arguments: "{}".to_string(),
            parent_call_id: None,
        };
        let wasm_action = wasm.on_pre_tool_use(&call).await.expect("wasm");
        let native_action = native.on_pre_tool_use(&call).await.expect("native");
        assert_eq!(wasm_action, native_action, "hook divergence for {tool}");
    }
    // Gh #354: the session-turn feed agrees across the boundary. Both handles get
    // the *same* scripted source installed through the same type-free carrier
    // (the WASM handle's import and the native handle's engine each downcast it),
    // and the fixture renders what each saw. A source that only one side received,
    // a cap applied on one side, or a reasoning block leaking into the text on one
    // side all show up here as a divergence.
    let scripted: Arc<dyn lca_tools::TurnSource> = Arc::new(ScriptedTurns(vec![
        vec![turns_message(
            lca_protocol::MessageRole::User,
            "question one",
        )],
        vec![
            turns_message(lca_protocol::MessageRole::Assistant, "answer one"),
            turns_message(lca_protocol::MessageRole::Tool, "result one"),
        ],
        vec![turns_message(
            lca_protocol::MessageRole::User,
            "question two",
        )],
    ]));
    let carrier: Arc<dyn std::any::Any + Send + Sync> = Arc::new(lca_tools::SharedTurns(scripted));
    wasm.set_turn_source(&carrier);
    native.set_turn_source(&carrier);
    let from_wasm = wasm.invoke_command("probe", "turns").expect("wasm");
    let from_native = native.invoke_command("probe", "turns").expect("native");
    assert_eq!(from_wasm, from_native, "turn feed divergence");
    // And the shape, not only the equality: a feed that arrived empty on both
    // sides would pass the comparison above.
    let CommandEffect::ShowWidget(report) = &from_native[0] else {
        panic!("`turns` answers with one notice: {from_native:?}");
    };
    assert_eq!(
        report, "turns: user=question one;assistant=answer one;tool=result one;user=question two",
        "the feed keeps order, roles and text"
    );

    let denied = wasm
        .on_pre_tool_use(&ToolCall {
            call_id: "c9".to_string(),
            name: "probe-deny-tool".to_string(),
            arguments: "{}".to_string(),
            parent_call_id: None,
        })
        .await
        .expect("hook");
    assert_eq!(
        denied,
        HookAction::Deny("conformance policy denied this tool".to_string())
    );

    // Observing hooks return Ok on both sides.
    let observation = lca_protocol::PostToolObservation {
        call: ToolCall {
            call_id: "c1".to_string(),
            name: "read".to_string(),
            arguments: "{}".to_string(),
            parent_call_id: None,
        },
        result: lca_protocol::ToolResult::ok("c1", "fine"),
    };
    wasm.on_post_tool_use(&observation).await.expect("wasm");
    native.on_post_tool_use(&observation).await.expect("native");
    // Gh #198: the pre-turn hook answers the turn's effort override; empty is
    // the observer's answer, and both modes agree on it.
    assert_eq!(
        wasm.on_pre_turn("probe").await.expect("wasm"),
        native.on_pre_turn("probe").await.expect("native"),
        "the pre-turn override agrees across modes"
    );
    wasm.on_post_turn_end(lca_protocol::TurnStatus::Ok)
        .await
        .expect("wasm");
    native
        .on_post_turn_end(lca_protocol::TurnStatus::Ok)
        .await
        .expect("native");
    wasm.on_session_close().await.expect("wasm");
    native.on_session_close().await.expect("native");

    assert!(wasm.worlds().contains(&World::Hooks));
}

// Verifies: gh #45 - every new hook point answers identically in both
// modes: marker-gated replace/mutate/compose plus inert defaults.
#[tokio::test]
async fn the_new_hooks_agree_across_modes() {
    let fixture = Fixture::new("hooks-new");
    let (wasm, native, _engine) = fixture.both_modes();

    // message_end replaces the marked token, observes the rest.
    for text in [
        "the token is conformance-secret, handle with care",
        "nothing to redact here",
    ] {
        assert_eq!(
            wasm.on_message_end("assistant", text).await.expect("wasm"),
            native
                .on_message_end("assistant", text)
                .await
                .expect("native"),
            "message_end agrees on {text:?}"
        );
    }
    assert_eq!(
        wasm.on_message_end(
            "assistant",
            "the token is conformance-secret, handle with care"
        )
        .await
        .expect("wasm"),
        Some("the token is conformance-redacted, handle with care".to_string())
    );

    // tool_call mutates the marked args, blocks the marked call.
    let plain = ToolCall {
        call_id: "c1".to_string(),
        name: "conformance".to_string(),
        arguments: r#"{"mode":"ok"}"#.to_string(),
        parent_call_id: None,
    };
    assert_eq!(
        wasm.on_tool_call(&plain).await.expect("wasm"),
        native.on_tool_call(&plain).await.expect("native"),
    );
    let mutate = ToolCall {
        arguments: r#"{"mode":"ok","tag":"tag-mutate"}"#.to_string(),
        ..plain.clone()
    };
    let wasm_patch = wasm.on_tool_call(&mutate).await.expect("wasm patch");
    assert_eq!(
        wasm_patch,
        native.on_tool_call(&mutate).await.expect("native patch"),
    );
    assert!(
        wasm_patch
            .arguments
            .expect("mutated")
            .contains("tag-mutated")
    );
    assert!(wasm_patch.block.is_none());
    let block = ToolCall {
        arguments: r#"{"tag":"tag-block"}"#.to_string(),
        ..plain.clone()
    };
    let wasm_block = wasm.on_tool_call(&block).await.expect("wasm block");
    assert_eq!(
        wasm_block,
        native.on_tool_call(&block).await.expect("native block")
    );
    assert_eq!(
        wasm_block.block.as_deref(),
        Some("conformance blocked this call")
    );

    // tool_result composes the marked content, observes the rest.
    let result = lca_protocol::ToolResult::ok("c1", "the token is conformance-secret!");
    let wasm_composed = wasm.on_tool_result(&plain, &result).await.expect("wasm");
    assert_eq!(
        wasm_composed,
        native
            .on_tool_result(&plain, &result)
            .await
            .expect("native"),
    );
    assert_eq!(
        wasm_composed.content.as_deref(),
        Some("the token is conformance-redacted!")
    );

    // Gh #149: the tool-status vocabulary crosses the *host -> guest* direction
    // too, one case at a time. `hooks-tool-result` is the only world whose
    // handler can report what it received (a tool-result patch's content), so
    // this is where the host's `ToolResultStatus -> ToolStatus` mapping is
    // observed rather than merely compiled: a mapping that sent `denied` as
    // `error` is a wrong echo, and one that only one mode got right is a
    // divergence.
    for (status, name) in [
        (lca_protocol::ToolResultStatus::Ok, "ok"),
        (lca_protocol::ToolResultStatus::Error, "error"),
        (lca_protocol::ToolResultStatus::Denied, "denied"),
        (lca_protocol::ToolResultStatus::Timeout, "timeout"),
    ] {
        let mut result = lca_protocol::ToolResult::ok("c-status", "");
        result.status = status;
        let echo_call = ToolCall {
            name: "conformance-status-echo".to_string(),
            ..plain.clone()
        };
        let wasm_echo = wasm
            .on_tool_result(&echo_call, &result)
            .await
            .expect("wasm echo");
        let native_echo = native
            .on_tool_result(&echo_call, &result)
            .await
            .expect("native echo");
        assert_eq!(wasm_echo, native_echo, "status echo diverges for {name}");
        assert_eq!(
            wasm_echo.content.as_deref(),
            Some(format!("status-echo: {name}").as_str()),
            "the guest saw the {name} case"
        );
    }

    // Gh #149: the turn's status crosses the *host -> guest* direction as a
    // two-case enum, and the settle hook is the world that can report what it
    // received (its decision's `append`). The marker round count turns the echo
    // on, so the ordinary turn below stays inert.
    for (status, name) in [
        (lca_protocol::TurnStatus::Ok, "ok"),
        (lca_protocol::TurnStatus::Error, "error"),
    ] {
        let wasm_echo = wasm
            .on_turn_end(149, 0, status)
            .await
            .expect("wasm settle echo");
        let native_echo = native
            .on_turn_end(149, 0, status)
            .await
            .expect("native settle echo");
        assert_eq!(wasm_echo, native_echo, "settle echo diverges for {name}");
        assert_eq!(
            wasm_echo.append.as_deref(),
            Some(format!("settle-echo: {name}").as_str()),
            "the guest saw the {name} turn status"
        );
    }

    // Settle, compact-allow, and stream-observe are inert by default.
    for (wasm_d, native_d) in [
        (
            wasm.on_turn_end(2, 1, lca_protocol::TurnStatus::Ok)
                .await
                .expect("wasm"),
            native
                .on_turn_end(2, 1, lca_protocol::TurnStatus::Ok)
                .await
                .expect("native"),
        ),
        (
            wasm.on_agent_before_settle(2, 1, lca_protocol::TurnStatus::Ok)
                .await
                .expect("wasm"),
            native
                .on_agent_before_settle(2, 1, lca_protocol::TurnStatus::Ok)
                .await
                .expect("native"),
        ),
    ] {
        assert_eq!(wasm_d, native_d);
        assert_eq!(wasm_d, lca_protocol::SettleDecision::default());
    }
    assert_eq!(
        wasm.on_session_before_compact("threshold")
            .await
            .expect("wasm"),
        native
            .on_session_before_compact("threshold")
            .await
            .expect("native"),
    );
    wasm.on_session_compact_failed("threshold", Some("boom"))
        .await
        .expect("wasm failed-hook");
    native
        .on_session_compact_failed("threshold", Some("boom"))
        .await
        .expect("native failed-hook");
    wasm.on_stream_event("p", "m", "text-delta", "hi")
        .await
        .expect("wasm stream");
    native
        .on_stream_event("p", "m", "text-delta", "hi")
        .await
        .expect("native stream");

    // Gh #194: the live stream-guard verdict agrees across modes for a clean
    // tail and for the marker tail that trips.
    for tail in ["clean prose", "the conformance-stream-trip marker"] {
        assert_eq!(
            wasm.stream_guard_check(tail, false).await.expect("wasm"),
            native
                .stream_guard_check(tail, false)
                .await
                .expect("native"),
            "stream-guard verdict diverges for {tail:?}"
        );
    }
    assert_eq!(
        wasm.stream_guard_check("the conformance-stream-trip marker", false)
            .await
            .expect("wasm"),
        lca_protocol::StreamGuardVerdict::Trip(lca_protocol::StreamGuardTrip {
            rule_id: "conformance-rule".to_string(),
            reminder: "conformance course correction".to_string(),
        })
    );

    // Cache votes decline the marked model; trust votes decide the
    // marked paths and fall through everywhere else.
    for model in ["m", "model-no-warm"] {
        assert_eq!(
            wasm.on_cache_warming_decision("p", model)
                .await
                .expect("wasm"),
            native
                .on_cache_warming_decision("p", model)
                .await
                .expect("native"),
            "cache agrees on {model}"
        );
    }
    assert!(
        !(wasm
            .on_cache_warming_decision("p", "model-no-warm")
            .await
            .expect("wasm"))
    );
    for cwd in ["/tmp/work", "/tmp/trust-yes", "/tmp/trust-no"] {
        assert_eq!(
            wasm.on_project_trust(cwd).await.expect("wasm"),
            native.on_project_trust(cwd).await.expect("native"),
            "trust agrees on {cwd}"
        );
    }
    assert_eq!(
        wasm.on_project_trust("/tmp/trust-yes").await.expect("wasm"),
        (lca_protocol::TrustVote::Yes, true)
    );
}
