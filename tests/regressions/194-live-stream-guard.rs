//! Gh #194: live mid-stream interception for `stream-guard` (TTSR).
//!
//! The structural guard for the wiring whose behaviour rows live in
//! `crates/lca-core/tests/stream_guard_194.rs` and
//! `crates/lca-ext-host/tests/stream_guard_194.rs`: the observe-only
//! `hooks-stream` world stays untouched, the live world is opt-in and
//! capability-gated, the core consults it before painting a text delta, a trip
//! queues a follow-up reminder through the existing queue, and a failure/slow
//! guard is bounded and failed open.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

fn read(path: &str) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(root.join(path)).unwrap_or_else(|err| panic!("read {path}: {err}"))
}

#[test]
fn the_live_stream_guard_is_a_separate_world_consumed_before_painting() {
    let observe_only = read("wit/world-hooks-stream.wit")
        .replace("///", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        observe_only.contains("observation never steers or stalls a live stream"),
        "the existing hooks-stream contract stays observe-only"
    );
    assert!(
        observe_only.contains(
            "on-stream-event: func(provider: string, model: string, kind: string, data: string);"
        ),
        "hooks-stream's handler stays void"
    );
    let live = read("wit/world-hooks-stream-guard.wit")
        .replace("///", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for needle in [
        "world hooks-stream-guard",
        "check-text: func(tail: string, window-dropped: bool) -> verdict;",
        "variant verdict",
        "continue",
        "trip(trigger)",
        "record trigger",
        "rule-id: string",
        "reminder: string",
        "import lca:host/trust@0.7.0;",
    ] {
        assert!(live.contains(needle), "the live world carries {needle:?}");
    }

    let guard = read("crates/lca-core/src/turn/stream/guard.rs");
    for needle in [
        "STREAM_GUARD_TAIL_BYTES: usize = 4096",
        "STREAM_GUARD_TIMEOUT",
        "STREAM_GUARD_BUDGET",
        "mode: SubmitMode::FollowUp",
        "event: \"notice\".to_string()",
    ] {
        assert!(guard.contains(needle), "the guard module states {needle:?}");
    }
    assert!(
        guard.contains("never the") && guard.contains("matched stream text"),
        "the notice contract says it never carries the matched stream text"
    );
    let stream = read("crates/lca-core/src/turn/stream.rs");
    let feed_at = stream
        .find("stream_guard.feed(self, sink, &delta).await")
        .expect("the live loop consults the guard");
    let paint_at = stream
        .find("sink.on_event(TurnEvent::TextDelta(delta));")
        .expect("the live loop paints the delta");
    assert!(
        feed_at < paint_at,
        "the live arm consults before painting the text delta"
    );
    let drain_feed = stream
        .matches("stream_guard.feed(self, sink, &delta).await")
        .count();
    assert_eq!(drain_feed, 2, "both the live arm and the drain arm consult");
    assert!(
        stream.contains("stream_guard_handles()"),
        "one registry scan per provider attempt is the zero-guard fast path"
    );

    let load = read("crates/lca-ext-host/src/load.rs");
    assert!(
        load.contains("World::HooksStreamGuard") && load.contains("manifest.stream_guard"),
        "the world's capability gate is at link time"
    );
    let schema = read("schemas/extension-manifest.schema.json");
    assert!(
        schema.contains("\"hooks-stream-guard\"")
            && schema.contains("\"stream-guard\"")
            && schema.contains("\"streamGuardCapability\""),
        "the schema lists the world and the flag capability"
    );
    let caps_doc = read("docs/capabilities.md");
    assert!(
        caps_doc.contains("### stream-guard"),
        "the capability catalog documents stream-guard"
    );
    let ui = read("crates/lca-ui/src/run_turns.rs");
    let rpc = read("crates/lca-cli/src/rpc.rs");
    assert!(
        ui.contains("salvage_follow_ups") && rpc.contains("SubmitMode::FollowUp"),
        "the interface and RPC carry the queued follow-up into the next turn"
    );
}
