//! Single-turn maximum reasoning via the `ultrathink` magic keyword
//! (gh #198): a standalone lowercase `ultrathink` in prompt prose
//! boosts that turn's reasoning effort to max, and the session's
//! persistent default never moves.
//!
//! Why an extension and not core: changing effort between turns
//! busts prompt-cache affinity on several providers, so the spike
//! stays opt-in — users who never install this never pay it.
//!
//! Gh #634 made the hook real: `hook-pre-turn` now carries the turn's prompt and
//! answers the reasoning effort that turn runs at, so this extension returns
//! `max` when the keyword is there and `none` otherwise. The override is per turn
//! and never moves the session's level - which is the whole reason the feature is
//! an extension rather than core behavior (an install without it sends exactly
//! the bytes it sent before).
//!
//! Known limit, stated rather than papered over: the transcript's footer shows
//! the **session's** level, so a boosted turn has no visible cue. A status-line
//! indicator needs the `ui` world's render half and is not part of this contract;
//! the manifest therefore no longer claims a region it never draws.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the
//! module holds the allowance.

#![deny(unsafe_code)]

/// The manifest this form ships with (a test keeps the worlds and
/// regions in step with it).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The magic word: standalone and lowercase only.
pub const KEYWORD: &str = "ultrathink";

/// The level a triggering turn runs at: the top of the vocabulary, and the one
/// `[thinking.budgets]` already resolves a budget for.
pub const BOOST_LEVEL: &str = "max";

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// A fence line: up to three spaces of indent, then a run of at least three
/// backticks or tildes. Hands back the fence character and the run length, which
/// is what pairs an opener with its closer.
fn fence(line: &[u8]) -> Option<(u8, usize, usize)> {
    let indent = line.iter().take_while(|byte| **byte == b' ').count();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let character = *rest.first()?;
    if character != b'`' && character != b'~' {
        return None;
    }
    let run = rest.iter().take_while(|byte| **byte == character).count();
    (run >= 3).then_some((character, run, indent))
}

/// Whether the prompt asks for a single-turn max-effort boost: the
/// standalone lowercase word `ultrathink` in prose. Fenced code
/// blocks and inline backtick spans never trigger; an unclosed fence
/// fails quiet (a missed boost beats a cache-busting false boost).
///
/// Gh #634: a fence is **any** run of three or more backticks **or** tildes, at
/// the opener's own length or longer, and only the same character closes it.
/// Before this, `~~~` opened nothing (so its contents were prose and could fire
/// the boost inside a code block) and a four-backtick fence was closed by the
/// three-backtick line inside it (so everything after that line was read as
/// prose). Both are the same defect: the scanner tracked "inside a fence" as a
/// boolean instead of the delimiter that opened it.
pub fn should_boost(prompt: &str) -> bool {
    let bytes = prompt.as_bytes();
    let mut line_start = 0;
    // The open fence's `(character, run length)`; `None` is prose.
    let mut open: Option<(u8, usize)> = None;
    while line_start <= bytes.len() {
        let line_end = bytes[line_start..]
            .iter()
            .position(|&byte| byte == b'\n')
            .map(|offset| line_start + offset)
            .unwrap_or(bytes.len());
        let line = &bytes[line_start..line_end];
        if let Some((character, run, indent)) = fence(line) {
            match open {
                // An opener: its info string (`~~~rust`, ```` ```md ````) is the
                // rest of the line and says nothing about the delimiter.
                None => open = Some((character, run)),
                // A closer: same character, at least as long, and carrying
                // nothing else. Anything else is content *inside* the fence.
                Some((open_character, open_run)) => {
                    let trailing = &line[indent + run..];
                    if character == open_character
                        && run >= open_run
                        && trim_ascii_start(trailing).is_empty()
                    {
                        open = None;
                    }
                }
            }
        } else if open.is_none() && line_contains_keyword(line) {
            return true;
        }
        line_start = line_end + 1;
    }
    false
}

fn trim_ascii_start(line: &[u8]) -> &[u8] {
    let mut rest = line;
    while matches!(rest.first(), Some(byte) if byte.is_ascii_whitespace()) {
        rest = &rest[1..];
    }
    rest
}

/// One line's prose with inline-code spans cut out, scanned for the
/// standalone keyword. A lone backtick past the last pair leaves the
/// tail out (unclosed inline code reads as code).
fn line_contains_keyword(line: &[u8]) -> bool {
    let keyword = KEYWORD.as_bytes();
    let mut index = 0;
    while index < line.len() {
        if line[index] == b'`' {
            let rest = &line[index + 1..];
            let Some(close) = rest.iter().position(|&byte| byte == b'`') else {
                return false;
            };
            index += close + 2;
            continue;
        }
        if line[index..].starts_with(keyword) {
            let before = index.checked_sub(1).map(|at| line[at]);
            let after = line.get(index + keyword.len()).copied();
            let bounded = before.is_none_or(|byte| !is_word_byte(byte))
                && after.is_none_or(|byte| !is_word_byte(byte));
            if bounded {
                return true;
            }
        }
        index += 1;
    }
    false
}

// ---------------------------------------------------------------------------
// Native delivery mode
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::sync::Arc;

    use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
    use lca_protocol::DispatchError;

    /// The native handle. `on-pre-turn` is observe-only under ABI 0.6
    /// (it receives no prompt and returns no override), so the hook
    /// body is a pass-through: when #45 lands, it calls
    /// [`crate::should_boost`] on the turn's prompt and returns the max
    /// override for that turn only.
    pub struct Ultrathink {
        _cap: Arc<lca_tools::Capabilities>,
    }

    impl Ultrathink {
        /// Build from the engine (no capabilities needed: zero
        /// network, zero filesystem, zero daemons).
        pub fn new(cap: Arc<lca_tools::Capabilities>) -> Ultrathink {
            Ultrathink { _cap: cap }
        }
    }

    impl ExtensionDispatch for Ultrathink {
        fn name(&self) -> &str {
            "ultrathink"
        }

        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }

        fn worlds(&self) -> Vec<World> {
            vec![World::Hooks]
        }

        /// Gh #198/gh #634: the turn's own prompt, and the one thing this
        /// extension changes about it - the effort that turn runs at. `max` is
        /// the top of the vocabulary, and the level `[thinking.budgets]` already
        /// resolves a budget for.
        fn on_pre_turn(
            &self,
            prompt: &str,
        ) -> DispatchFuture<'static, Result<Option<String>, DispatchError>> {
            let boosted = crate::should_boost(prompt).then(|| crate::BOOST_LEVEL.to_string());
            Box::pin(std::future::ready(Ok(boosted)))
        }

        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Err(DispatchError::MissingWorld {
                extension: "ultrathink".to_string(),
                world: "tool",
            })
        }

        fn execute_tool<'a>(
            &'a self,
            _call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "ultrathink".to_string(),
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

        fn transform_messages(
            &self,
            _messages: Vec<lca_protocol::ChatMessage>,
        ) -> DispatchFuture<
            'static,
            Result<Result<Vec<lca_protocol::ChatMessage>, String>, DispatchError>,
        > {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: "ultrathink".to_string(),
                world: "context-transform",
            })))
        }

        fn on_pre_tool_use<'a>(
            &'a self,
            _call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::HookAction, DispatchError>> {
            Box::pin(std::future::ready(Ok(lca_protocol::HookAction::Allow)))
        }

        fn on_post_tool_use<'a>(
            &'a self,
            _observation: &'a lca_protocol::PostToolObservation,
        ) -> DispatchFuture<'a, Result<(), DispatchError>> {
            Box::pin(std::future::ready(Ok(())))
        }

        fn on_post_turn_end(
            &self,
            _status: lca_protocol::TurnStatus,
        ) -> DispatchFuture<'static, Result<(), DispatchError>> {
            Box::pin(std::future::ready(Ok(())))
        }

        fn on_attention_required<'a>(
            &'a self,
            _reason: &'a str,
        ) -> DispatchFuture<'a, Result<(), DispatchError>> {
            Box::pin(std::future::ready(Ok(())))
        }

        fn on_session_close(&self) -> DispatchFuture<'static, Result<(), DispatchError>> {
            Box::pin(std::future::ready(Ok(())))
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::Ultrathink;

// ---------------------------------------------------------------------------
// WASM delivery mode: the observe-only hooks world
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "hooks",
        export_macro_name: "export_ultrathink",
        with: {
            "lca:host/ui-dialogs@0.7.0": generate,
            // Gh #224: the hooks world gained these three imports (additive).
            "lca:host/log@0.7.0": generate,
            "lca:host/fs@0.7.0": generate,
            "lca:host/session-turns@0.7.0": generate,
            "lca:host/types@0.7.0": generate,
            // Gh #4: the clock and the extension's own state bag (additive).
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

    pub struct UltrathinkWasm;

    impl PreTurnGuest for UltrathinkWasm {
        /// The same answer the native half gives, from the same rule: a
        /// triggering prompt boosts this turn to max, everything else keeps the
        /// session's level.
        fn on_pre_turn(prompt: String) -> Option<String> {
            super::should_boost(&prompt).then(|| super::BOOST_LEVEL.to_string())
        }
    }

    impl PreToolGuest for UltrathinkWasm {
        fn on_pre_tool_use(_call: ToolCall) -> Action {
            Action::Allow
        }
    }

    impl PostToolGuest for UltrathinkWasm {
        fn on_post_tool_use(
            _call: exports::lca::ext::hook_post_tool_use::ToolCall,
            _outcome: exports::lca::ext::hook_post_tool_use::ToolResult,
        ) {
        }
    }

    impl PostTurnGuest for UltrathinkWasm {
        // Gh #149: the turn-end vocabulary is a two-case enum.
        fn on_post_turn_end(_status: exports::lca::ext::hook_post_turn_end::TurnStatus) {}
    }

    impl AttentionGuest for UltrathinkWasm {
        fn on_attention_required(_reason: String) {}
    }

    impl CloseGuest for UltrathinkWasm {
        fn on_session_close() {}
    }

    export_ultrathink!(UltrathinkWasm);
}
