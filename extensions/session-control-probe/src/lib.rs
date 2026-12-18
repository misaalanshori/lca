//! The gh #135 session-control probe: a fixture extension that declares the
//! `command` world (the registered verb name `session-control-probe.probe` and
//! the interactive slash command) and opts into the `session-control` world
//! with `[capabilities.session-control]`.
//!
//! Its command takes a mode:
//!
//! - `info` (the default) - call `get-session-info` and render every field.
//! - `submit <text>` - call `submit-prompt` with the text (default `probe
//!   prompt` when empty) and report the result.
//! - `abort` - call `abort-turn` and report the result.
//! - `switch <id>` - call `switch-session` and report the result.
//! - `all [text] [id]` - call all four and report each answer.
//!
//! Every refusal is reported with its WIT error case name (`not-granted`,
//! `invalid`, `io`) so a test can see the host's answer without the guest
//! trapping.

#![deny(unsafe_code)]

/// The manifest this probe ships with (a test keeps it in step: both worlds
/// and the `session-control` capability).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The command leaf the `command` world declares: the host namespaces it as
/// `session-control-probe.probe`, the registered CLI verb and slash command.
#[must_use]
pub fn command_leaf() -> lca_protocol::CommandSpec {
    lca_protocol::CommandSpec {
        name: "probe".to_string(),
        hint: "info|submit <text>|abort|switch <id>|all [text] [id]".to_string(),
        completion: lca_protocol::Completion::None,
        extras: Default::default(),
    }
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm;
