//! The `js-host` extension (gh #192, ADR-0060). P0 proved the pinned QuickJS
//! engine fixture; P1 adds the pure VM surface: a script runs as the body of
//! an `async` function in one fresh QuickJS runtime/context per call, with
//! `text()`, `console.*`, `exit()`, deterministic script errors, an in-VM
//! interrupt/timeout, a 256 MiB heap limit, output/source caps and pi-style
//! output framing.
//!
//! No host capability is granted: the component declares only the `tool`
//! world with no `[capabilities.*]` table and imports no `lca:host/*`
//! interface. `js_probe` with no `code` keeps the deterministic P0 expression
//! call; `js_probe` with `{"code": "..."}` runs the P1 VM. P2 adds the
//! `codemode` tool, `tools` grant, store/load and images; P3 the loader and
//! trust gate.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; that module
//! holds the allowance.

#![deny(unsafe_code)]

/// The manifest this fixture ships with.
pub const MANIFEST: &str = include_str!("../extension.toml");
/// The one probe tool this component registers.
pub const TOOL_NAME: &str = "js_probe";
/// The fixed JavaScript expression the P0 probe evaluates.
pub const PROBE_EXPRESSION: &str = "6 * 7";
/// The deterministic content the P0 probe returns for that expression.
pub const PROBE_RESULT: &str = "quickjs result 42";

pub mod script;
pub use script::{
    CHARS_PER_TOKEN, DEFAULT_MAX_OUTPUT_TOKENS, DEFAULT_TIMEOUT_MS, MAX_OUTPUT_CHARS,
    MAX_OUTPUT_ITEMS, MAX_SAFE_INTEGER, MAX_SOURCE_BYTES, MAX_TIMEOUT_MS, OPTIONS_PREFIX,
    ParsedScript, ScriptOptions, frame_script_output, parse_script_source, truncate_output,
};

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm;
