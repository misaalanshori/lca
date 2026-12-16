//! The widget library: editor (with autocomplete), markdown, and image.
//! Built on `engine` primitives; no knowledge of agents, sessions,
//! providers, or the extension ABI.

pub mod autocomplete;
/// Gh #407 §4.2: the half-block 24-bit canvas and its SGR run-length pass.
pub mod canvas;
pub mod editor;
pub mod editor_rows;
pub mod image;
pub mod latex;
pub mod markdown;
pub mod mermaid;
pub mod paste;
pub mod tabs;
