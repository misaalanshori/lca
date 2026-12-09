//! The MCP wire kit, re-exported from `lca_protocol::mcp` (gh #645 phase 2).
//!
//! It lived here from gh #53 until the extension-host HTTP mount needed the
//! same envelope rules in a WASM guest. A guest cannot link `lca-mcp` (that
//! crate sits on the network engine and the child lifecycle), and a second
//! copy of the id rule is exactly the drift gh #633's scan row forbids - so
//! the kit moved down to the crate both sides already speak, and this module
//! stays as the path every existing caller and row names it by
//! (`lca_mcp::wire::dispatch`, `crate::wire::select_response`).
pub use lca_protocol::mcp::*;
