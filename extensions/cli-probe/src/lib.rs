//! The gh #171 CLI-world probe: a fixture extension that declares both the
//! `command` world (the registered verb name `cli-probe.probe`, and the
//! interactive slash command) and the `cli` world (the WASI command entry
//! point `lca cli-probe.probe` runs).
//!
//! Its wasm32-wasip2 component answers deterministic test modes chosen by
//! `argv[1]`:
//!
//! - `echo <words...>` (the default) - write [`argv_report`] of every argument
//!   to stdout and exit 0; proves argv boundaries and empty/space-bearing
//!   words survive.
//! - `stdin` - copy stdin to stdout until EOF and exit 0.
//! - `exit <code>` - call `wasi:cli/exit.exit-with-code`, so `lca` inherits the
//!   code.
//! - `fail` - return `err` from `wasi:cli/run` (exit 1).
//! - `trap` - hit the wasm `unreachable` instruction (a guest trap, not a
//!   host panic).
//! - `quiet` - exit 0 writing nothing (the canonical probe's deterministic call).
//!
//! The `command` world answers every slash invocation with a notice naming
//! itself, so a test can tell the CLI path (the `cli` world wins for
//! `lca <verb>`) from the interactive route (the `command` world serves `/`).
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; that module
//! holds the allowance (and nothing else in this crate does).

#![deny(unsafe_code)]

/// The manifest this probe ships with (a test keeps it in step: both worlds
/// and the `cli` capability).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The command leaf the `command` world declares: the host namespaces it as
/// `cli-probe.probe`, the registered CLI verb and slash command.
#[must_use]
pub fn command_leaf() -> lca_protocol::CommandSpec {
    lca_protocol::CommandSpec {
        name: "probe".to_string(),
        hint: "echo|stdin|exit N|fail|trap".to_string(),
        completion: lca_protocol::Completion::None,
        extras: Default::default(),
    }
}

/// The optional `cli-spec` export's declaration (gh #171 slice 3): the verb
/// leaf (`cli-probe.probe`) and the hint/description per-verb `--help` prints.
#[must_use]
pub fn cli_spec() -> lca_protocol::CliSpec {
    lca_protocol::CliSpec {
        name: "probe".to_string(),
        hint: "echo|stdin|exit N|fail|trap".to_string(),
        description: Some(
            "CLI delegation probe: echoes argv and stdin, and chooses its exit status.".to_string(),
        ),
    }
}

/// The `command` world's answer to every slash invocation. Deliberately
/// different from anything the `cli` world prints: the CLI dispatch test
/// asserts the `cli` world won, and a slash `/cli-probe.probe` still says
/// this.
#[must_use]
pub fn command_notice() -> String {
    "cli-probe command world (interactive route)".to_string()
}

/// The `echo` mode's stdout: one line per argv entry, in order, including
/// `argv[0]` (the verb) and every empty or space-bearing word.
#[must_use]
pub fn argv_report(args: &[String]) -> String {
    let mut out = format!("argc={}\n", args.len());
    for (index, arg) in args.iter().enumerate() {
        out.push_str(&format!("[{index}]={arg}\n"));
    }
    out
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm;
