//! The interface's own trace points (gh #393): what the transcript decided to paint
//! and what it refused to. Every value crossing in is redacted first
//! (`crate::redact`); with the `debug-trace` feature off each call compiles to
//! nothing.
//!
//! A UI event is worth a domain of its own because the failures it explains are
//! **invisible ones**: an entry that paints nothing, or a fallback band that is
//! correct but looks like a mistake, has no frame to inspect. gh #393's two empty
//! shapes - a legal silent entry (zero height) and an unavailable renderer (a note
//! plus the body) - are exactly that case, so the log is where they differ.

/// This domain's `tracing` target.
pub const TARGET: &str = "lca_ui";

/// One interface event (`name` like `"meta_card.empty"`).
#[cfg_attr(not(feature = "debug-trace"), inline(always))]
#[cfg_attr(feature = "debug-trace", inline)]
pub fn event(name: &str, detail: &str) {
    crate::emit(crate::Domain::Ui, name, detail);
}
