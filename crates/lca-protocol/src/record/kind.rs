//! The session log's record-type vocabulary, as a value (gh #149, ADR-0054).
//!
//! It lives in its own file because it is its own subject: `methods.rs` holds the
//! constructors that write a record, `kind.rs` holds the closed set of `t` tags a
//! record can carry. Both derive from `Record`'s variants, so a new variant is a
//! compile error in one of them and nowhere else.

/// The session log's record-type vocabulary (`docs/session-log-format.md`), as a
/// value (gh #149, ADR-0054). The cases are the `t` tags, so a log line written
/// before this type existed reads the same and a guest that matches on a kind gets
/// the compiler's help instead of a string comparison that silently never matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RecordKind {
    /// The first record: format version, agent version, working directory.
    SessionStart,
    /// One user message.
    User,
    /// One model message.
    Assistant,
    /// A tool call the model requested.
    ToolCall,
    /// A tool call's outcome.
    ToolResult,
    /// A grant decision made during the session.
    Permission,
    /// A load, disable, trap, or capability denial.
    ExtensionEvent,
    /// A compaction marker and its summary.
    Compaction,
    /// A forked session's origin.
    ForkPoint,
    /// A model switch.
    ModelChange,
    /// A thinking-level switch.
    ThinkingLevelChange,
    /// Model-attributed usage outside an assistant message.
    Usage,
    /// A user bookmark.
    Label,
    /// The session's display name.
    SessionInfo,
    /// Extension state.
    Custom,
    /// Extension context injection.
    CustomMessage,
    /// An omission or replacement of one earlier entry.
    ContextEdit,
    /// A navigation point inside one log.
    BranchPoint,
    /// What an abandoned path learned.
    BranchSummary,
    /// Written on a clean exit.
    SessionEnd,
}

impl RecordKind {
    /// Every kind, in the order `docs/session-log-format.md` documents them.
    pub const ALL: [RecordKind; 20] = [
        RecordKind::SessionStart,
        RecordKind::User,
        RecordKind::Assistant,
        RecordKind::ToolCall,
        RecordKind::ToolResult,
        RecordKind::Permission,
        RecordKind::ExtensionEvent,
        RecordKind::Compaction,
        RecordKind::ForkPoint,
        RecordKind::ModelChange,
        RecordKind::ThinkingLevelChange,
        RecordKind::Usage,
        RecordKind::Label,
        RecordKind::SessionInfo,
        RecordKind::Custom,
        RecordKind::CustomMessage,
        RecordKind::ContextEdit,
        RecordKind::BranchPoint,
        RecordKind::BranchSummary,
        RecordKind::SessionEnd,
    ];

    /// The `t` tag: what a log line carries and what the ABI's `session-kind` cases
    /// are named.
    pub fn as_str(self) -> &'static str {
        match self {
            RecordKind::SessionStart => "session-start",
            RecordKind::User => "user",
            RecordKind::Assistant => "assistant",
            RecordKind::ToolCall => "tool-call",
            RecordKind::ToolResult => "tool-result",
            RecordKind::Permission => "permission",
            RecordKind::ExtensionEvent => "extension-event",
            RecordKind::Compaction => "compaction",
            RecordKind::ForkPoint => "fork-point",
            RecordKind::ModelChange => "model-change",
            RecordKind::ThinkingLevelChange => "thinking-level-change",
            RecordKind::Usage => "usage",
            RecordKind::Label => "label",
            RecordKind::SessionInfo => "session-info",
            RecordKind::Custom => "custom",
            RecordKind::CustomMessage => "custom-message",
            RecordKind::ContextEdit => "context-edit",
            RecordKind::BranchPoint => "branch-point",
            RecordKind::BranchSummary => "branch-summary",
            RecordKind::SessionEnd => "session-end",
        }
    }

    /// Parse a `t` tag. `None` is the answer for a tag outside the vocabulary - a
    /// reader skips such a line (the unknown-type rule), it never guesses.
    pub fn parse(tag: &str) -> Option<RecordKind> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == tag)
    }
}
