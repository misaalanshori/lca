//! Gh #627: **a WASM provider retires its stream before the store is parked.**
//!
//! `provider_stream_work` checked the store back into the instance cache with the
//! guest's `completion-stream` resource still owned. Wasmtime's own rule is
//! explicit - "it is required to call `resource_drop` for all instances of
//! `ResourceAny`: even borrows" - and the store is **cached**, so an undropped
//! handle keeps its host-side slot, the guest's own table entry behind it, and (on
//! the early-exit path, where the consumer closed the stream) a live HTTP response
//! with it, for the life of the extension.
//!
//! # What these rows can and cannot show
//!
//! The exhaustible half is not reachable with the fixtures in the tree, and that is
//! a measurement rather than a guess: a stream through the conformance guest leaves
//! the **store's** component resource table at zero entries (the handle is
//! guest-owned, so its slot is inside wasmtime's per-store host-resource state),
//! and 1,300 streams - with the drop and without it - all succeed. The table that
//! would fill (`AllocationTooLarge`) is guest-side and only in a real provider, so
//! what is provable here is **placement**: the drop happens, exactly once, on the
//! path every exit takes, before the only check-in; and retiring the stream does
//! not break streaming. Both are pinned below, and the mutant that moves the drop
//! (or removes it) reds them.
//!
//! Verifies: gh #627, FR-EXT-4, NFR-25.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{CompletionRequest, EventSink, StreamEvent};

const FIXTURE: &[u8] = include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");
const MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");

struct AllowPrompt;

impl PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

/// Counts events and keeps the stream open (the ordinary consumer).
#[derive(Default, Clone)]
struct Count(Arc<Mutex<usize>>);

impl EventSink for Count {
    fn push(&self, _event: StreamEvent) -> bool {
        *self.0.lock().expect("events") += 1;
        true
    }
}

/// Closes after the first event: the receiver-gone path (FR-CONC-3), which used to
/// leave the stream resource alive *and* the guest mid-stream.
struct CloseEarly(Arc<Mutex<usize>>);

impl EventSink for CloseEarly {
    fn push(&self, _event: StreamEvent) -> bool {
        *self.0.lock().expect("events") += 1;
        false
    }
}

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-627-leak-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(AllowPrompt)),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        project: root.join("project"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    })
}

fn load(tag: &str) -> Arc<lca_ext_host::WasmExtension> {
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 10_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env(tag),
    );
    Arc::new(host.load(FIXTURE, MANIFEST).expect("load conformance"))
}

fn request() -> CompletionRequest {
    CompletionRequest {
        messages: Vec::new(),
        tools: Vec::new(),
        model: "conformance-defaults".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    }
}

/// The provider stream work as the source writes it, for the placement row.
fn provider_source() -> String {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/provider.rs");
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{path:?}: {err}"))
}

// Verifies: gh #627 - **the stream is retired before the store is parked.** The
// property that cannot be measured with these fixtures is placement, so placement
// is what the row asserts, at the source. `provider_stream_work` has two
// check-ins: the guest-declined early return (no stream was created, so nothing to
// retire) and the success path after the loop. The drop must sit between the loop
// and the second one - a drop moved above the loop leaves the guest streaming into
// a retired handle, and a drop removed is the leak. Both are mutants the report
// quotes.
#[test]
fn the_stream_is_retired_before_the_store_is_parked() {
    let source = provider_source();
    let body = fn_body(&source, "fn provider_stream_work");

    let checkins: Vec<usize> = body
        .match_indices("checkin_provider(")
        .map(|(at, _)| at)
        .collect();
    assert_eq!(
        checkins.len(),
        2,
        "the guest-declined path and the success path, and nothing else: {body}"
    );
    let drop_at = body
        .find("stream.resource_drop(&mut store)")
        .unwrap_or_else(|| panic!("the stream is dropped: {body}"));
    assert!(
        checkins[0] < drop_at,
        "the declined path runs before any stream exists"
    );
    assert!(
        drop_at < checkins[1],
        "and the success path's check-in comes *after* the drop, or the handle \
         outlives the call"
    );
    // The loop's own failures must not reach the check-in: they are inside a
    // closure whose `Err` the match below consumes, so the store (and its table)
    // is dropped instead of parked with a half-consumed stream.
    let loop_start = body
        .find("let streamed = (||")
        .expect("the loop is a closure");
    let loop_end = body[loop_start..]
        .find("})();")
        .map(|end| loop_start + end)
        .expect("the closure ends");
    assert!(
        body[loop_start..loop_end].contains("inner.classify(err, store.data().limits.refused())"),
        "the loop's failures return through the closure: {body}"
    );
    assert!(
        loop_end < drop_at,
        "the closure closes before the drop, so no error path skips it"
    );
}

/// The text of one `fn` in `source`, from its signature to the closing brace of
/// the item (the next `\nfn`/`\npub(super) fn` or the end of the file).
fn fn_body(source: &str, needle: &str) -> String {
    let start = source
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} exists"));
    let rest = &source[start..];
    let end = rest
        .find("\npub(super) fn ")
        .or_else(|| rest.find("\nfn "))
        .unwrap_or(rest.len());
    rest[..end].to_string()
}

// Verifies: gh #627 - **retiring the stream does not break streaming.** A drop on
// the wrong side of the loop is the natural way to "fix" the leak and lose the
// events, so the row streams and counts: every event the guest produced arrives
// before the handle is retired.
#[tokio::test]
async fn a_stream_still_delivers_every_event_before_its_handle_is_retired() {
    let handle = load("streams");
    let sink = Count::default();
    for turn in 0..25 {
        handle
            .stream_completion(request(), &sink)
            .await
            .unwrap_or_else(|err| panic!("stream {turn} failed: {err}"));
    }
    assert_eq!(
        *sink.0.lock().expect("events"),
        25 * 4,
        "every stream delivered its four scripted events"
    );
}

// Verifies: gh #627 - **the early-exit path still retires its stream.** A consumer
// that closes the stream (the receiver-gone case, FR-CONC-3) breaks the loop with
// the guest mid-stream; that is the path that used to leave the resource alive
// *and* the guest holding a live HTTP response. The loop must finish, the handle
// must be retired, and the extension must stay usable - a trap here would evict
// the cache and disable it.
#[tokio::test]
async fn a_closed_stream_finishes_cleanly_and_the_provider_keeps_working() {
    let handle = load("closed");
    for turn in 0..10 {
        let sink = CloseEarly(Arc::new(Mutex::new(0)));
        handle
            .stream_completion(request(), &sink)
            .await
            .unwrap_or_else(|err| panic!("early-closed stream {turn} failed: {err}"));
        // The bridge drains what the guest already produced after the consumer
        // said "no" (that is FR-CONC-3's shape: the stream stops, nothing is
        // lost from a terminal that has moved on), so the count is "at least the
        // first event", not "exactly one".
        assert!(
            *sink.0.lock().expect("events") > 0,
            "the closed stream still delivered the event it had"
        );
    }
    assert!(handle.is_enabled(), "and the extension is still enabled");
    let sink = Count::default();
    handle
        .stream_completion(request(), &sink)
        .await
        .expect("a full stream still runs after ten early closes");
}
