//! Browser mirror of the session screen over `serve-http` and the
//! `/webcontrol.settings` command over host dialogs (gh #168).
//!
//! One extension serves two worlds plus the shared host imports:
//!
//! - `serve-http`: the host listener calls in for the embedded page, the
//!   polled frame JSON, and the key POST endpoint.
//! - `command`: `/webcontrol.settings` shows and changes the persisted
//!   settings through host dialogs; it never asks for a password in the TUI.
//! - `screen`: the host capability import the page's frame and keys read and
//!   write through; the extension itself binds no socket and holds no frame
//!   state, so a session switch or reload lands on the next poll.
//! - `state`/`credentials`/`clock`: persisted settings JSON, the salted
//!   password hash and session token, and the clock mixed into session tokens.
//!
//! The page polls because the serve-http world answers one request with one
//! response and refuses WebSocket upgrades (ADR-0049); the frame rows carry
//! their ANSI SGR so the inline renderer keeps the interface's colours. The
//! page is fully self-contained; the toolbar reads/writes persisted settings
//! and server-side view-only refuses key POSTs; optional password auth gates
//! the mirror routes with an HttpOnly SameSite=Strict session cookie.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; that module
//! alone holds the allowance.

#![deny(unsafe_code)]

pub mod assets;
pub mod command;
pub mod http;
pub mod settings;

pub use http::{
    Backend, FRAME_PATH, Frame, HttpResponse, KEY_PATH, LOGIN_PATH, LOGOUT_PATH,
    MAX_KEY_BODY_BYTES, POLL_MS, SETTINGS_PATH, ScreenAccess, ScreenError, handle_http,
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
        credentials: true,
        ..Default::default()
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
pub use native::{NativeServeHttpMount, Webcontrol};

#[cfg(target_arch = "wasm32")]
mod wasm_ext;
