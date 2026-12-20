//! Visual Kanban board plus a compact tool (`gh #364`).
//!
//! One extension serves two worlds from one component:
//!
//! - `tool`: the `kanban` tool with one action per call
//!   (`create | update | move | delete | list | search`).
//! - `serve-http`: the host listener calls in for the embedded single-page
//!   board and its JSON API.
//!
//! Both worlds share [`board`] (schema, storage, actions) and write the board
//! to `.lca/kanban/board.json` inside the workspace through the granted `fs`
//! scope. The page polls the API every two seconds because the serve-http
//! world answers one request with one response and cannot stream SSE or
//! WebSocket frames.
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; that module
//! alone holds the allowance.

#![deny(unsafe_code)]

pub mod board;
pub mod http;

mod assets;

pub use board::{
    BOARD_PATH, DEFAULT_COLUMNS, KanbanAction, KanbanFs, Priority, run_action, validate_board_path,
};
pub use http::{API_PATH, HttpResponse, POLL_MS, handle_http};

/// The manifest this form ships with (a test keeps it in step).
pub const MANIFEST: &str = include_str!("../extension.toml");

/// The grants the manifest declares: read-write on the workspace and the
/// serve-http route on the host listener.
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
#[allow(clippy::expect_used)] // the extension's own literal manifest values are valid by construction.
pub fn manifest_grants() -> lca_tools::CapabilityGrants {
    lca_tools::CapabilityGrants {
        fs: vec![
            lca_permissions::ScopeGrant::parse("workspace", lca_permissions::FsMode::ReadWrite)
                .expect("the manifest's own workspace scope parses"),
        ],
        fs_declared: true,
        serve_http: Some(
            lca_permissions::ServeHttpSettings::parse("/", false)
                .expect("the manifest's own serve-http settings parse"),
        ),
        ..Default::default()
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[cfg(not(target_arch = "wasm32"))]
pub use native::Webkanban;

#[cfg(target_arch = "wasm32")]
mod wasm_ext;
