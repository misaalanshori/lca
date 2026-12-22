//! Browser mirror of the session screen over `serve-http` (gh #168).
//!
//! One extension serves one world plus two host imports:
//!
//! - `serve-http`: the host listener calls in for the embedded page, the
//!   polled frame JSON, and the key POST endpoint.
//! - `screen`: the host capability import the page's frame and keys read and
//!   write through; the extension itself binds no socket and holds no frame
//!   state, so a session switch or reload lands on the next poll.
//!
//! The page polls because the serve-http world answers one request with one
//! response and refuses WebSocket upgrades (ADR-0049); the frame rows carry
//! their ANSI SGR so the inline renderer keeps the interface's colours. The
//! page is fully self-contained and the Termux-style key bar has a view-only
//! toggle that stops every key POST.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; that module
//! alone holds the allowance.

#![deny(unsafe_code)]

pub mod assets;
pub mod http;

pub use http::{
    FRAME_PATH, Frame, HttpResponse, KEY_PATH, MAX_KEY_BODY_BYTES, POLL_MS, ScreenAccess,
    ScreenError, handle_http,
};

/// The manifest this form ships with (a test keeps it in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The grants the manifest declares: serve the mirror on the host listener and
/// read the rendered screen/send keys through the host's screen seam.
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
#[allow(clippy::expect_used)] // the extension's own literal manifest values are valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        serve_http: Some(
            lca_permissions::ServeHttpSettings::parse("/", false)
                .expect("the manifest's own serve-http settings parse"),
        ),
        screen: true,
        ..Default::default()
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
pub use native::{NativeServeHttpMount, Webcontrol};

#[cfg(target_arch = "wasm32")]
mod wasm_ext;
