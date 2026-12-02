//! The conformance script in both delivery modes (FR-PROV-2/7/8, NFR-25): model
//! listing, the typed stream's event mapping, the orphan-delta error, and the
//! closed-receiver case.
//!
//! Gh #552 split `tests/provider.rs` at its own subjects; the `Fixture` is defined
//! once, in `support.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_abi::{DeliveryMode, ExtensionDispatch, World};
use lca_protocol::StreamEvent;
use lca_provider::ToolCallAccumulator;

use super::support::{CloseAfter, Fixture, collect, collect_request, request};

// Verifies: FR-PROV-2 — both modes list the same models, and they are
// the shared script's models (NFR-25 identity for model listing).
#[tokio::test]
async fn model_listing_is_identical_across_modes() {
    let fixture = Fixture::new("models");
    let (wasm, native) = fixture.both_modes();

    assert_eq!(wasm.worlds(), native.worlds());
    assert!(wasm.worlds().contains(&World::Provider));
    assert_eq!(wasm.delivery(), DeliveryMode::Wasm);
    assert_eq!(native.delivery(), DeliveryMode::Native);

    let wasm_models = wasm.provider_models(&[]).expect("wasm models");
    let native_models = native.provider_models(&[]).expect("native models");
    assert_eq!(wasm_models, native_models);
    assert_eq!(wasm_models, conformance::provider_models_default());

    // ADR-0035: the settings `login-submit` hands back are the source of
    // truth in BOTH modes - the discovered list shows up in each, and the
    // two agree.
    let discovered = [("models".to_string(), "found-a,found-b".to_string())];
    let wasm_discovered = wasm
        .provider_models(&discovered)
        .expect("wasm discovered")
        .into_iter()
        .map(|model| model.id)
        .collect::<Vec<_>>();
    let native_discovered = native
        .provider_models(&discovered)
        .expect("native discovered")
        .into_iter()
        .map(|model| model.id)
        .collect::<Vec<_>>();
    assert_eq!(wasm_discovered, native_discovered, "the two modes agree");
    assert_eq!(wasm_discovered, vec!["found-a", "found-b"]);
    assert_eq!(wasm_models.len(), 6);
    assert_eq!(wasm_models[0].id, "conformance-a");
    assert_eq!(wasm_models[1].context_window, 8192);
}

// Verifies: gh #316 - WASM `list_models` preserves `extras`, so the WASM
// path advertises the same vision/thinking/cache metadata the native path
// does. The pre-existing row above compares the two modes, but the fixture's
// models carried *empty* extras on both sides, so it agreed vacuously and
// could not see the guest's hardcoded `Vec::new()`.
#[tokio::test]
async fn model_extras_survive_the_wasm_round_trip() {
    let fixture = Fixture::new("model-extras");
    let (wasm, native) = fixture.both_modes();

    let wasm_models = wasm.provider_models(&[]).expect("wasm models");
    let native_models = native.provider_models(&[]).expect("native models");

    // The fixture must be exercising the field, or this row would repeat
    // the blind spot it exists to close.
    assert!(
        native_models.iter().any(|model| !model.extras.is_empty()),
        "the conformance fixture must publish models carrying extras"
    );
    assert_eq!(
        wasm_models, native_models,
        "NFR-25: the two modes must produce the same model metadata"
    );

    // And the specific metadata gh #316 reports as lost, named.
    let first = &wasm_models[0];
    assert_eq!(
        first.extras.get("vision").map(String::as_str),
        Some("true"),
        "the WASM path sees the vision flag"
    );
    assert_eq!(
        first.extras.get("thinking").map(String::as_str),
        Some("true"),
        "the WASM path sees the thinking flag"
    );
    assert_eq!(
        first.extras.get("prompt_cache").map(String::as_str),
        Some("short=300,long=3600"),
        "the WASM path sees the prompt-cache lifetimes"
    );
    // A model whose metadata differs keeps its own answer (no cross-talk).
    assert_eq!(
        wasm_models[1].extras.get("vision").map(String::as_str),
        Some("false")
    );
}

// Verifies: gh #314 - the two capability delegations `GuestCap` omitted.
// `resource_read` failed to the trait's `NotFound` default, so a WASM
// provider could not read its own `resources/` bag (presets, curated model
// lists); `net_response_headers` returned an empty list, so `retry-after`
// was invisible and a server-directed backoff never happened. Both ride the
// fixture's `usage` extras (`capability_probe`) so the two delivery modes
// are compared on one string.
#[tokio::test]
async fn the_provider_capability_delegations_cross_in_both_modes() {
    let fixture = Fixture::new("cap-delegations");
    let (wasm, native) = fixture.both_modes();

    let report = |usage: lca_protocol::Usage| {
        usage
            .extras
            .get("capability_probe")
            .cloned()
            .expect("the fixture's usage carries the probe report")
    };
    let wasm_report = report(
        wasm.identity_usage()
            .await
            .expect("wasm usage")
            .expect("wasm outcome"),
    );
    let native_report = report(
        native
            .identity_usage()
            .await
            .expect("native usage")
            .expect("native outcome"),
    );

    // The resource half is byte-identical across modes - that is the
    // gh #314 fix for `resource_read`. The header half differs only in how
    // an unissued handle is *named* (see below), so compare the halves.
    let resource_half = |report: &str| report.split(';').next().unwrap_or_default().to_string();
    assert_eq!(
        resource_half(&wasm_report),
        resource_half(&native_report),
        "NFR-25: the two modes read their resource bag identically"
    );
    assert!(
        wasm_report.contains(conformance::PROBE_RESOURCE_BODY),
        "the WASM guest read its own resource bag: {wasm_report}"
    );
    assert!(
        !wasm_report.contains("<resource failed"),
        "no resource failure in either mode: {wasm_report}"
    );
    // The delegation, not a default: an unissued handle must reach the host
    // and come back as a *failure*, because the trait default this fix
    // replaced answered `Ok(vec![])` - an empty header list, which is exactly
    // how the omission stayed invisible (a caller reads it as "this response
    // has no headers").
    //
    // The two modes spell the failure differently and that is not fixable
    // here: native says `not-found`, the WIT `net::error` variant has no
    // not-found case, so the host folds it into `invalid`. Recorded as an
    // ABI observation in this cycle's report rather than papered over - the
    // property that matters is that neither mode answers `Ok([])`.
    assert!(
        wasm_report.contains("headers=failed(unknown handle 0)"),
        "the header call reached the host with a real failure: {wasm_report}"
    );
    // The receipt, printed so a live run shows the values rather than only a
    // green tick (zero-spend: the conformance matrix IS the evidence - a real
    // subscription drive needs operator keys).
    println!("capability probe (wasm)   = {wasm_report}");
    println!("capability probe (native) = {native_report}");

    assert!(
        !wasm_report.contains("answered []"),
        "an empty header list would be the pre-fix default: {wasm_report}"
    );
}

// Verifies: ADR-0004's typed stream, NFR-25's exact-equality promise for
// every scripted event kind, FR-PROV-7's start-before-delta shape, and
// NFR-21 - the committed component's scripted output is a golden fixture, so
// a pinned-runtime upgrade that changes extension behavior fails here even
// inside one ABI version (the Wasmtime version is pinned in Cargo.lock).
#[tokio::test]
async fn streamed_events_match_the_script_and_each_other() {
    let fixture = Fixture::new("stream");
    let (wasm, native) = fixture.both_modes();

    for model in [
        "",
        "conformance-defaults",
        "conformance-tool",
        "conformance-vendor",
        "conformance-error",
        "conformance-truncated",
    ] {
        let wasm_events = collect(wasm.as_ref(), model).await.expect("wasm stream");
        let native_events = collect(native.as_ref(), model)
            .await
            .expect("native stream");
        assert_eq!(
            wasm_events, native_events,
            "dual-mode divergence for model {model:?}"
        );
        assert_eq!(
            wasm_events,
            conformance::scripted_events(model),
            "host mapping lost fidelity for model {model:?}"
        );
    }

    // FR-PROV-7: the start event precedes every argument delta.
    let events = collect(wasm.as_ref(), "conformance-tool")
        .await
        .expect("tool stream");
    let mut saw_start = false;
    for event in &events {
        match event {
            StreamEvent::ToolCallStart { .. } => saw_start = true,
            StreamEvent::ToolCallArgDelta { .. } => assert!(saw_start, "delta before start"),
            _ => {}
        }
    }
    assert!(saw_start, "the tool script opened a call");
}

// Verifies: FR-PROV-8 — an argument delta with no open start is
// discarded by the host's accumulator and recorded as a protocol error.
#[tokio::test]
async fn orphan_deltas_become_protocol_errors() {
    let fixture = Fixture::new("orphan");
    let (wasm, _native) = fixture.both_modes();

    let events = collect(wasm.as_ref(), "conformance-orphan-delta")
        .await
        .expect("orphan stream");
    let mut accumulator = ToolCallAccumulator::default();
    for event in events {
        accumulator.handle(event);
    }
    let done = accumulator.finish();
    let (calls, errors) = (done.calls, done.errors);
    assert!(calls.is_empty(), "the orphan call never materializes");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        matches!(
            errors[0],
            lca_provider::ProtocolError::DeltaWithoutStart { ref call_id } if call_id == "ghost"
        ),
        "{errors:?}"
    );
}

// Verifies: FR-CONC-3 — closing the receiver ends the stream without
// disabling the extension (cancellation is not a defect by the
// extension, FR-EXT-3 does not fire).
#[tokio::test]
async fn a_closed_receiver_ends_the_stream_and_keeps_the_extension() {
    let fixture = Fixture::new("cancel");

    let wasm = fixture.wasm_mode();
    let sink = CloseAfter {
        events: Arc::new(Mutex::new(Vec::new())),
        budget: std::sync::atomic::AtomicUsize::new(1),
    };
    let _ = wasm
        .stream_completion(request("conformance-defaults"), &sink)
        .await;
    assert!(
        wasm.is_enabled(),
        "a receiver that walked away must not disable the extension"
    );

    let native = conformance::NativeConformance::new(fixture.capabilities());
    let sink = CloseAfter {
        events: Arc::new(Mutex::new(Vec::new())),
        budget: std::sync::atomic::AtomicUsize::new(1),
    };
    let _ = native
        .stream_completion(request("conformance-defaults"), &sink)
        .await;
}

// Verifies: gh #581 - **the truncation crosses the boundary as a typed event, in
// both delivery modes.** This is the row the stringly-typed shim never had: before
// the 0.7 case, a guest re-encoded the cut as `vendor-event("truncated", "")` and the
// only guard was a shared constant on each side, so the two halves could disagree
// without any row noticing (a typo in either spelling was a compile-time no-op).
//
// The native twin is the control: it has no boundary to cross, so it reports the
// script verbatim - and the WASM side must now arrive at exactly the same events,
// with the typed case, not a vendor event the host rescued.
#[tokio::test]
async fn a_truncated_stream_is_typed_in_both_modes() {
    let fixture = Fixture::new("truncated-typed");
    let (wasm, native) = fixture.both_modes();

    let wasm_events = collect(wasm.as_ref(), "conformance-truncated")
        .await
        .expect("wasm stream");
    let native_events = collect(native.as_ref(), "conformance-truncated")
        .await
        .expect("native stream");

    for (label, events) in [("wasm", &wasm_events), ("native", &native_events)] {
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, StreamEvent::Truncated))
                .count(),
            1,
            "{label}: the cut is reported exactly once"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                StreamEvent::VendorEvent { kind, .. } if kind == lca_protocol::TRUNCATED_KIND
            )),
            "{label}: the typed case is not a vendor event any more: {events:?}"
        );
    }
    assert_eq!(
        wasm_events, native_events,
        "NFR-25: the two modes agree event for event"
    );
    assert_eq!(
        wasm_events[1],
        StreamEvent::Truncated,
        "the cut keeps its place in the stream, between the text and the usage"
    );
    assert!(
        matches!(wasm_events.last(), Some(StreamEvent::Usage { .. })),
        "the partial answer still reports the tokens it spent: {wasm_events:?}"
    );
}

// Verifies: gh #581 - **the compatibility read still works.** A guest built against
// `@0.7.0` before the typed case (or a third-party one copying the old shape) emits
// `vendor-event("truncated", "")`, and the host must still deliver the typed fact:
// dropping that read would turn its truncated answer into a complete one silently,
// which is exactly the defect gh #390 fixed. WASM-only on purpose - the native twin
// has no boundary, so it would report the vendor event verbatim.
#[tokio::test]
async fn the_pre_typed_vendor_event_still_maps_to_the_typed_fact() {
    let fixture = Fixture::new("truncated-shim");
    let wasm = fixture.wasm_mode();
    let events = collect(&wasm, "conformance-truncated-shim")
        .await
        .expect("wasm stream");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, StreamEvent::Truncated))
            .count(),
        1,
        "the old shape still yields the typed fact: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            StreamEvent::VendorEvent { kind, .. } if kind == lca_protocol::TRUNCATED_KIND
        )),
        "and it is not passed on as a vendor event: {events:?}"
    );
}

// Verifies: gh #581 - **a guest reporting the cut twice yields one event.** The
// typed case wins over the compat read, and the host refuses to deliver the same
// fact twice: the turn would collapse it anyway (its flag is a flag, not a counter,
// so the banner cannot double), but every `hooks-stream` observer is notified per
// event, and an observer that counts cuts must not see two for one cut.
#[tokio::test]
async fn a_guest_reporting_the_cut_twice_delivers_it_once() {
    let fixture = Fixture::new("truncated-both");
    let wasm = fixture.wasm_mode();
    let events = collect(&wasm, "conformance-truncated-both")
        .await
        .expect("wasm stream");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, StreamEvent::Truncated))
            .count(),
        1,
        "one cut, one event: {events:?}"
    );
    // The rest of the stream is untouched: the usage the guest sent after both
    // reports still arrives.
    assert!(
        matches!(events.last(), Some(StreamEvent::Usage { .. })),
        "deduping the fact does not swallow what follows it: {events:?}"
    );
}

/// The antigravity-shaped history these rows replay: an assistant turn that thought
/// and then called a tool, with the signature the vendor issued for it.
fn reasoning_history(signature: Option<&str>) -> lca_protocol::CompletionRequest {
    lca_protocol::CompletionRequest {
        messages: vec![lca_protocol::ChatMessage {
            role: lca_protocol::MessageRole::Assistant,
            content: vec![lca_protocol::ContentBlock::Reasoning {
                reasoning: "plan the call".to_string(),
                signature: signature.map(str::to_string),
            }],
            tool_calls: vec![lca_protocol::ToolCall {
                call_id: "call-1".to_string(),
                name: "default_api:list".to_string(),
                arguments: "{}".to_string(),
                parent_call_id: None,
            }],
            tool_call_id: None,
            usage: None,
            extras: Default::default(),
        }],
        tools: Vec::new(),
        model: "conformance-reasoning".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    }
}

fn report_of(events: &[StreamEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

// Verifies: gh #352 acceptance criterion 3 (NFR-25) - **a reasoning block crosses
// both delivery modes identically, text and signature together.** The script is a
// function of what the request carried, so the two reports being equal is the
// boundary preserving the block exactly; a dropped case, a lost signature or a
// stringly round trip would make the WASM side say something the native twin does
// not.
#[tokio::test]
async fn a_reasoning_block_crosses_identically_in_both_modes() {
    let fixture = Fixture::new("reasoning-cross-mode");
    let (wasm, native) = fixture.both_modes();

    for (label, signature, expected) in [
        ("signed", Some("sig-abc-123"), r#"Some("sig-abc-123")"#),
        // Acceptance criterion 2: absent is absent. The failure mode this rules
        // out is `Some("")`, which is what a naive mapping of an optional field
        // produces and which the live gateway rejects in both casings.
        ("unsigned", None, "None"),
    ] {
        let request = reasoning_history(signature);
        let wasm_events = collect_request(wasm.as_ref(), request.clone())
            .await
            .expect("wasm stream");
        let native_events = collect_request(native.as_ref(), request)
            .await
            .expect("native stream");
        assert_eq!(
            wasm_events, native_events,
            "{label}: the two delivery modes disagree about the request's reasoning block"
        );
        let report = report_of(&wasm_events);
        assert!(
            report.contains(r#"typed=[text="plan the call" signature="#),
            "{label}: the guest did not see the reasoning text through the typed case: {report}"
        );
        assert!(
            report.contains(expected),
            "{label}: the signature crossed as {expected}: {report}"
        );
        assert!(
            !report.contains(r#"signature=Some("")"#),
            "{label}: an empty signature is not an absent one: {report}"
        );
    }
}
