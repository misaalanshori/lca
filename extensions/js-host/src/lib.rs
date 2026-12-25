//! The `js-host` extension (gh #192, ADR-0060). A script runs as the body of
//! an `async` function in one fresh QuickJS runtime/context per call, with
//! `text()`, `console.*`, `image()`, `store()`/`load()`, `tools.<name>()`
//! nested dispatch, `searchTools`/`describeTool`/`ALL_TOOLS`, `exit()`, an
//! in-VM interrupt/timeout, a 256 MiB heap limit, output/source caps and
//! pi-style output framing.
//!
//! The component is a `tool`-world guest whose manifest grants only
//! `[capabilities.tools]`: the only way out is the host's `lca:host/tools`
//! orchestrator, so every nested call goes through the turn's real callable
//! gate, hooks, permissions, depth cap and `<parent>/<n>` ids. `store`/`load`
//! use the extension's own always-granted `state` bag, keyed by the
//! `session-turns` session id. `codemode` with no `code` keeps the
//! deterministic P0 engine probe; with `{"code": "..."}` it runs the script.
//! P3 (dynamic loader/trust/commands) is still unbuilt.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; that module
//! holds the allowance.

#![deny(unsafe_code)]

/// The manifest this fixture ships with.
pub const MANIFEST: &str = include_str!("../extension.toml");
/// The one tool this component registers.
pub const TOOL_NAME: &str = "codemode";
/// The fixed JavaScript expression the P0 probe evaluates.
pub const PROBE_EXPRESSION: &str = "6 * 7";
/// The deterministic content the P0 probe returns for that expression.
pub const PROBE_RESULT: &str = "quickjs result 42";

pub mod factory;
pub mod script;
pub use script::{
    CHARS_PER_TOKEN, DEFAULT_MAX_OUTPUT_TOKENS, DEFAULT_TIMEOUT_MS, MAX_NESTED_CALLS,
    MAX_OUTPUT_CHARS, MAX_OUTPUT_ITEMS, MAX_SAFE_INTEGER, MAX_SOURCE_BYTES, MAX_STORE_TOTAL_CHARS,
    MAX_STORE_VALUE_CHARS, MAX_TIMEOUT_MS, NestedCallSummary, OPTIONS_PREFIX, ParsedScript,
    ScriptImage, ScriptOptions, apply_store_writes, decode_image_base64, decode_store_document,
    frame_script_output, parse_script_source, store_snapshot_json, store_state_key,
    truncate_output,
};

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm;
