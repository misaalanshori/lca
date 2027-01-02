//! The `lca:embed` contract and its host-backed adapters (gh #690): one WIT
//! package outside `wit/` (that directory is the published `lca:ext` ABI),
//! the event reactor every embedding component shares, and the permission,
//! network and command adapters built on it.

#![deny(unsafe_code)]

pub mod exec;
pub mod http;
pub mod permission;
pub mod reactor;
/// The plain Rust shapes of the `lca:embed` WIT types.
pub mod types;

pub use reactor::{
    Cancelled, Completion, HostIo, SiblingHandler, TurnGuard, begin_turn, cancelled, install,
    on_terminal_event, register_sibling, service_task, submit, wait_for,
};
pub use types::{Decision, Event, ExecEnd, ExecRequest, HttpHead, HttpRequest, Op, Outcome};

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code, missing_docs)] // generated bindings: the WIT file carries the docs
pub mod bindings;

#[cfg(target_arch = "wasm32")]
pub use bindings::BindingsHost;
