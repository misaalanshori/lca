//! The provider-world adapter: a `provider`-world handle answers the
//! core's [`Provider`] trait, so the turn loop
//! never learns which world or delivery mode produced the stream
//! (ADR-0019's one-interface rule applied to the model backend).

use std::sync::Arc;

use super::lock;
use lca_ext_abi::ExtensionDispatch;
use lca_protocol::{CompletionRequest, DispatchError, EventSink, ModelInfo, StreamEvent};
use lca_provider::{BoxFuture, EventSender, Provider, ProviderError};

/// Wraps one provider-world handle as the core's `Provider`.
pub struct ExtensionProvider {
    handle: Arc<dyn ExtensionDispatch>,
    /// The opaque `setting: value` pairs the host persisted from
    /// `login-submit` (ADR-0033), passed to `list-models` on the same
    /// terms `complete` gets them in its request `extras` (ADR-0035).
    settings: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
}

impl ExtensionProvider {
    /// Adapt a handle that implements the `provider` world.
    pub fn new(handle: Arc<dyn ExtensionDispatch>) -> ExtensionProvider {
        ExtensionProvider {
            handle,
            settings: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    /// Adapt a handle against a settings cell the host also holds, so what
    /// the login flow persists reaches `list-models` (ADR-0035).
    pub fn new_with_settings(
        handle: Arc<dyn ExtensionDispatch>,
        settings: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    ) -> ExtensionProvider {
        ExtensionProvider { handle, settings }
    }
}

/// Mid-buffer between the handle's synchronous `EventSink` pushes and
/// the core's bounded channel: the async side below drains it with real
/// backpressure, so no push ever blocks or drops.
struct Mid(tokio::sync::mpsc::UnboundedSender<StreamEvent>);

impl EventSink for Mid {
    fn push(&self, event: StreamEvent) -> bool {
        self.0.send(event).is_ok()
    }
}

/// Recover the headless error class from a dispatch-level message
/// (`docs/headless.md`'s `transport`/`auth`/`invalid` vocabulary): the
/// error boundary is string-only, because WIT errors are text
/// (ADR-0019), so an embedded HTTP status regains the class its status
/// codes derive, a recorded refusal stays out of `transport`, and
/// everything else is a transport failure retried per FR-CORE-6.
/// ponytail: message-shape heuristics; a pre-freeze ABI addition could
/// carry the class explicitly (the `docs/abi-versioning.md` punch list
/// is where that belongs).
/// Classify an *unstructured* failure message (gh #356): the fallback for
/// errors that carry no class of their own, which is every error a WASM
/// provider guest can express (WIT 0.6's `stream-completion` returns
/// `result<_, string>`).
///
/// The HTTP-status sniff is the original heuristic. The auth list is the
/// gh #356 addition: an expired session or an `invalid_api_key` body used to
/// land in the `transport, retryable` default, so the turn loop retried a
/// permanent failure three times with backoff and then exited on the wrong
/// code. These read as *authoritative* refusals - nothing the loop can fix.
#[must_use]
pub fn classify_message(message: &str) -> (&'static str, bool) {
    if let Some(status) = message
        .split("provider returned HTTP ")
        .nth(1)
        .and_then(|tail| tail.get(..3))
        .and_then(|token| token.parse::<u16>().ok())
    {
        let class = match status {
            401 | 403 => "auth",
            400..=499 => "invalid",
            _ => "transport",
        };
        let retryable = status == 429 || status == 408 || (500..=599).contains(&status);
        return (class, retryable);
    }
    // Auth first: "no anthropic login yet" holds neither "permission denied"
    // nor "not found", and an expired session is the one class where a retry
    // is guaranteed to fail again.
    let auth = [
        "invalid_api_key",
        "invalid api key",
        "incorrect api key",
        "authentication failed",
        "unauthorized",
        "unauthenticated",
        "session has expired",
        "was revoked",
        "no such login",
        "run /login",
        "no login yet",
    ]
    .iter()
    .any(|needle| message.to_ascii_lowercase().contains(needle));
    if auth {
        return ("auth", false);
    }
    let refusal = [
        "permission denied",
        "not granted",
        "not found",
        "invalid argument",
    ]
    .iter()
    .any(|needle| message.contains(needle));
    if refusal {
        ("invalid", false)
    } else {
        ("transport", true)
    }
}

impl Provider for ExtensionProvider {
    fn name(&self) -> &str {
        self.handle.name()
    }

    fn list_models(&self) -> Vec<ModelInfo> {
        // A handle that cannot enumerate answers with an error; the
        // picker falls back to the configured model (FR-PROV-2). The
        // failure is warned loudly, never swallowed: an empty list
        // with no diagnostic is exactly how a fuel trap became
        // "offers no models" (gh #236).
        // Clone the pairs under the lock and release it before the call
        // (gh #688): a std lock must not be held across anything that can
        // wait, because on wasm a second acquisition panics instead of
        // deadlocking.
        let settings = self
            .settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        match self.handle.provider_models(&settings) {
            Ok(models) => models,
            Err(err) => {
                tracing::warn!(
                    extension = self.handle.name(),
                    error = %err,
                    "provider model listing failed; answering empty"
                );
                Vec::new()
            }
        }
    }

    fn stream(
        &self,
        request: CompletionRequest,
        tx: EventSender,
    ) -> BoxFuture<Result<(), ProviderError>> {
        let handle = self.handle.clone();
        Box::pin(async move {
            let (stx, mut srx) = tokio::sync::mpsc::unbounded_channel();
            let sink = Mid(stx);
            let answered = {
                let dispatch = handle.stream_completion(request, &sink);
                tokio::pin!(dispatch);
                let mut core_gone = false;
                loop {
                    tokio::select! {
                        maybe = srx.recv() => {
                            if let Some(event) = maybe {
                                // The core's receiver disappearing leaves
                                // the dispatch running to its end with
                                // events drained into the void; dropping
                                // this whole future cancels instead
                                // (FR-CONC-3), through the handle's own
                                // sink-closed path.
                                if !core_gone && tx.send(event).await.is_err() {
                                    core_gone = true;
                                }
                            }
                        }
                        // The dispatch answering ends the bridge; dropping it
                        // here closes the sink so the drain below terminates.
                        result = &mut dispatch => break result,
                    }
                }
            };
            drop(sink);
            while let Some(event) = srx.recv().await {
                if tx.send(event).await.is_err() {
                    while srx.recv().await.is_some() {}
                    break;
                }
            }
            answered.map_err(|err| match err {
                // Gh #356: the wire kit already decided; do not re-guess.
                DispatchError::ProviderFailed {
                    extension,
                    message,
                    class,
                    retryable,
                } => ProviderError::new(
                    format!("extension call failed: {extension}: {message}"),
                    class,
                    retryable,
                ),
                other => {
                    let message = other.to_string();
                    let (class, retryable) = classify_message(&message);
                    ProviderError::new(message, class, retryable)
                }
            })
        })
    }
}

/// The backend behind the `completion` capability: the active provider
/// driven to one non-streaming response (capability catalog
/// `completion`, ADR-0015's forcing case). The CLI wires the same Arc
/// into the default strategy's capability engine and into
/// `AgentConfig`, so the usage this accumulates lands on the
/// compaction record that caused the spend.
pub struct ProviderBackend {
    /// The provider the agent talks to: `/model` moves it across
    /// providers (gh #177), so compaction keeps asking whichever
    /// provider the conversation switched to.
    provider: std::sync::Mutex<std::sync::Arc<dyn lca_provider::Provider>>,
    /// The session's current model: `/model` moves it, so compaction
    /// keeps asking whichever model the conversation switched to.
    model: std::sync::Mutex<String>,
    session_id: String,
    usage: std::sync::Mutex<Option<lca_protocol::Usage>>,
    /// The summarization generation budget (gh #36 phase 1): the host
    /// derives it from the compaction reserve once the model window is
    /// known. Unset keeps [`SUMMARIZATION_MAX_TOKENS`].
    summarization_budget: std::sync::Mutex<Option<u32>>,
    /// The model's published output ceiling (gh #169), when the front end
    /// derived one; `None` or `Some(0)` means unbounded.
    summarization_ceiling: std::sync::Mutex<Option<u32>>,
}

/// The generation budget every request through the `completion`
/// capability carries (gh #169): the bounded, structured summary asks
/// for a few hundred tokens, so 4096 is generous headroom that still
/// fits after a threshold-sized input - and a number the failure can
/// name when a model still runs past it. It rides
/// `CompletionRequest.extras["max-tokens"]`, the same non-structural
/// channel `session-id` rides (ADR-0023); the openai-compatible
/// provider maps it to the body's `max_tokens`.
///
/// **It is the stopgap for an unknown reserve, not the rule.** Both front
/// ends set the budget they derived ([`summarization_max_tokens`] over
/// [`crate::compaction_reserve`], through [`summarization_budget`]) at the site
/// where they build the backend - `crates/lca-cli/src/headless.rs` and
/// `crates/lca-cli/src/tui/cells.rs`'s `apply_summarization_budget` (called
/// from the interface's assembly, `/reload`, and every path that lands a new
/// model). Gh #594 was this constant reaching a 1M-window interactive session
/// because the interface never set one; a new front end that forgets is the
/// same defect again, which is why `tests/regressions/594-*` classifies every
/// backend site in the binary.
pub const SUMMARIZATION_MAX_TOKENS: u32 = 4096;

/// The error a completion answers with when its stream ends `Truncated`
/// (gh #169): the cap is named, and the cut text is never used.
pub(crate) fn truncated_summary_error(budget: u32) -> String {
    format!("generation hit the token cap (max_tokens {budget}); the summary was not used")
}

/// Whether a failure text is the truncated-summary fact gh #169 retries.
pub(crate) fn is_truncated_summary_failure(text: &str) -> bool {
    text.contains("; the summary was not used")
}

/// The summarization budget derived from the compaction reserve (gh
/// #36 phase 1, pi's shape): `0.8 × reserve`, so the summary fits in
/// the headroom the trigger holds back. A zero reserve keeps the
/// stopgap constant.
pub fn summarization_max_tokens(reserve_tokens: u64) -> u32 {
    if reserve_tokens == 0 {
        return SUMMARIZATION_MAX_TOKENS;
    }
    (reserve_tokens as f64 * 0.8).floor() as u64 as u32
}

/// The summarization budget for a resolved model window (gh #594): the rule a
/// front end applies at the one place it builds the compaction backend, so no
/// front end composes the two derivations differently.
///
/// Three inputs, the same three the trigger uses: the configured threshold,
/// the configured absolute reserve (0 = derive it from the threshold), and the
/// model's published context window (0 = unknown, so
/// [`effective_context_window`](crate::effective_context_window)'s conservative
/// estimate governs, exactly as the threshold check already does).
///
/// `max_output` is the model's own output ceiling, capped like pi's
/// `Math.min(floor(0.8 × reserve), model.maxTokens)` (gh #594): a provider that
/// publishes a ceiling **validates** `max_tokens` against it, so a 200k reserve
/// on a model that can emit 8k would be a rejected request rather than a
/// summary. `0` (the published-nothing case, which is what this repo's bundled
/// provider reports) means no ceiling is known, so the derived number stands.
pub fn summarization_budget(
    threshold: f64,
    reserve_tokens: u64,
    window: u32,
    max_output: u32,
) -> u32 {
    let derived = summarization_max_tokens(crate::compaction_reserve(
        threshold,
        reserve_tokens,
        crate::effective_context_window(window),
    ));
    if max_output > 0 {
        derived.min(max_output)
    } else {
        derived
    }
}

/// The one owner of the session's compaction backend (gh #637).
///
/// A slot, not an `Arc<ProviderBackend>` captured at registration: the
/// compaction engine's `completion` import reads the value **at call time**,
/// and every consumer that moves the backend (`/model`, a provider switch, a
/// login's model refresh, `/reload`) reads it from here too. `/reload`
/// **replaces** the value; it never leaves a second `Arc` alive for a consumer
/// to keep moving. The defect this exists for: a reload built a fresh backend
/// for the reloaded engine while the interface kept the startup one, so every
/// later `/model` moved a backend nothing read - the summarization stayed
/// frozen on the pre-reload model and budget forever.
///
/// `Clone` is cheap and shared: every holder sees the same value.
#[derive(Clone, Default)]
pub struct BackendSlot(Arc<std::sync::Mutex<Option<Arc<ProviderBackend>>>>);

impl BackendSlot {
    /// An owner with nothing installed yet (before registration, or in a
    /// build without the bundled compaction strategy).
    pub fn new() -> BackendSlot {
        BackendSlot::default()
    }

    /// Make `backend` the value the slot answers with. Replacing a value is a
    /// reload or a switch, never a second owner.
    pub fn install(&self, backend: Arc<ProviderBackend>) {
        *lock(&self.0) = Some(backend);
    }

    /// The backend consumers move now, if any. The `Arc` is a read of the
    /// owner, not a copy of it: a later `install` supersedes it.
    pub fn current(&self) -> Option<Arc<ProviderBackend>> {
        lock(&self.0).clone()
    }
}

impl lca_tools::CompletionBackend for BackendSlot {
    fn complete(
        &self,
        messages: &[lca_protocol::ChatMessage],
    ) -> Result<(String, lca_protocol::Usage), lca_tools::CompletionError> {
        // Clone under the lock and call outside it: `complete` runs a provider
        // round trip, and holding the slot for it would make a `/reload` wait
        // on the summarization it is replacing.
        match self.current() {
            Some(backend) => backend.complete(messages),
            None => Err(lca_tools::CompletionError::NoProvider),
        }
    }

    fn take_usage(&self) -> Option<lca_protocol::Usage> {
        self.current().and_then(|backend| backend.take_usage())
    }

    fn summarization_budget_hint(&self) -> Option<u32> {
        self.current()
            .and_then(|backend| backend.summarization_budget())
    }

    fn set_summarization_budget_hint(&self, max_tokens: Option<u32>) {
        if let Some(backend) = self.current() {
            backend.set_summarization_budget_option(max_tokens);
        }
    }

    fn summarization_max_output(&self) -> Option<u32> {
        self.current()
            .and_then(|backend| backend.summarization_ceiling())
    }
}

impl ProviderBackend {
    /// Adapt the provider the agent itself talks to. `model` follows
    /// the session's configured model; `session_id` rides as the
    /// conversation-routing extras (ADR-0023).
    pub fn new(
        provider: std::sync::Arc<dyn lca_provider::Provider>,
        model: impl Into<String>,
        session_id: impl Into<String>,
    ) -> ProviderBackend {
        ProviderBackend {
            provider: std::sync::Mutex::new(provider),
            model: std::sync::Mutex::new(model.into()),
            session_id: session_id.into(),
            usage: std::sync::Mutex::new(None),
            summarization_budget: std::sync::Mutex::new(None),
            summarization_ceiling: std::sync::Mutex::new(None),
        }
    }

    /// Override the summarization generation budget (gh #36 phase 1).
    pub fn set_summarization_budget(&self, max_tokens: u32) {
        self.set_summarization_budget_option(Some(max_tokens));
    }

    /// Override the summarization budget with the model's output ceiling too
    /// (gh #169): the ceiling caps a retry's doubled budget.
    pub fn set_summarization_budget_with_ceiling(&self, max_tokens: u32, max_output: u32) {
        self.set_summarization_budget_option(Some(max_tokens));
        *self
            .summarization_ceiling
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            (max_output > 0).then_some(max_output);
    }

    fn set_summarization_budget_option(&self, max_tokens: Option<u32>) {
        *self
            .summarization_budget
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = max_tokens;
    }

    /// The model's published output ceiling, when the front end supplied one.
    pub fn summarization_ceiling(&self) -> Option<u32> {
        *self
            .summarization_ceiling
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The budget this backend will ask for (gh #594): `None` means nobody
    /// derived one, so `complete` falls back to [`SUMMARIZATION_MAX_TOKENS`].
    /// A front end sets it at the one place it builds the backend; a row reads
    /// back what the wiring actually landed instead of trusting the helper.
    pub fn summarization_budget(&self) -> Option<u32> {
        *self
            .summarization_budget
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Follow a session-scoped provider change (a `/model` pick from
    /// another provider, gh #177).
    pub fn set_provider(&self, provider: std::sync::Arc<dyn lca_provider::Provider>) {
        *self
            .provider
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = provider;
    }

    /// Follow a session-scoped model change (`/model`).
    pub fn set_model(&self, model: impl Into<String>) {
        *self
            .model
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = model.into();
    }
}

/// Collect one stream event for the non-streaming completion backend
/// (gh #169): a `Truncated` is an error naming the budget unless an error
/// is already set, and its partial text is never returned.
fn absorb_completion(
    event: StreamEvent,
    collected: &mut (String, lca_protocol::Usage, Option<String>),
    budget: u32,
) {
    match event {
        StreamEvent::TextDelta { delta } => collected.0.push_str(&delta),
        StreamEvent::Usage { usage: reported } => collected.1.absorb(&reported),
        StreamEvent::Error { message, .. } => collected.2 = Some(message),
        StreamEvent::Truncated if collected.2.is_none() => {
            collected.2 = Some(truncated_summary_error(budget));
        }
        _ => {}
    }
}

impl lca_tools::CompletionBackend for ProviderBackend {
    fn complete(
        &self,
        messages: &[lca_protocol::ChatMessage],
    ) -> Result<(String, lca_protocol::Usage), lca_tools::CompletionError> {
        let mut extras = std::collections::BTreeMap::new();
        extras.insert("session-id".to_string(), self.session_id.clone());
        // gh #169: an explicit generation budget, so the endpoint's
        // default never decides when a summarization is cut.
        let budget = self
            .summarization_budget
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .unwrap_or(SUMMARIZATION_MAX_TOKENS);
        extras.insert("max-tokens".to_string(), budget.to_string());
        let model = self
            .model
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let request = CompletionRequest {
            messages: messages.to_vec(),
            tools: Vec::new(),
            model,
            stable_prefix: 0,
            extras,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel::<StreamEvent>(64);
        let run = async move {
            // Poll the producer and the channel together until the
            // producer finishes - then drop it (closing the channel)
            // and drain whatever it buffered: a scripted or cached
            // response can complete before the first event is read.
            let done = {
                // Clone under the lock: the stream outlives this scope
                // and must not hold the provider lock (gh #177).
                let provider = self
                    .provider
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                let producer = provider.stream(request, tx);
                tokio::pin!(producer);
                let done;
                let mut collected = (
                    String::new(),
                    lca_protocol::Usage::default(),
                    None::<String>,
                );
                loop {
                    tokio::select! {
                        result = &mut producer => {
                            done = Some(result);
                            break;
                        }
                        item = rx.recv() => {
                            if let Some(event) = item {
                                absorb_completion(event, &mut collected, budget);
                            }
                        }
                    }
                }
                (done, collected)
            };
            let (result, mut collected) = done;
            while let Some(event) = rx.recv().await {
                absorb_completion(event, &mut collected, budget);
            }
            if collected.2.is_none()
                && let Some(Err(err)) = result
            {
                collected.2 = Some(err.message);
            }
            collected
        };
        // Gh #688: the same seam as capability calls; natively this gains
        // `block_in_place` on the poll path, which is a no-op on the pool
        // thread that calls this, and on wasm it is the nested executor.
        let (text, usage, failure) = lca_tools::rt::block_on(run);
        if let Some(message) = failure {
            return Err(lca_tools::CompletionError::Provider(message));
        }
        let mut slot = lock(&self.usage);
        let total = slot.get_or_insert_with(lca_protocol::Usage::default);
        total.input += usage.input;
        total.output += usage.output;
        total.cache_read += usage.cache_read;
        total.cache_write += usage.cache_write;
        total.cache_write_1h += usage.cache_write_1h;
        total.cost += usage.cost;
        total.cost_input += usage.cost_input;
        total.cost_cache_read += usage.cost_cache_read;
        total.cost_cache_write += usage.cost_cache_write;
        Ok((text, usage))
    }

    fn take_usage(&self) -> Option<lca_protocol::Usage> {
        lock(&self.usage).take()
    }

    fn summarization_budget_hint(&self) -> Option<u32> {
        self.summarization_budget()
    }

    fn set_summarization_budget_hint(&self, max_tokens: Option<u32>) {
        self.set_summarization_budget_option(max_tokens);
    }

    fn summarization_max_output(&self) -> Option<u32> {
        self.summarization_ceiling()
    }
}
