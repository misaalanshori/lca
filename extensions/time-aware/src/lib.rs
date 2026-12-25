//! Experimental time awareness (gh #4): injects wall-clock time and elapsed
//! duration into the model's context, at the **end** of content only.
//!
//! Three hook worlds cooperate, matching pi-time-aware's placement while
//! keeping the extension fully sandboxed:
//!
//! * `hooks-message` appends a standard time notice to finalized messages:
//!   `\n\nTime is <datetime> (<elapsed> since session started, <elapsed> since
//!   previous message)`. Tool-result roles are left to `hooks-tool-result`
//!   (which stamps their own duration notice), so a tool result never carries
//!   two notices.
//! * `hooks-tool-result` appends the tool duration notice:
//!   `\n\nTool took <duration> to run, finished at <datetime>`. When no start
//!   was recorded (the pre hook did not run, or its state write failed) it
//!   still appends `\n\nTool duration was not measured, finished at
//!   <datetime>` rather than inventing a duration.
//! * the six-point `hooks` world's `pre-tool-use` records `call-id -> now-ms`
//!   in the extension's own state bag for the tool-result hook to consume.
//!
//! **Prefix caching.** Every notice is appended after the original text,
//! byte-for-byte unchanged as a prefix, so a provider's cached prompt prefix is
//! never rewritten or reordered (ADR-0017).
//!
//! **Where the state lives.** The state bag (`lca:host/state`, always granted)
//! is identity-scoped, persists across restarts, and is the only state a
//! multi-world guest can share: each world is its own instance with its own
//! linear memory (`InstanceCache`). Keys are hashed identifiers (FNV-1a, 16 hex
//! characters) because model-issued call ids may carry `/` and session ids are
//! not constrained to the state key charset:
//!
//! * `ta.session.<session>` - the session's first-seen timestamp (epoch ms);
//! * `ta.last.<session>` - the previous message's timestamp;
//! * `ta.tool.<session>.<call>` - one tool call's start timestamp, written by
//!   `pre-tool-use`, read and deleted by `hooks-tool-result`. The number of
//!   `ta.tool.*` keys is bounded to [`MAX_TOOL_STARTS`], newest kept, oldest
//!   pruned on write so a crashed turn cannot leak entries forever.
//!
//! `<session>` is the hash of `session-turns.session-id()` when a session is
//! attached, or the literal `none` on a host with no session (a bare test host,
//! early startup) - the documented fallback, one shared key set.
//!
//! **Failure is never the turn's problem.** A state read/write/delete failure
//! skips the affected notice (returns no replacement / an empty patch) and
//! never traps or breaks the turn. `lca:host/state.read` collapses errors into
//! `none` at the host boundary, so for a tool result an unreadable start is
//! indistinguishable from an absent one: both take the no-measurement branch.
//!
//! **Why a clock import.** Before this extension, no guest-facing clock existed
//! in `lca:host`; the additive `lca:host/clock` interface (`now-ms: func() ->
//! u64`, Unix epoch milliseconds, always granted like `log`) is that missing
//! seam (list: verifies `the_clock_interface_returns_host_epoch_milliseconds`).
//!
//! Its manifest declares the three worlds and no capabilities: the clock, the
//! state bag, and the session id are always granted, and the extension has no
//! filesystem, network, process, or UI surface.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` halves carry generated `wit-bindgen` export shims; the module
//! holds the allowance.

#![deny(unsafe_code)]

/// The manifest this form ships with (single source for tests).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// State key prefix for everything this extension stores.
pub const KEY_PREFIX: &str = "ta";

/// The fallback session tag when the host has no session attached.
pub const NO_SESSION_TAG: &str = "none";

/// Upper bound on outstanding `pre-tool-use` start entries in the state bag;
/// the oldest entries are pruned when a new start pushes the count over.
pub const MAX_TOOL_STARTS: usize = 64;

/// What the time-aware logic needs from the host.
///
/// One trait keeps the logic identical in both delivery modes and lets the
/// tests drive a deterministic clock, an in-memory state bag, and a scripted
/// session id.
pub trait Host {
    /// Milliseconds since the Unix epoch (`lca:host/clock.now-ms`).
    fn now_ms(&self) -> u64;
    /// Read a key from this extension's own state bag (`None` is absent or
    /// unreadable - the host collapses both).
    fn state_read(&self, key: &str) -> Option<Vec<u8>>;
    /// Write a key into this extension's own state bag.
    fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String>;
    /// Delete a key from this extension's own state bag (absent is success).
    fn state_delete(&self, key: &str) -> Result<(), String>;
    /// Every key in this extension's own state bag.
    fn state_keys(&self) -> Result<Vec<String>, String>;
    /// The active session's identifier (`session-turns.session-id`), if any.
    fn session_id(&self) -> Option<String>;
}

/// FNV-1a 64-bit hash: a stable, dependency-free way to turn a session id or a
/// model call id into a state-key-safe token.
pub fn fnv1a64(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The state-key token for a session: 16 hex characters of its hash, or the
/// fallback literal when the host has no session.
pub fn session_tag(session: Option<&str>) -> String {
    match session {
        Some(id) => format!("{:016x}", fnv1a64(id)),
        None => NO_SESSION_TAG.to_string(),
    }
}

/// The state key holding a session's first-seen timestamp.
pub fn session_start_key(session: Option<&str>) -> String {
    format!("{KEY_PREFIX}.session.{}", session_tag(session))
}

/// The state key holding the previous finalized message's timestamp.
pub fn last_message_key(session: Option<&str>) -> String {
    format!("{KEY_PREFIX}.last.{}", session_tag(session))
}

/// The state key holding one tool call's start timestamp.
pub fn tool_start_key(session: Option<&str>, call_id: &str) -> String {
    format!(
        "{KEY_PREFIX}.tool.{}.{:016x}",
        session_tag(session),
        fnv1a64(call_id)
    )
}

/// Parse a stored u64 timestamp. Anything unparsable reads as absent, so a
/// corrupted value can never become a fake duration.
fn parse_ms(bytes: &[u8]) -> Option<u64> {
    std::str::from_utf8(bytes).ok()?.parse::<u64>().ok()
}

/// Read and parse one timestamp key; absent or corrupt is `None`.
fn read_ms(host: &dyn Host, key: &str) -> Option<u64> {
    host.state_read(key).and_then(|bytes| parse_ms(&bytes))
}

/// Store one timestamp key as decimal ASCII bytes.
fn write_ms(host: &dyn Host, key: &str, value: u64) -> Result<(), String> {
    host.state_write(key, value.to_string().as_bytes())
}

/// Civil date from days since 1970-01-01 (Howard Hinnant's `civil_from_days`),
/// no external crate.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// Format Unix epoch milliseconds as a readable UTC timestamp:
/// `YYYY-MM-DD HH:MM:SS UTC`.
pub fn format_datetime_utc(ms: u64) -> String {
    let total_seconds = ms / 1000;
    let days = (total_seconds / 86_400) as i64;
    let seconds_of_day = total_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hours = seconds_of_day / 3_600;
    let minutes = (seconds_of_day % 3_600) / 60;
    let seconds = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02} {hours:02}:{minutes:02}:{seconds:02} UTC")
}

/// Humanize an elapsed duration in milliseconds with the compact vocabulary
/// the notices use: `45s`, `2m 5s`, `1h 3m`, `2d 4h`.
///
/// The largest two units are shown, trailing zero units dropped; fractions of
/// a second floor to whole seconds (`1500 ms` is `1s`).
pub fn humanize_elapsed(ms: u64) -> String {
    let seconds = ms / 1000;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        let remainder = seconds % 60;
        return if remainder == 0 {
            format!("{minutes}m")
        } else {
            format!("{minutes}m {remainder}s")
        };
    }
    let hours = minutes / 60;
    if hours < 24 {
        let remainder = minutes % 60;
        return if remainder == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {remainder}m")
        };
    }
    let days = hours / 24;
    let remainder = hours % 24;
    if remainder == 0 {
        format!("{days}d")
    } else {
        format!("{days}d {remainder}h")
    }
}

/// The standard time notice appended to a finalized message, or `None` when
/// the role is `tool-result` (it gets the tool-duration notice instead) or a
/// state write fails.
///
/// The first message a session sees stores the session start (both elapsed
/// durations read `0s`); every later message measures against the session start
/// and the previous message's stored timestamp, then advances that timestamp.
pub fn message_notice(host: &dyn Host, role: &str, text: &str) -> Option<String> {
    if role == "tool-result" {
        // Tool results carry the duration notice from `hooks-tool-result`;
        // stamping the standard notice here too would double-notice them.
        return None;
    }
    let now = host.now_ms();
    let session = host.session_id();
    let session = session.as_deref();
    let start_key = session_start_key(session);
    let last_key = last_message_key(session);
    let start = match read_ms(host, &start_key) {
        Some(start) => start,
        None => {
            // First sight: this message is the session start.
            if write_ms(host, &start_key, now).is_err() {
                return None;
            }
            now
        }
    };
    let previous = read_ms(host, &last_key).unwrap_or(start);
    let since_start = now.saturating_sub(start);
    let since_previous = now.saturating_sub(previous);
    // Record this message's time; a failed write skips the notice entirely so
    // the state that produced it is never left half-advanced.
    if write_ms(host, &last_key, now).is_err() {
        return None;
    }
    Some(format!(
        "{text}\n\nTime is {} ({} since session started, {} since previous message)",
        format_datetime_utc(now),
        humanize_elapsed(since_start),
        humanize_elapsed(since_previous)
    ))
}

/// Record one tool call's start time in the state bag for the matching
/// `hooks-tool-result` call. Returns whether the start was stored; a failure is
/// never fatal to the turn.
pub fn record_tool_start(host: &dyn Host, call_id: &str) -> bool {
    let now = host.now_ms();
    let session = host.session_id();
    let key = tool_start_key(session.as_deref(), call_id);
    if write_ms(host, &key, now).is_err() {
        return false;
    }
    prune_tool_starts(host);
    true
}

/// Keep the outstanding `ta.tool.*` entries bounded: when a new start pushes
/// the count over [`MAX_TOOL_STARTS`], delete the oldest by stored timestamp.
/// Best effort - a list/read/delete failure leaves the count as it was and
/// never breaks the turn.
fn prune_tool_starts(host: &dyn Host) {
    let Ok(keys) = host.state_keys() else {
        return;
    };
    let prefix = format!("{KEY_PREFIX}.tool.");
    let mut starts: Vec<(String, u64)> = keys
        .into_iter()
        .filter(|key| key.starts_with(&prefix))
        .map(|key| {
            let at = read_ms(host, &key).unwrap_or(0);
            (key, at)
        })
        .collect();
    if starts.len() <= MAX_TOOL_STARTS {
        return;
    }
    starts.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
    let excess = starts.len() - MAX_TOOL_STARTS;
    for (key, _) in starts.into_iter().take(excess) {
        let _ = host.state_delete(&key);
    }
}

/// The tool-result notice for one call, appended to the original content as an
/// intact byte prefix, or `None` when a state delete fails (the notice is
/// skipped rather than emitted over stale state).
///
/// A recorded start yields `\n\nTool took <duration> to run, finished at
/// <datetime>` and consumes the entry; a missing start yields `\n\nTool
/// duration was not measured, finished at <datetime>` - no invented duration.
pub fn tool_result_content(
    host: &dyn Host,
    call_id: &str,
    content: Option<&str>,
) -> Option<String> {
    let now = host.now_ms();
    let session = host.session_id();
    let key = tool_start_key(session.as_deref(), call_id);
    let start = read_ms(host, &key);
    if start.is_some() && host.state_delete(&key).is_err() {
        return None;
    }
    let datetime = format_datetime_utc(now);
    let notice = match start {
        Some(start) => format!(
            "Tool took {} to run, finished at {datetime}",
            humanize_elapsed(now.saturating_sub(start))
        ),
        None => format!("Tool duration was not measured, finished at {datetime}"),
    };
    let original = content.unwrap_or("");
    Some(format!("{original}\n\n{notice}"))
}

/// The host's wall clock in Unix epoch milliseconds, for the native delivery
/// mode. A system clock set before 1970 answers `0` rather than wrapping.
#[cfg(not(target_arch = "wasm32"))]
pub fn system_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Native delivery mode
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::sync::Arc;

    use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
    use lca_protocol::{DispatchError, HookAction, PostToolObservation, ToolCall, ToolResult};

    use super::{Host, message_notice, record_tool_start, system_now_ms, tool_result_content};

    /// The capability engine viewed through the time-aware extension's own
    /// [`Host`] seam.
    struct NativeHost<'a> {
        cap: &'a lca_tools::Capabilities,
    }

    impl Host for NativeHost<'_> {
        fn now_ms(&self) -> u64 {
            system_now_ms()
        }

        fn state_read(&self, key: &str) -> Option<Vec<u8>> {
            // The host boundary collapses read errors to absent, matching the
            // WIT import's `option<list<u8>>` contract.
            self.cap.state_read(key).ok().flatten()
        }

        fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String> {
            self.cap
                .state_write(key, value)
                .map_err(|err| err.to_string())
        }

        fn state_delete(&self, key: &str) -> Result<(), String> {
            self.cap.state_delete(key).map_err(|err| err.to_string())
        }

        fn state_keys(&self) -> Result<Vec<String>, String> {
            self.cap
                .state_list()
                .map(|entries| entries.into_iter().map(|(key, _)| key).collect())
                .map_err(|err| err.to_string())
        }

        fn session_id(&self) -> Option<String> {
            self.cap.current_session_id()
        }
    }

    /// The native handle, linked exactly like a WASM one (ADR-0019).
    pub struct TimeAware {
        cap: Arc<lca_tools::Capabilities>,
    }

    impl TimeAware {
        /// Build from the capability engine (no manifest grants are needed;
        /// the state bag and clock are always granted).
        pub fn new(cap: Arc<lca_tools::Capabilities>) -> TimeAware {
            TimeAware { cap }
        }

        fn host(&self) -> NativeHost<'_> {
            NativeHost {
                cap: self.cap.as_ref(),
            }
        }
    }

    impl ExtensionDispatch for TimeAware {
        fn name(&self) -> &str {
            "time-aware"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::Hooks, World::HooksMessage, World::HooksToolResult]
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "tool",
            })
        }

        fn execute_tool<'a>(
            &'a self,
            _call: &'a ToolCall,
        ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: self.name().to_string(),
                world: "tool",
            })))
        }

        fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
            Ok(Vec::new())
        }

        fn invoke_command(
            &self,
            _name: &str,
            _argument: &str,
        ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
            Ok(vec![lca_protocol::CommandEffect::None])
        }

        fn on_pre_tool_use<'a>(
            &'a self,
            call: &'a ToolCall,
        ) -> DispatchFuture<'a, Result<HookAction, DispatchError>> {
            let _ = record_tool_start(&self.host(), &call.call_id);
            Box::pin(std::future::ready(Ok(HookAction::Allow)))
        }

        fn on_post_tool_use<'a>(
            &'a self,
            _observation: &'a PostToolObservation,
        ) -> DispatchFuture<'a, Result<(), DispatchError>> {
            Box::pin(std::future::ready(Ok(())))
        }

        fn on_message_end<'a>(
            &'a self,
            role: &'a str,
            text: &'a str,
        ) -> DispatchFuture<'a, Result<Option<String>, DispatchError>> {
            let replacement = message_notice(&self.host(), role, text);
            Box::pin(std::future::ready(Ok(replacement)))
        }

        fn on_tool_result<'a>(
            &'a self,
            call: &'a ToolCall,
            result: &'a ToolResult,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResultPatch, DispatchError>> {
            let patch = tool_result_content(&self.host(), &call.call_id, Some(&result.content));
            Box::pin(std::future::ready(Ok(lca_protocol::ToolResultPatch {
                content: patch,
                is_error: None,
            })))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::TimeAware;

// ---------------------------------------------------------------------------
// WASM delivery mode: three worlds, one component.
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_hooks {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "hooks",
        export_macro_name: "export_time_aware_hooks",
        with: {
            "lca:host/ui-dialogs@0.7.0": generate,
            "lca:host/log@0.7.0": generate,
            "lca:host/fs@0.7.0": generate,
            "lca:host/session-turns@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
            "lca:host/clock@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
            "lca:host/trust@0.7.0": generate,
    },
    });

    use exports::lca::ext::hook_attention_required::Guest as AttentionGuest;
    use exports::lca::ext::hook_post_tool_use::Guest as PostToolGuest;
    use exports::lca::ext::hook_post_turn_end::Guest as PostTurnGuest;
    use exports::lca::ext::hook_pre_tool_use::{Action, Guest as PreToolGuest, ToolCall};
    use exports::lca::ext::hook_pre_turn::Guest as PreTurnGuest;
    use exports::lca::ext::hook_session_close::Guest as CloseGuest;
    use lca::host::{clock, session_turns, state};

    fn state_error(err: state::Error) -> String {
        match err {
            state::Error::Invalid(detail) => format!("invalid: {detail}"),
            state::Error::Permission(detail) => format!("permission: {detail}"),
            state::Error::Io(detail) => format!("io: {detail}"),
        }
    }

    struct WasmHost;

    impl super::Host for WasmHost {
        fn now_ms(&self) -> u64 {
            clock::now_ms()
        }

        fn state_read(&self, key: &str) -> Option<Vec<u8>> {
            state::read(key)
        }

        fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String> {
            state::write(key, value).map_err(state_error)
        }

        fn state_delete(&self, key: &str) -> Result<(), String> {
            state::delete(key).map_err(state_error)
        }

        fn state_keys(&self) -> Result<Vec<String>, String> {
            state::list_keys()
                .map(|entries| entries.into_iter().map(|entry| entry.key).collect())
                .map_err(state_error)
        }

        fn session_id(&self) -> Option<String> {
            session_turns::session_id()
        }
    }

    pub struct TimeAwareHooks;

    impl PreTurnGuest for TimeAwareHooks {
        fn on_pre_turn(_prompt: String) -> Option<String> {
            None
        }
    }

    impl PreToolGuest for TimeAwareHooks {
        fn on_pre_tool_use(call: ToolCall) -> Action {
            // Record the start; the tool-result world reads it back from the
            // shared state bag. A failure is not the turn's problem.
            let _ = super::record_tool_start(&WasmHost, &call.call_id);
            Action::Allow
        }
    }

    impl PostToolGuest for TimeAwareHooks {
        fn on_post_tool_use(
            _call: exports::lca::ext::hook_post_tool_use::ToolCall,
            _outcome: exports::lca::ext::hook_post_tool_use::ToolResult,
        ) {
        }
    }

    impl PostTurnGuest for TimeAwareHooks {
        fn on_post_turn_end(_status: exports::lca::ext::hook_post_turn_end::TurnStatus) {}
    }

    impl AttentionGuest for TimeAwareHooks {
        fn on_attention_required(_reason: String) {}
    }

    impl CloseGuest for TimeAwareHooks {
        fn on_session_close() {}
    }

    export_time_aware_hooks!(TimeAwareHooks);
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_message {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "hooks-message",
        export_macro_name: "export_time_aware_message",
        with: {
            "lca:host/log@0.7.0": generate,
            "lca:host/clock@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
            "lca:host/session-turns@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
        },
    });

    use exports::lca::ext::hook_message_end::{Guest, MessageEndResult};
    use lca::host::{clock, session_turns, state};

    fn state_error(err: state::Error) -> String {
        match err {
            state::Error::Invalid(detail) => format!("invalid: {detail}"),
            state::Error::Permission(detail) => format!("permission: {detail}"),
            state::Error::Io(detail) => format!("io: {detail}"),
        }
    }

    struct WasmHost;

    impl super::Host for WasmHost {
        fn now_ms(&self) -> u64 {
            clock::now_ms()
        }

        fn state_read(&self, key: &str) -> Option<Vec<u8>> {
            state::read(key)
        }

        fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String> {
            state::write(key, value).map_err(state_error)
        }

        fn state_delete(&self, key: &str) -> Result<(), String> {
            state::delete(key).map_err(state_error)
        }

        fn state_keys(&self) -> Result<Vec<String>, String> {
            state::list_keys()
                .map(|entries| entries.into_iter().map(|entry| entry.key).collect())
                .map_err(state_error)
        }

        fn session_id(&self) -> Option<String> {
            session_turns::session_id()
        }
    }

    pub struct TimeAwareMessage;

    impl Guest for TimeAwareMessage {
        fn on_message_end(role: String, text: String) -> MessageEndResult {
            MessageEndResult {
                replacement: super::message_notice(&WasmHost, &role, &text),
            }
        }
    }

    export_time_aware_message!(TimeAwareMessage);
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_tool_result {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "hooks-tool-result",
        export_macro_name: "export_time_aware_tool_result",
        with: {
            "lca:host/log@0.7.0": generate,
            "lca:host/state@0.7.0": generate,
            "lca:host/clock@0.7.0": generate,
            "lca:host/session-turns@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
        },
    });

    use exports::lca::ext::hook_tool_result::{Guest, ToolCall, ToolResult, ToolResultPatch};
    use lca::host::{clock, session_turns, state};

    fn state_error(err: state::Error) -> String {
        match err {
            state::Error::Invalid(detail) => format!("invalid: {detail}"),
            state::Error::Permission(detail) => format!("permission: {detail}"),
            state::Error::Io(detail) => format!("io: {detail}"),
        }
    }

    struct WasmHost;

    impl super::Host for WasmHost {
        fn now_ms(&self) -> u64 {
            clock::now_ms()
        }

        fn state_read(&self, key: &str) -> Option<Vec<u8>> {
            state::read(key)
        }

        fn state_write(&self, key: &str, value: &[u8]) -> Result<(), String> {
            state::write(key, value).map_err(state_error)
        }

        fn state_delete(&self, key: &str) -> Result<(), String> {
            state::delete(key).map_err(state_error)
        }

        fn state_keys(&self) -> Result<Vec<String>, String> {
            state::list_keys()
                .map(|entries| entries.into_iter().map(|entry| entry.key).collect())
                .map_err(state_error)
        }

        fn session_id(&self) -> Option<String> {
            session_turns::session_id()
        }
    }

    pub struct TimeAwareToolResult;

    impl Guest for TimeAwareToolResult {
        fn on_tool_result(call: ToolCall, outcome: ToolResult) -> ToolResultPatch {
            let content =
                super::tool_result_content(&WasmHost, &call.call_id, outcome.content.as_deref());
            ToolResultPatch {
                content,
                is_error: None,
            }
        }
    }

    export_time_aware_tool_result!(TimeAwareToolResult);
}
