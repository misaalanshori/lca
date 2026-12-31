//! The scripted fake provider, modeled on pi's `providers/faux.ts`
//! (testing plan section 3), plus the sandboxed test environment fixture
//! (testing plan section 5).
//!
//! # Unsafe-code exemption
//!
//! `unsafe` is denied crate-wide and allowed only inside [`fixture`], because
//! mutating the process environment is an `unsafe fn` in edition 2024 and the
//! testing plan requires a sandboxed `HOME`. The fixture serializes every
//! environment user behind one lock; each `unsafe` block carries a `SAFETY`
//! comment. Review: phase 1 review.

#![deny(unsafe_code)]
// A test-support crate: its helpers panic on setup failure by design, because
// that is exactly the signal a broken fixture should give. Production crates
// carry no such allowance (S3's audit trail).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub(crate) use lca_protocol::sync::lock;

pub mod fixture;
pub mod loopback;
pub use loopback::{LoopbackRequest, LoopbackResponse, LoopbackServer};

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use lca_protocol::{
    ImageContent, NestedCallRecord, StopReason, StreamEvent, ToolCall, ToolResult,
    ToolResultStatus, TurnEvent, TurnStatus, Usage,
};
use lca_provider::{CompletionRequest, EventSender, ModelInfo, ProviderError};

pub use fixture::TestEnv;
pub use lca_provider::Provider;

/// The live-test model: the one id every test that needs a real model
/// names, so a delisting means one edit here instead of a repo-wide
/// hunt. `LCA_SMOKE_MODEL` overrides it per run (CI, local experiments).
///
/// Pick a cheap stable model; free-tier ids vanish without notice (the
/// `space-bunny-free` delisting that created this const).
pub const SMOKE_MODEL: &str = "mimo-v2.6-flash";

/// [`SMOKE_MODEL`], or `LCA_SMOKE_MODEL` when set and non-empty.
pub fn smoke_model() -> String {
    std::env::var("LCA_SMOKE_MODEL")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| SMOKE_MODEL.to_string())
}

/// Usage with cache fields set explicitly: every scripted turn carries one.
pub fn fake_usage(input: u64, output: u64, cache_read: u64, cache_write: u64) -> Usage {
    Usage {
        input,
        output,
        cache_read,
        cache_write,
        cache_write_1h: 0,
        cost: 0.0,
        cost_input: 0.0,
        cost_cache_read: 0.0,
        cost_cache_write: 0.0,
        extras: Default::default(),
    }
}

/// One event of every [`TurnEvent`] variant, with optional fields present
/// once and absent once, for the golden headless-envelope rows in both
/// `lca-protocol` and `lca-cli` (gh #689).
pub fn every_turn_event() -> Vec<TurnEvent> {
    vec![
        TurnEvent::TurnStarted,
        TurnEvent::MessageStarted { role: "user" },
        TurnEvent::MessageEnded { role: "user" },
        TurnEvent::TextDelta("Hello ".to_string()),
        TurnEvent::ReasoningDelta("thinking".to_string()),
        TurnEvent::AssistantText("Hello world".to_string()),
        TurnEvent::Usage(Usage::default()),
        TurnEvent::Usage(Usage {
            input: 10,
            output: 20,
            cache_read: 3,
            cache_write: 4,
            cache_write_1h: 5,
            cost: 0.25,
            cost_input: 0.1,
            cost_cache_read: 0.05,
            cost_cache_write: 0.1,
            extras: BTreeMap::from([("note".to_string(), "kept out".to_string())]),
        }),
        TurnEvent::ToolStarted(ToolCall {
            call_id: "call-1".to_string(),
            name: "shell".to_string(),
            arguments: r#"{"cmd":"ls"}"#.to_string(),
            parent_call_id: None,
        }),
        TurnEvent::ToolStarted(ToolCall {
            call_id: "call-1/nested-1".to_string(),
            name: "read".to_string(),
            arguments: r#"{"path":"a"}"#.to_string(),
            parent_call_id: Some("call-1".to_string()),
        }),
        TurnEvent::ToolOutputChunk {
            call_id: "call-1".to_string(),
            chunk: "partial\n".to_string(),
        },
        TurnEvent::ToolPreview {
            call_id: "call-1".to_string(),
            diff: Some("--- a\n+++ b\n@@ -1 +1 @@\n-old\n+new\n".to_string()),
            error: None,
        },
        TurnEvent::ToolPreview {
            call_id: "call-1".to_string(),
            diff: None,
            error: Some("edits[0].oldText not found".to_string()),
        },
        TurnEvent::ToolArgsDelta {
            call_id: "call-1".to_string(),
            name: "write".to_string(),
            delta: "{\"path\":\"a\",\"content\":\"line\"".to_string(),
        },
        TurnEvent::ToolFinished(ToolResult::ok("call-1", "done")),
        TurnEvent::ToolFinished(ToolResult {
            call_id: "call-2".to_string(),
            status: ToolResultStatus::Error,
            content: "failed".to_string(),
            truncated: true,
            exit_code: Some(2),
            full_output_path: Some("/tmp/full.txt".to_string()),
            nested: vec![NestedCallRecord {
                name: "read".to_string(),
                status: ToolResultStatus::Ok,
                content_head: "head".to_string(),
                duration_ms: Some(7),
            }],
            images: vec![ImageContent {
                media_type: "image/png".to_string(),
                bytes: vec![1, 2, 3],
            }],
            duration_ms: Some(42),
            extras: BTreeMap::from([("k".to_string(), "v".to_string())]),
        }),
        TurnEvent::RetryScheduled {
            attempt: 1,
            max: 3,
            delay_ms: 2000,
            error: "overloaded".to_string(),
        },
        TurnEvent::RetryFinished { success: true },
        TurnEvent::CompactionStarted {
            reason: "threshold".to_string(),
        },
        TurnEvent::CompactionEnded {
            reason: "manual".to_string(),
            success: true,
            usage: None,
        },
        TurnEvent::ExtensionEvent {
            extension: "conformance".to_string(),
            event: "disabled".to_string(),
            detail: "tapd at call 3".to_string(),
        },
        TurnEvent::UserInjected {
            text: "faster".to_string(),
            mode: "steer".to_string(),
        },
        TurnEvent::Error {
            message: "boom".to_string(),
            class: "internal".to_string(),
            retryable: false,
        },
        TurnEvent::TurnEnded {
            status: TurnStatus::Ok,
            stop_reason: StopReason::Stop,
        },
        TurnEvent::TurnEnded {
            status: TurnStatus::Error,
            stop_reason: StopReason::Length,
        },
    ]
}

/// A scratch directory that removes itself on drop, so a test leaves no
/// `/tmp` litter (the cycle-2 pile-up this exists to stop).
///
/// ```no_run
/// let root = lca_testkit::ScratchDir::new("my-test");
/// let project = root.join("project");
/// std::fs::create_dir_all(&project).unwrap();
/// ```
pub struct ScratchDir(std::path::PathBuf);

/// The next sequence number for [`ScratchDir::new`] (gh #317).
///
/// Keying the path on the name and the process alone made every call in one
/// binary collide: two tests (or two threads of one test) that happened to use
/// the same name computed the same path, and the second call's `remove_dir_all`
/// deleted the first one's live directory. A process-wide monotonic counter
/// makes each call unique, which is what turns "usually fine under nextest's
/// one-process-per-test" into "correct under `cargo test` and plain threads
/// too".
static SCRATCH_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl ScratchDir {
    /// Create a fresh, uniquely named `<temp>/lca-test-<name>-<pid>-<seq>`.
    ///
    /// `seq` comes from a process-wide counter (gh #317), so no two calls
    /// share a path even with one name and one process. Nothing is removed
    /// before creation beyond this call's own directory, so an in-use
    /// directory from a sibling test is never cleared.
    pub fn new(name: &str) -> ScratchDir {
        use std::sync::atomic::Ordering;
        let seq = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = lca_protocol::temp_root().join(format!(
            "lca-test-{name}-{}-{seq}",
            lca_protocol::instance_id()
        ));
        // Idempotent re-run safety: a counter that restarted (a fresh process
        // with the same pid is implausible, but a leftover directory from a
        // killed run is not) must not inherit stale content.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        ScratchDir(dir)
    }

    /// The directory path.
    pub fn path(&self) -> &std::path::Path {
        &self.0
    }

    /// A child path under the scratch directory.
    pub fn join(&self, path: impl AsRef<std::path::Path>) -> std::path::PathBuf {
        self.0.join(path)
    }
}

impl std::ops::Deref for ScratchDir {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl AsRef<std::path::Path> for ScratchDir {
    fn as_ref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

thread_local! {
    // Guards for scratch dirs created through `scratch_path`, so a test that
    // keeps getting a plain path still cleans up: the thread-local drops at
    // the end of the test thread (nextest's one-process-per-test, or the
    // process end for libtest), removing every dir it created.
    static SCRATCH: std::cell::RefCell<Vec<ScratchDir>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Create a scratch directory and return its path, registering it for removal
/// when the test thread ends. Callers that can hold a guard should use
/// [`ScratchDir`] directly; this keeps a plain-path helper from leaving
/// litter.
pub fn scratch_path(name: &str) -> std::path::PathBuf {
    let dir = ScratchDir::new(name);
    let path = dir.path().to_path_buf();
    SCRATCH.with(|cell| cell.borrow_mut().push(dir));
    path
}

/// One step of a scripted turn: an event, or a pause before the next step.
#[derive(Debug, Clone)]
pub enum Step {
    /// A stream event.
    Event(StreamEvent),
    /// Sleep before continuing, so cancellation tests can land mid-stream.
    Pause(std::time::Duration),
}

/// Builds one scripted turn. Usage is mandatory (testing plan section 3).
#[derive(Debug, Default)]
pub struct TurnBuilder {
    events: Vec<Step>,
    usage: Option<Usage>,
}

impl TurnBuilder {
    /// Append a text delta.
    pub fn text(mut self, text: &str) -> Self {
        self.events.push(Step::Event(StreamEvent::TextDelta {
            delta: text.to_string(),
        }));
        self
    }

    /// Append a reasoning delta.
    pub fn reasoning(mut self, text: &str) -> Self {
        self.events.push(Step::Event(StreamEvent::ReasoningDelta {
            delta: text.to_string(),
        }));
        self
    }

    /// A thinking signature for the reasoning so far (gh #41): the
    /// shape the Anthropic kit emits when a thinking block closes.
    pub fn thinking_signature(mut self, signature: &str) -> Self {
        self.events.push(Step::Event(StreamEvent::VendorEvent {
            kind: lca_protocol::THINKING_SIGNATURE_KIND.to_string(),
            payload: serde_json::json!({"signature": signature}),
        }));
        self
    }

    /// A complete tool call: start, one argument fragment, end.
    pub fn tool_call(mut self, name: &str, arguments: &str) -> Self {
        let call_id = format!("call-{}", self.events.len());
        self.events.push(Step::Event(StreamEvent::ToolCallStart {
            call_id: call_id.clone(),
            name: name.to_string(),
        }));
        self.events.push(Step::Event(StreamEvent::ToolCallArgDelta {
            call_id: call_id.clone(),
            delta: arguments.to_string(),
        }));
        self.events
            .push(Step::Event(StreamEvent::ToolCallEnd { call_id }));
        self
    }

    /// One raw stream event, for the protocol-violation shapes the named
    /// builders cannot express (a duplicate start, a reused id, a rewritten
    /// terminal payload). Gh #624's rows are the reason it exists: they are about
    /// the *decoder's* output, so a helper that only emits well-formed turns
    /// could not reach them.
    pub fn event(mut self, event: StreamEvent) -> Self {
        self.events.push(Step::Event(event));
        self
    }

    /// A tool call that never closes: the accumulator failure path
    /// (`docs/flows.md`).
    pub fn open_tool_call(mut self, name: &str, arguments_prefix: &str) -> Self {
        let call_id = format!("call-{}", self.events.len());
        self.events.push(Step::Event(StreamEvent::ToolCallStart {
            call_id: call_id.clone(),
            name: name.to_string(),
        }));
        self.events.push(Step::Event(StreamEvent::ToolCallArgDelta {
            call_id,
            delta: arguments_prefix.to_string(),
        }));
        self
    }

    /// A tool call that **closes** with a partial argument string - the real
    /// truncation shape (gh #390 gap 1).
    ///
    /// This is what a truncated wire stream produces: the call is opened, some
    /// argument bytes arrive, and the provider's end-of-stream (or `[DONE]`) closes
    /// it. So the host sees a **closed** call whose `arguments` are an invalid JSON
    /// prefix - which is exactly what makes it dangerous, because a closed call is
    /// a runnable one. [`Self::open_tool_call`] is the different shape (a call that
    /// never closes), which the accumulator reports as a protocol error.
    pub fn closed_tool_call_with_partial_arguments(
        mut self,
        name: &str,
        arguments_prefix: &str,
    ) -> Self {
        let call_id = format!("call-{}", self.events.len());
        self.events.push(Step::Event(StreamEvent::ToolCallStart {
            call_id: call_id.clone(),
            name: name.to_string(),
        }));
        self.events.push(Step::Event(StreamEvent::ToolCallArgDelta {
            call_id: call_id.clone(),
            delta: arguments_prefix.to_string(),
        }));
        self.events
            .push(Step::Event(StreamEvent::ToolCallEnd { call_id }));
        self
    }

    /// The provider reported an output-token truncation (gh #390 gap 1): the
    /// stream's own `Truncated` fact, exactly what a wire kit emits for
    /// `finish_reason: "length"` / `stop_reason: "max_tokens"`.
    pub fn truncated(mut self) -> Self {
        self.events.push(Step::Event(StreamEvent::Truncated));
        self
    }

    /// An error event, retryable or not (FR-CORE-6 needs both).
    pub fn error(mut self, message: &str, retryable: bool) -> Self {
        self.events.push(Step::Event(StreamEvent::Error {
            message: message.to_string(),
            retryable,
        }));
        self
    }

    /// A capability denial: a vendor event plus a non-retryable error, the
    /// shape an extension-mediated provider reports.
    pub fn capability_denied(mut self, capability: &str, target: &str) -> Self {
        self.events.push(Step::Event(StreamEvent::VendorEvent {
            kind: "capability-denied".to_string(),
            payload: serde_json::json!({ "capability": capability, "target": target }),
        }));
        self.events.push(Step::Event(StreamEvent::Error {
            message: format!("capability {capability} denied for {target}"),
            retryable: false,
        }));
        self
    }

    /// Pause before the next step: makes mid-stream cancellation testable.
    pub fn pause(mut self, millis: u64) -> Self {
        self.events
            .push(Step::Pause(std::time::Duration::from_millis(millis)));
        self
    }

    /// The mandatory usage record for this turn.
    ///
    /// A provider that reports usage in several events (gh #276: Anthropic's
    /// `message_start` + `message_delta`) pairs this with [`Self::usage_event`]
    /// calls for the earlier partial reports: this one is the last event the
    /// provider emits, so it is what a whole-struct overwrite would have left
    /// behind.
    pub fn usage(mut self, usage: Usage) -> Self {
        self.usage = Some(usage);
        self
    }

    /// A partial usage report in stream position (gh #276), before the
    /// mandatory trailing [`Self::usage`] record. Scripting one of these is
    /// how a split-usage provider gets exercised: the counters merge per
    /// field instead of the last event winning outright.
    pub fn usage_event(mut self, usage: Usage) -> Self {
        self.events.push(Step::Event(StreamEvent::Usage { usage }));
        self
    }

    fn finish(self) -> (Vec<Step>, Option<Usage>) {
        (self.events, self.usage)
    }
}

/// Assembles a provider from scripted turns.
#[derive(Debug, Default)]
pub struct FakeBuilder {
    turns: Vec<(Vec<Step>, Option<Usage>)>,
}

impl FakeBuilder {
    /// Script one turn with the builder closure.
    pub fn turn(mut self, build: impl FnOnce(TurnBuilder) -> TurnBuilder) -> Self {
        self.turns.push(build(TurnBuilder::default()).finish());
        self
    }

    /// Build the provider, reporting a turn without its usage record.
    ///
    /// The per-turn `Usage` is mandatory (`docs/testing-plan.md` §3), so this is
    /// the fallible boundary a harness or a property generator can call without
    /// catching an unwind - the case where the *absence* of usage is what the
    /// caller is asserting about.
    ///
    /// # Errors
    ///
    /// [`FakeBuildError`] naming the turn index that has no usage record.
    pub fn try_build(self) -> Result<FakeProvider, FakeBuildError> {
        let mut turns = Vec::with_capacity(self.turns.len());
        for (index, (mut events, usage)) in self.turns.into_iter().enumerate() {
            let Some(usage) = usage else {
                return Err(FakeBuildError { turn: index });
            };
            events.push(Step::Event(StreamEvent::Usage { usage }));
            turns.push(events);
        }
        Ok(FakeProvider {
            turns: Mutex::new(VecDeque::from(turns)),
            call_count: std::sync::atomic::AtomicUsize::new(0),
            last_request: Mutex::new(None),
            requests: Mutex::new(Vec::new()),
        })
    }

    /// Build the provider; panics when a turn lacks its usage record.
    ///
    /// # Panics
    ///
    /// When a scripted turn carries no [`TurnBuilder::usage`] record. The
    /// message names the turn's index. Callers that want to assert on the
    /// absence use [`Self::try_build`] instead.
    ///
    /// **`#[track_caller]` (gh #568)** so the panic location is the test's own
    /// `.build()` line rather than this file: the whole point of the panic is
    /// to point at the test that forgot the usage.
    #[track_caller]
    pub fn build(self) -> FakeProvider {
        match self.try_build() {
            Ok(provider) => provider,
            Err(err) => panic!("{err}"),
        }
    }
}

/// A scripted turn that cannot be built into a provider (gh #568).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FakeBuildError {
    /// The zero-based index of the turn with no usage record.
    pub turn: usize,
}

impl std::fmt::Display for FakeBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "turn {} is missing a mandatory usage record", self.turn)
    }
}

impl std::error::Error for FakeBuildError {}

/// A deterministic provider: scripted turns, no network, no credentials.
#[derive(Debug)]
pub struct FakeProvider {
    turns: Mutex<VecDeque<Vec<Step>>>,
    call_count: std::sync::atomic::AtomicUsize,
    last_request: Mutex<Option<CompletionRequest>>,
    requests: Mutex<Vec<CompletionRequest>>,
}

impl FakeProvider {
    /// Start scripting.
    pub fn builder() -> FakeBuilder {
        FakeBuilder::default()
    }

    /// The last request the core handed this provider (FR-CACHE-5 checks).
    pub fn last_request(&self) -> Option<CompletionRequest> {
        lock(&self.last_request).clone()
    }

    /// Every request, in call order (steering/cache-boundary checks).
    pub fn requests(&self) -> Vec<CompletionRequest> {
        lock(&self.requests).clone()
    }

    /// How many completion calls happened, including exhausted ones.
    pub fn call_count(&self) -> usize {
        self.call_count.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Run one scripted turn to completion on a current-thread runtime and
    /// collect its events: the sync convenience tests use.
    pub fn run_next_turn_blocking(&self) -> Vec<StreamEvent> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        runtime.block_on(self.run_one(CompletionRequest {
            model: "faux-1".to_string(),
            ..CompletionRequest::default()
        }))
    }

    async fn run_one(&self, request: CompletionRequest) -> Vec<StreamEvent> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        self.stream(request, tx).await.expect("fake stream runs");
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }
}

impl Provider for FakeProvider {
    fn name(&self) -> &str {
        "fake"
    }

    fn list_models(&self) -> Vec<ModelInfo> {
        vec![ModelInfo {
            id: "faux-1".to_string(),
            name: "Faux Model".to_string(),
            context_window: 128_000,
            max_tokens: 16_384,
            extras: Default::default(),
        }]
    }

    fn stream(
        &self,
        request: CompletionRequest,
        tx: EventSender,
    ) -> lca_provider::BoxFuture<Result<(), ProviderError>> {
        self.call_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *lock(&self.last_request) = Some(request.clone());
        lock(&self.requests).push(request);
        let events = lock(&self.turns).pop_front().unwrap_or_else(|| {
            vec![Step::Event(StreamEvent::Error {
                message: "no more scripted responses queued".to_string(),
                retryable: false,
            })]
        });
        Box::pin(async move {
            for step in events {
                match step {
                    Step::Pause(duration) => {
                        #[cfg(not(target_arch = "wasm32"))]
                        tokio::time::sleep(duration).await;
                        #[cfg(target_arch = "wasm32")]
                        {
                            let deadline = std::time::Instant::now() + duration;
                            std::future::poll_fn(move |cx| {
                                if std::time::Instant::now() >= deadline {
                                    std::task::Poll::Ready(())
                                } else {
                                    cx.waker().wake_by_ref();
                                    std::task::Poll::Pending
                                }
                            })
                            .await;
                        }
                    }
                    Step::Event(event) => {
                        if tx.send(event).await.is_err() {
                            return Ok(()); // host stopped listening: cancellation
                        }
                    }
                }
            }
            Ok(())
        })
    }
}
