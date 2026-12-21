//! The wasm32-wasip2 half of the CLI probe: one `wit_bindgen::generate!` per
//! declared world, as every multi-world guest in this tree does.

pub(super) mod cli_spec_world;
pub(super) mod cli_world;
pub(super) mod command_world;
