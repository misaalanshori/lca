//! The one money formatter (gh #404 slice 3): re-exported from
//! `lca-protocol` so lca-tools' delegate summaries and lca-ui cards cannot
//! drift into two shapes.

pub use lca_protocol::format_cost;

#[cfg(test)]
#[path = "format_tests.rs"]
mod format_tests;
