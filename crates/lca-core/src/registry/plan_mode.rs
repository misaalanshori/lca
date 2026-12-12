//! Plan mode's mutation classification (gh #409 §4.1): **one predicate**,
//! asked by the declaration and the execution alike.
//!
//! # The rule, and why it is both facts
//!
//! A tool is mutating in plan mode unless **two independent claims agree**:
//!
//! - for a built-in, the host's own table says it only reads (`read`, `list`,
//!   `glob`, `grep`, `skill`; `tool_search` is answered by the turn before the
//!   table). Every other built-in is mutating, including `shell` - the host
//!   cannot prove a command harmless without executing a parser over it, and
//!   the mode's promise is "does not mutate", not "probably does not";
//! - for an extension tool, the spec says `read_only_hint: true` **and** the
//!   extension's capability engine cannot write (`fs` read-write, `process`,
//!   `pty`, or `tools`, which could nest into a mutating tool).
//!
//! The second half is the load-bearing one. An annotation is model-visible
//! advice, not a permission decision; an extension that can write must not be
//! able to enter plan mode's read-only surface by claiming a hint. The
//! capability truth is what the host already gates the call on, so plan mode
//! adds no new trust in the guest.
//!
//! A new built-in or a new extension tool with no hint falls into **mutating**
//! by default. That is the safe direction: blocking a read is visible and
//! fixable, while letting a write through a mode that says "read only" is the
//! defect the mode exists to prevent. `the_classification_is_one_predicate`
//! names the read-only set explicitly so a new built-in cannot join it by
//! accident.

use lca_ext_abi::ExtensionDispatch;

use super::TOOL_SEARCH_NAME;

/// What the host knows about one call, enough to classify it.
pub(crate) enum ToolFacts<'a> {
    /// A built-in, named canonically (`bash` has already become `shell`).
    Builtin(&'a str),
    /// An extension's tool: its owner, and the spec's own read-only claim.
    Extension {
        /// The extension that owns the name; its grants are the truth.
        handle: &'a dyn ExtensionDispatch,
        /// `annotations.read_only_hint`, when the spec declares one.
        read_only_hint: Option<bool>,
    },
}

/// Whether this call can change the workspace or the system (gh #409 §4.1).
pub(crate) fn mutates(facts: ToolFacts<'_>) -> bool {
    match facts {
        ToolFacts::Builtin(name) => !matches!(
            name,
            "read" | "list" | "glob" | "grep" | "skill" | TOOL_SEARCH_NAME
        ),
        ToolFacts::Extension {
            handle,
            read_only_hint,
        } => read_only_hint != Some(true) || handle.may_mutate_workspace(),
    }
}
