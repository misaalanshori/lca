//! The headless agent as a `wasm32-wasip2` component behind `lca:embed`
//! (gh #690, FR-WEB-1, NFR-11).
//!
//! [`session`] is target-independent: it opens a session through `lca-sdk`'s
//! host setup, runs numbered turns and emits the `docs/headless.md` stream.
//! The wasm-only `component` and `bindings` modules are the exported
//! `lca:embed/session` interface and the generated world glue.

#![deny(unsafe_code)]
// The crate is a library with generated binding fields; docs live in the WIT.
#![allow(missing_docs)] // generated bindings and pub(crate) helpers carry their own docs

pub mod session;

/// The `lca:embed` test provider (gh #690), enabled only by its feature.
#[cfg(feature = "scripted-provider")]
pub mod scripted;

/// The host-side receipts need a non-wasm build to read.
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
pub mod bindings;

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
pub mod component;
