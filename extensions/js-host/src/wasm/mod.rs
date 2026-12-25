//! The `wasm32-wasip2` delivery for js-host (gh #192): the `tool` world's
//! `codemode` tool, the `tool-catalog` JS-extension suite, the `/js` command
//! world, and the `hooks` world - plus the shared dynamic loader and host
//! bridge they all use.
//!
//! # Unsafe-code exemption
//!
//! The child modules carry generated `wit-bindgen` export shims; the allowance
//! lives on the module, and nothing hand-written here uses unsafe code.

#![allow(unsafe_code)]

/// QuickJS heap limit inside the host's 512 MiB linear-memory ceiling.
pub(crate) const QUICKJS_HEAP_BYTES: usize = 256 * 1024 * 1024;
/// Stack guard so deep recursion throws a catchable RangeError before wasm traps.
pub(crate) const QUICKJS_STACK_BYTES: usize = 512 * 1024;
/// Clock checks happen every N interrupt polls (QuickJS polls every 10,000 opcodes).
pub(crate) const POLLS_PER_CLOCK_CHECK: u32 = 32;
/// Deterministic guest CPU budget in QuickJS interrupt polls (10,000 bytecodes
/// each). Measured on the P1 fixture: ~570k host fuel per poll, so 1,000 polls
/// (~570M fuel) interrupt an infinite loop below the manifest's 1e9 fuel cap
/// before the host can trap and disable the extension.
pub(crate) const POLL_BUDGET: u32 = 1000;

pub(crate) mod bridge;
pub(crate) mod catalog;
pub(crate) mod command;
pub(crate) mod factory_prelude;
pub(crate) mod hooks;
pub(crate) mod loader;
pub(crate) mod tool;
