//! The `js-host` extension (gh #192, ADR-0060): P0 is the pinned QuickJS
//! engine fixture only. The guest evaluates one fixed JavaScript expression
//! through `rquickjs 0.15` (bundled QuickJS-NG C) and returns its value.
//!
//! No script API, no `codemode` tool, no dynamic loader and no
//! capability grant live here yet: the component declares only the `tool`
//! world and links with every optional host capability in the denied state,
//! so the fixture proves the engine runs under the real `ExtHost` without
//! holding any host power. P1 adds the pure VM surface, P2 the `codemode`
//! tool and `tools` grant, P3 the loader and trust gate.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; that module
//! holds the allowance.

#![deny(unsafe_code)]

/// The manifest this fixture ships with.
pub const MANIFEST: &str = include_str!("../extension.toml");
/// The one probe tool this P0 component registers.
pub const TOOL_NAME: &str = "js_probe";
/// The fixed JavaScript expression the probe evaluates.
pub const PROBE_EXPRESSION: &str = "6 * 7";
/// The deterministic content the probe returns for that expression.
pub const PROBE_RESULT: &str = "quickjs result 42";

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm;
