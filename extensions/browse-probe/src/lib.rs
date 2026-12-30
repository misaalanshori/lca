//! The gh #771 browse probe: a fixture extension that exports one `tool-catalog`
//! tool and opts into the `browse` world with `[capabilities.browse]`.
//!
//! Its tool takes a JSON argument selecting a mode:
//!
//! - `info` (the default) - report readiness without touching the network.
//! - `open <url>` - call `open-visit` and report the visit id or the refusal.
//! - `fetch <url>` - open a visit, start a GET, wait for it, and report the
//!   status and body.
//! - `start <url>` - open a visit and start a GET without waiting (used by the
//!   crash and close rows); reports the ids.
//! - `crash` - trap, so the host's crash path resets the browse table.

#![deny(unsafe_code)]

/// The manifest this probe ships with.
pub const MANIFEST: &str = include_str!("../extension.toml");

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm;
