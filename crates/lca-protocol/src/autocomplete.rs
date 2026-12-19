//! The autocomplete trigger vocabulary shared by the engine and the extension
//! host (gh #408): the prefix rules and the host row cap.
//!
//! `lca-tui` re-exports these under `widgets::autocomplete::trigger` so the
//! editor-facing path is unchanged; `lca-ext-host` validates a guest's declared
//! prefixes through the same function rather than a second copy of the rule.

/// How many rows one trigger query may return (gh #408's host-enforced cap).
///
/// The popup windows its visible rows separately (`autocomplete_max_visible`);
/// this bounds the guest's answer so one query cannot hand the editor a huge
/// list. An answer over the cap is refused as one dim row naming the count, not
/// silently truncated.
pub const MAX_TRIGGER_ROWS: usize = 20;

/// Why a trigger prefix was refused at registration (gh #408 rule 2).
///
/// A trigger that can hijack command or path completion is the bug this whole seam
/// could introduce, so refusal is a named outcome rather than a silently ignored
/// argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerRefusal {
    /// `/` owns command completion; letting another provider claim it would make
    /// `/model` depend on registration order.
    Slash,
    /// `@` owns attachment completion; a trigger starting with it would make a
    /// path menu depend on registration order.
    At,
    /// Whitespace separates tokens, so a prefix containing it can never match.
    Whitespace,
    /// An empty prefix would match every token.
    Empty,
}

impl std::fmt::Display for TriggerRefusal {
    /// The copy tells the user what to do, not what the subsystem called it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Slash => f.write_str("`/` is reserved for commands; pick another trigger"),
            Self::At => f.write_str("`@` is reserved for files; pick another trigger"),
            Self::Whitespace => f.write_str("whitespace cannot appear in a trigger"),
            Self::Empty => {
                f.write_str("a trigger prefix cannot be empty; pick a character or word")
            }
        }
    }
}

/// Validate a trigger prefix, returning the rejection reason (gh #408 rule 2).
///
/// A prefix is one or more non-whitespace characters (a character like `#` or a
/// namespaced word like `issue:`), never starting `/` or `@` so command and
/// attachment completion keep priority. Arbitration between legal prefixes is
/// longest-prefix-first.
pub fn validate_trigger(prefix: &str) -> Result<(), TriggerRefusal> {
    if prefix.is_empty() {
        return Err(TriggerRefusal::Empty);
    }
    if prefix.starts_with('/') {
        return Err(TriggerRefusal::Slash);
    }
    if prefix.starts_with('@') {
        return Err(TriggerRefusal::At);
    }
    if prefix.chars().any(char::is_whitespace) {
        return Err(TriggerRefusal::Whitespace);
    }
    Ok(())
}
