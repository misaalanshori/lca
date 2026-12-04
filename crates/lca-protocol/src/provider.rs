//! Provider-world dispatch types: the data both sides of the `provider`
//! world speak. They live with the rest of the protocol types so the
//! contract crate (and a guest depending on it) never pulls in provider
//! machinery or a channel runtime (ADR-0019).

use std::collections::BTreeMap;

use crate::message::ChatMessage;
use crate::stream::StreamEvent;
use crate::tool::ToolSpec;

/// `ModelInfo` extras keys carrying image behavior (#39). Provider
/// extensions write them from their limits table; the host reads them
/// through the tool executor's image policy — the non-structural
/// channel, so no ABI change. They live here (not in `lca-tools`, which
/// does not build for the guest target) so both delivery modes share
/// them.
pub const IMAGE_VISION_EXTRA: &str = "image.vision";
/// `WIDTHxHEIGHT:BYTES`, present only with a vendor-sourced profile.
pub const IMAGE_RESIZE_EXTRA: &str = "image.resize";
/// Cache lifetimes (`short=SEC,long=SEC`, tiers present only), carried
/// for the warming epic (gh #64); no consumer reads it yet.
pub const PROMPT_CACHE_EXTRA: &str = "prompt_cache";
/// Advertised reasoning levels (comma-joined canonical names, gh
/// #242): the picker offers this subset, in canonical order. Present
/// but empty means the model does not reason at all; absent means
/// unknown, and the picker offers everything as before.
pub const THINKING_LEVELS_EXTRA: &str = "thinking_levels";
/// Normalized quota groups for the host's quota renderer (gh #241C):
/// a JSON array of `{name, buckets: [{name, remaining 0-1,
/// reset}]}`. Written by providers whose usage is a subscription
/// picture rather than token counts; read by the generic `/usage`
/// formatter. Absent means token accounting.
pub const QUOTA_GROUPS_EXTRA: &str = "quota-groups";
/// The plan line for the quota renderer (`Name (id)`), if known.
pub const QUOTA_PLAN_EXTRA: &str = "quota-plan";
/// Why the quota picture is empty (`subscription-required` for the
/// paid-gated endpoint); the renderer degrades plainly from it.
pub const QUOTA_ERROR_EXTRA: &str = "quota-error";
/// A thinking run's replay signature on a message extras map: the
/// host's WIT bridge cannot carry `ContentBlock::Reasoning` (the
/// content-block variant has no reasoning case, frozen), so the
/// signature rides this reserved-map key instead and the guest
/// rebuilds the Reasoning block from it. Same string as the
/// `thinking-signature` stream-event kind: one vocabulary entry, two
/// channels (gh #108 pins the exact string).
pub const THINKING_SIGNATURE_EXTRA: &str = "thinking-signature";
/// How long a provider call spent *generating*, in microseconds (gh #464):
/// the span from its first text or reasoning delta to its last, stamped by
/// the consumer in `lca-core` rather than measured by whoever renders the
/// footer. Two things make that the only honest place: the interface thread
/// drains a bounded channel in a burst (so a UI-side interval measures its
/// own scheduling - the 5,263,158 tok/s receipt), and a per-call span
/// excludes a tool run between calls by construction.
///
/// Absent means "not measured" (no generation delta, a call that failed,
/// or a provider that never streamed), never "zero".
pub const GENERATION_US_EXTRA: &str = "generation_us";

/// A per-model image profile: pi's `ModelImageResizeOptions` shape.
/// `max_bytes` bounds the encoded payload. Vendor-sourced when present;
/// pi's conservative defaults fill the gaps downstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageResize {
    /// Long-edge cap in pixels.
    pub max_width: u32,
    /// Short-edge cap in pixels.
    pub max_height: u32,
    /// Encoded-payload cap in bytes.
    pub max_bytes: usize,
}

impl Default for ImageResize {
    /// Pi's conservative defaults for omitted fields (2000 by 2000
    /// pixels, 4.5 MiB encoded; JPEG quality 80 is applied at encode).
    fn default() -> Self {
        ImageResize {
            max_width: 2000,
            max_height: 2000,
            max_bytes: 4_500_000,
        }
    }
}

/// One model a provider offers (FR-PROV-2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelInfo {
    /// Provider-specific model identifier.
    pub id: String,
    /// Display name for the picker.
    pub name: String,
    /// Context window in tokens; `0` when the provider does not publish one.
    pub context_window: u32,
    /// Maximum output tokens; `0` when the provider does not publish one.
    pub max_tokens: u32,
    /// Non-structural per-model data: the ABI record carries
    /// `extras: list<extra-pair>` already (`wit/world-provider.wit`), so
    /// this is the host-side half of that field, not a new one (gh #31 -
    /// the picker's per-model provenance rides here).
    pub extras: std::collections::BTreeMap<String, String>,
}

/// One completion request as the core assembles it. Moved here from
/// `lca-provider` when the dispatch trait needed it; `lca-provider`
/// re-exports it so existing call sites do not change.
#[derive(Debug, Clone, Default)]
pub struct CompletionRequest {
    /// The resolved message list (post-compaction, post-transform).
    pub messages: Vec<ChatMessage>,
    /// Tool specs advertised to the model.
    pub tools: Vec<ToolSpec>,
    /// Model identifier.
    pub model: String,
    /// Count of leading messages the host considers the stable, cacheable
    /// prefix (FR-CACHE-5). Advisory: providers with no cache marker ignore
    /// it safely.
    pub stable_prefix: usize,
    /// Reserved map for non-structural additions.
    pub extras: BTreeMap<String, String>,
}

/// Where a provider's events go while a completion streams: channel-agnostic
/// so neither the contract crate nor a guest needs a channel runtime.
/// `push` returning `false` means the receiver is gone and the provider
/// should stop streaming (FR-CONC-3: dropping the receiver cancels).
pub trait EventSink: Send + Sync {
    /// Deliver one event; `false` = receiver gone, stop.
    fn push(&self, event: StreamEvent) -> bool;
}

/// What an identity operation did (ADR-0012). Every provider exports all
/// three functions and returns `NotSupported` where it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityOutcome {
    /// The operation ran (login stored tokens, logout cleared them).
    Ok,
    /// This provider has no such operation (ADR-0012's optional-export rule).
    NotSupported,
    /// The operation ran and failed; the string is shown to the user.
    Failed(String),
}

/// The capability surface every provider extension's transport runs on:
/// exactly what the `provider` world's `net` and `credentials` imports
/// expose, so neither delivery mode can reach a socket or a credential
/// file directly (Phase 3 exit test). The native handle implements it
/// with the shared capability engine, the WASM guest with the host's
/// imports; the trait lives here so both sides and the contract crate
/// speak one type (ADR-0019).
pub trait ProviderCap: Send + Sync {
    /// Start one HTTP request; the response body is read through
    /// `net_read_body` until it returns `None`.
    fn net_request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<u32, crate::CapabilityError>;
    /// The response's status line.
    fn net_response_status(&self, handle: u32) -> Result<u16, crate::CapabilityError>;
    /// The next body chunk; `None` at end of stream.
    fn net_read_body(
        &self,
        handle: u32,
        max: usize,
    ) -> Result<Option<Vec<u8>>, crate::CapabilityError>;
    /// The response's headers, in receive order. Default: absent, so
    /// providers that never read headers compile unchanged (gh #52's
    /// `Retry-After` producer overrides it).
    fn net_response_headers(
        &self,
        _handle: u32,
    ) -> Result<Vec<(String, String)>, crate::CapabilityError> {
        Ok(Vec::new())
    }
    /// Release the response.
    fn net_close_response(&self, handle: u32) -> Result<(), crate::CapabilityError>;
    /// Read one credential; a denial reads as absence, exactly as the
    /// capability catalog specifies.
    fn credentials_get(&self, key: &str) -> Option<String>;
    /// Store one credential in this extension's own namespace.
    fn credentials_set(&self, key: &str, value: &str) -> Result<(), crate::CapabilityError>;
    /// Delete one credential.
    fn credentials_delete(&self, key: &str) -> Result<(), crate::CapabilityError>;
    /// Read one of the extension's own resources (ADR-0030). Default:
    /// absent, so a provider with no resource bag compiles unchanged.
    fn resource_read(&self, path: &str) -> Result<Vec<u8>, crate::CapabilityError> {
        Err(crate::CapabilityError::NotFound(format!(
            "no resource `{path}`"
        )))
    }
    /// Whether the work this view runs on has been cancelled (gh #566).
    ///
    /// **Defaulted to `false` on purpose, and the default is the honest answer
    /// for a guest.** A WASM guest cannot observe a cancellation: there is no
    /// host import that carries it (adding one would be a new import in the
    /// `0.6` ABI) and a value it polled could not be acted on anyway - what
    /// stops a guest is an epoch trap, which fires at a guest code point and
    /// nowhere else. So a guest keeps this default and relies on its next host
    /// call being the boundary, while the native view overrides it with the
    /// engine's real flag.
    ///
    /// Kit code that waits between network polls needs this because a host
    /// call is not guaranteed to consult the flag: `resource_read` answers from
    /// the extension's own tree and would happily return `not found` forever
    /// (measured: a 5 s interval slept out in full, gh #566). The flag is what
    /// makes the sliced wait work natively; the host call beside it is what
    /// makes it work in a guest.
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// The loopback authorization flow, the other half of the `provider`
/// world's imports (capability catalog `oauth`): the extension builds
/// the authorization URL and PKCE challenge itself, the host owns the
/// listener (FR-PROV-3, FR-PROV-4).
pub trait OauthCap: Send + Sync {
    /// Pick a port and bind the loopback listener; returns the redirect URL
    /// and a flow handle (FR-PROV-3).
    ///
    /// `state` is the CSRF token the extension will put in the authorization
    /// URL (RFC 6749 §10.12). The host answers a loopback request only when it
    /// arrives on this flow's own `redirect_path` **and** carries this `state`
    /// (gh #629 §2): a browser's `/favicon.ico`, a second tab, or a stale
    /// flow's callback is `404` and leaves the flow waiting.
    fn oauth_begin(
        &self,
        redirect_path: &str,
        state: &str,
    ) -> Result<(String, u32), crate::CapabilityError>;
    /// Open a URL in the user's browser (best effort).
    fn oauth_open(&self, url: &str) -> Result<(), crate::CapabilityError>;
    /// Block until the callback arrives; its parsed query parameters.
    fn oauth_await(&self, handle: u32) -> Result<Vec<(String, String)>, crate::CapabilityError>;
    /// Abandon a flow and stop its listener.
    fn oauth_end(&self, handle: u32) -> Result<(), crate::CapabilityError>;
}

/// Whether a provider failure message names transient capacity (gh #202):
/// an overloaded model or status, not a refusal. The turn loop retries
/// these even when the provider marked the failure non-retryable, and
/// the wire kits mark matching mid-stream error payloads retryable at
/// the source. Spec-pinned patterns (pi `3874b3e98` narrows to the
/// capacity case); keep this the single definition - the kits cannot
/// depend on `lca-core`, so it lives here, beside the request types.
pub fn is_capacity_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("at capacity")
        || lower.contains("is at capacity")
        || lower.contains("overloaded")
        || lower.contains("529")
}

#[cfg(test)]
mod tests {
    use super::is_capacity_error;

    // Verifies: gh #202 - the spec's capacity patterns match, and
    // refusals, auth failures, and rate limits do not (capacity-only).
    #[test]
    fn capacity_patterns_match_and_only_they_do() {
        for message in [
            "Selected model is at capacity",
            "the model is at capacity, try again",
            "The engine is currently overloaded, please try again later.",
            "Overloaded",
            "provider returned HTTP 529: overloaded",
        ] {
            assert!(is_capacity_error(message), "capacity: {message}");
        }
        for message in [
            "invalid api key",
            "context length exceeded",
            "rate limit exceeded, slow down",
            "the response was not a server-sent event stream",
            "",
        ] {
            assert!(!is_capacity_error(message), "not capacity: {message}");
        }
    }
}
