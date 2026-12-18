//! The engine: terminal I/O, input reassembly and key dialects, the
//! semantic keybinding registry, text measurement, and the renderers.
//!
//! Everything here is agent-agnostic (the §1 boundary rule): no import of
//! `lca-core`, `lca-protocol`, `lca-session`, or session types. Widgets that
//! need agent data are wrapped by `lca-ui`.

pub mod alt_screen;
pub mod colors;
pub mod core;
pub mod crash;
/// The machine-readable half of the crash record (gh #403 gap 5).
pub mod crash_records;
/// Gh #407 §4.2: the animation-effect budget (gated timers, glint-not-strobe).
pub mod effect;
mod enter_latch;
pub mod fake_terminal;
/// Gh #638 §2: who owns the terminal across a handoff, and what the return owes.
pub mod handoff;
pub use handoff::{HandoffKind, RestoreState, TerminalOwnership};
pub mod keybindings;
pub mod keys;
pub mod lru;
pub mod main_screen;
/// Gh #369: zero-dependency completion notifications over OSC.
pub mod notify;
pub mod program_status;
pub mod selection;
/// Gh #403 gap 4: what the process does when a signal says the terminal is gone.
pub mod signals;
pub mod stdin_buffer;
pub(crate) mod sys;
pub mod terminal;
pub mod text;
pub mod word;
