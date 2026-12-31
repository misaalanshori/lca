//! `Record`'s accessors and the convenience constructors (gh #559: the schema
//! half lives in `record/mod.rs`; this file is the codec half, so neither grows
//! into gate 11's ceiling).

use crate::tool::ToolCall;
use crate::usage::Usage;

use super::{FORMAT_VERSION, Record, RecordKind, ToolSource};

impl Record {
    /// The record's schema version.
    pub fn version(&self) -> u32 {
        match self {
            Record::SessionStart { v, .. }
            | Record::User { v, .. }
            | Record::Assistant { v, .. }
            | Record::ToolCall { v, .. }
            | Record::ToolResult { v, .. }
            | Record::Permission { v, .. }
            | Record::ExtensionEvent { v, .. }
            | Record::Compaction { v, .. }
            | Record::ForkPoint { v, .. }
            | Record::ModelChange { v, .. }
            | Record::ThinkingLevelChange { v, .. }
            | Record::Usage { v, .. }
            | Record::Label { v, .. }
            | Record::SessionInfo { v, .. }
            | Record::Custom { v, .. }
            | Record::CustomMessage { v, .. }
            | Record::ContextEdit { v, .. }
            | Record::BranchPoint { v, .. }
            | Record::BranchSummary { v, .. }
            | Record::SessionEnd { v, .. } => *v,
        }
    }

    /// The ancestry link: the previous record's id, when the type
    /// carries one (gh #37, ADR-0046). `None` on records written
    /// before linkage and on junction types (`ForkPoint`,
    /// `BranchPoint`) the walk treats specially.
    /// The record's wall-clock stamp in milliseconds (gh #625 §2: the sweep asks
    /// whether an attachment file is newer than the last record - a staged image
    /// is, an orphan from a compacted turn is not).
    pub fn ts(&self) -> u64 {
        match self {
            Record::SessionStart { ts, .. }
            | Record::SessionEnd { ts, .. }
            | Record::User { ts, .. }
            | Record::Assistant { ts, .. }
            | Record::ToolCall { ts, .. }
            | Record::ToolResult { ts, .. }
            | Record::Permission { ts, .. }
            | Record::ExtensionEvent { ts, .. }
            | Record::Compaction { ts, .. }
            | Record::ModelChange { ts, .. }
            | Record::ThinkingLevelChange { ts, .. }
            | Record::Usage { ts, .. }
            | Record::Label { ts, .. }
            | Record::SessionInfo { ts, .. }
            | Record::ForkPoint { ts, .. }
            | Record::BranchPoint { ts, .. }
            | Record::BranchSummary { ts, .. }
            | Record::Custom { ts, .. }
            | Record::CustomMessage { ts, .. }
            | Record::ContextEdit { ts, .. } => *ts,
        }
    }

    /// The record this one links to, when the writer stamped one (gh #37).
    pub fn parent(&self) -> Option<&str> {
        match self {
            Record::User { parent, .. }
            | Record::Assistant { parent, .. }
            | Record::ToolCall { parent, .. }
            | Record::ToolResult { parent, .. }
            | Record::Permission { parent, .. }
            | Record::ExtensionEvent { parent, .. }
            | Record::Compaction { parent, .. }
            | Record::ModelChange { parent, .. }
            | Record::ThinkingLevelChange { parent, .. }
            | Record::Usage { parent, .. }
            | Record::Label { parent, .. }
            | Record::SessionInfo { parent, .. }
            | Record::Custom { parent, .. }
            | Record::CustomMessage { parent, .. }
            | Record::ContextEdit { parent, .. }
            | Record::BranchSummary { parent, .. }
            | Record::SessionEnd { parent, .. } => parent.as_deref(),
            Record::SessionStart { .. } | Record::ForkPoint { .. } | Record::BranchPoint { .. } => {
                None
            }
        }
    }

    /// Stamp the ancestry link (gh #37): the store fills this on
    /// append when the writer left it empty. Junction types ignore
    /// the stamp (the walk never follows their parent).
    /// Clear the ancestry link (gh #625 §3: an export that strips a record
    /// relinks its children, and a child with no surviving ancestor before it
    /// becomes a root).
    pub fn clear_parent(&mut self) {
        let slot = match self {
            Record::User { parent, .. }
            | Record::Assistant { parent, .. }
            | Record::ToolCall { parent, .. }
            | Record::ToolResult { parent, .. }
            | Record::Permission { parent, .. }
            | Record::ExtensionEvent { parent, .. }
            | Record::Compaction { parent, .. }
            | Record::ModelChange { parent, .. }
            | Record::ThinkingLevelChange { parent, .. }
            | Record::Usage { parent, .. }
            | Record::Label { parent, .. }
            | Record::SessionInfo { parent, .. }
            | Record::BranchSummary { parent, .. }
            | Record::Custom { parent, .. }
            | Record::CustomMessage { parent, .. }
            | Record::ContextEdit { parent, .. }
            | Record::SessionEnd { parent, .. } => parent,
            // Junction and opener records carry no link
            // (`is_linkable_tag`'s list).
            Record::SessionStart { .. } | Record::ForkPoint { .. } | Record::BranchPoint { .. } => {
                return;
            }
        };
        *slot = None;
    }

    /// Stamp the ancestry link (gh #37): the store does this on append when the
    /// writer left it empty.
    pub fn set_parent(&mut self, parent: &str) {
        let slot = match self {
            Record::User { parent, .. }
            | Record::Assistant { parent, .. }
            | Record::ToolCall { parent, .. }
            | Record::ToolResult { parent, .. }
            | Record::Permission { parent, .. }
            | Record::ExtensionEvent { parent, .. }
            | Record::Compaction { parent, .. }
            | Record::ModelChange { parent, .. }
            | Record::ThinkingLevelChange { parent, .. }
            | Record::Usage { parent, .. }
            | Record::Label { parent, .. }
            | Record::SessionInfo { parent, .. }
            | Record::Custom { parent, .. }
            | Record::CustomMessage { parent, .. }
            | Record::ContextEdit { parent, .. }
            | Record::BranchSummary { parent, .. }
            | Record::SessionEnd { parent, .. } => parent,
            Record::SessionStart { .. } | Record::ForkPoint { .. } | Record::BranchPoint { .. } => {
                return;
            }
        };
        *slot = Some(parent.to_string());
    }

    /// Record identifier, when the type has one.
    pub fn id(&self) -> Option<&str> {
        match self {
            Record::User { id, .. }
            | Record::Assistant { id, .. }
            | Record::ToolCall { id, .. }
            | Record::ToolResult { id, .. }
            | Record::Permission { id, .. }
            | Record::ExtensionEvent { id, .. }
            | Record::Compaction { id, .. }
            | Record::ForkPoint { id, .. }
            | Record::ModelChange { id, .. }
            | Record::ThinkingLevelChange { id, .. }
            | Record::Usage { id, .. }
            | Record::Label { id, .. }
            | Record::SessionInfo { id, .. }
            | Record::Custom { id, .. }
            | Record::CustomMessage { id, .. }
            | Record::ContextEdit { id, .. }
            | Record::BranchPoint { id, .. }
            | Record::BranchSummary { id, .. }
            | Record::SessionEnd { id, .. } => Some(id),
            Record::SessionStart { .. } => None,
        }
    }

    /// The record's kind, as a value (gh #149). This is the arm list the string
    /// table derives from: a new variant is a compile error here, and
    /// [`RecordKind::as_str`] is the only place the `t` spelling is written.
    pub fn kind(&self) -> RecordKind {
        match self {
            Record::SessionStart { .. } => RecordKind::SessionStart,
            Record::User { .. } => RecordKind::User,
            Record::Assistant { .. } => RecordKind::Assistant,
            Record::ToolCall { .. } => RecordKind::ToolCall,
            Record::ToolResult { .. } => RecordKind::ToolResult,
            Record::Permission { .. } => RecordKind::Permission,
            Record::ExtensionEvent { .. } => RecordKind::ExtensionEvent,
            Record::Compaction { .. } => RecordKind::Compaction,
            Record::ForkPoint { .. } => RecordKind::ForkPoint,
            Record::ModelChange { .. } => RecordKind::ModelChange,
            Record::ThinkingLevelChange { .. } => RecordKind::ThinkingLevelChange,
            Record::Usage { .. } => RecordKind::Usage,
            Record::Label { .. } => RecordKind::Label,
            Record::SessionInfo { .. } => RecordKind::SessionInfo,
            Record::Custom { .. } => RecordKind::Custom,
            Record::CustomMessage { .. } => RecordKind::CustomMessage,
            Record::ContextEdit { .. } => RecordKind::ContextEdit,
            Record::BranchPoint { .. } => RecordKind::BranchPoint,
            Record::BranchSummary { .. } => RecordKind::BranchSummary,
            Record::SessionEnd { .. } => RecordKind::SessionEnd,
        }
    }

    /// The record's `t` tag as written to the log.
    pub fn type_tag(&self) -> &'static str {
        self.kind().as_str()
    }
}

/// Convenience constructor for a `usage` record: model-attributed usage
/// outside any assistant message.
pub fn usage_record(
    ts: u64,
    id: impl Into<String>,
    kind: &str,
    provider: Option<&str>,
    model: Option<&str>,
    usage: crate::usage::Usage,
) -> Record {
    Record::Usage {
        v: FORMAT_VERSION,
        ts,
        id: id.into(),
        parent: None,
        kind: kind.to_string(),
        provider: provider.map(str::to_string),
        model: model.map(str::to_string),
        usage,
    }
}

/// Convenience constructor for a `label` record (`None` clears).
pub fn label_record(
    ts: u64,
    id: impl Into<String>,
    target_id: &str,
    label: Option<&str>,
) -> Record {
    Record::Label {
        v: FORMAT_VERSION,
        ts,
        id: id.into(),
        parent: None,
        target_id: target_id.to_string(),
        label: label.map(str::to_string),
    }
}

/// Convenience constructor for a `session-info` record.
pub fn session_info_record(ts: u64, id: impl Into<String>, name: &str) -> Record {
    Record::SessionInfo {
        v: FORMAT_VERSION,
        ts,
        id: id.into(),
        parent: None,
        name: name.to_string(),
    }
}

/// The marker kind the host uses for the in-band previous summary
/// (gh #36 phase 2): the latest summary rides as one `custom` record
/// at the candidate's head so the strategy refines instead of
/// restarting, with no WIT change. Single source: the host builds it,
/// the compaction strategy reads it.
pub const PREVIOUS_SUMMARY_TYPE: &str = "previous-summary";

/// The marker kind the host uses for a manual `/compact <instructions>`
/// focus (gh #36): a `custom` record at the candidate's head, never
/// written to the session log. Single source: the host builds it, the
/// compaction strategy reads it.
pub const COMPACT_INSTRUCTIONS_TYPE: &str = "compact-instructions";

/// Whether a record is the host's in-band manual-compaction instructions
/// marker.
pub fn is_compact_instructions(record: &Record) -> bool {
    matches!(record, Record::Custom { custom_type, .. } if custom_type == COMPACT_INSTRUCTIONS_TYPE)
}

/// Whether a record is the host's in-band previous-summary marker.
pub fn is_previous_summary(record: &Record) -> bool {
    matches!(record, Record::Custom { custom_type, .. } if custom_type == PREVIOUS_SUMMARY_TYPE)
}

/// Convenience constructor for a `custom` record: extension state the
/// host appends on the extension's behalf. Extensions never touch the
/// log file; the host calls this under the capability model.
pub fn custom_record(
    ts: u64,
    id: impl Into<String>,
    custom_type: &str,
    data: serde_json::Value,
) -> Record {
    Record::Custom {
        v: FORMAT_VERSION,
        ts,
        id: id.into(),
        parent: None,
        custom_type: custom_type.to_string(),
        data,
    }
}

/// Convenience constructor for a `context-edit` record (`None` omits
/// the target from future model context).
pub fn context_edit_record(
    ts: u64,
    id: impl Into<String>,
    target_id: &str,
    replacement: Option<&str>,
) -> Record {
    Record::ContextEdit {
        v: FORMAT_VERSION,
        ts,
        id: id.into(),
        parent: None,
        target_id: target_id.to_string(),
        replacement: replacement.map(str::to_string),
    }
}

/// Convenience constructor for a `branch-point` record: the walk
/// jumps to `target_id`, so no parent is stamped (gh #37).
pub fn branch_point_record(ts: u64, id: impl Into<String>, target_id: &str) -> Record {
    Record::BranchPoint {
        v: FORMAT_VERSION,
        ts,
        id: id.into(),
        target_id: target_id.to_string(),
    }
}

/// Convenience constructor for a `branch-summary` record: the parent
/// names the navigation point explicitly (gh #37).
pub fn branch_summary_record(
    ts: u64,
    id: impl Into<String>,
    parent: &str,
    from_id: Option<&str>,
    summary: &str,
) -> Record {
    branch_summary_record_with_usage(ts, id, parent, from_id, summary, None)
}

/// [`branch_summary_record`] carrying the summarization call's usage (gh #402),
/// so a resume can paint the same cost line the live session did.
pub fn branch_summary_record_with_usage(
    ts: u64,
    id: impl Into<String>,
    parent: &str,
    from_id: Option<&str>,
    summary: &str,
    usage: Option<Usage>,
) -> Record {
    Record::BranchSummary {
        v: FORMAT_VERSION,
        ts,
        id: id.into(),
        parent: Some(parent.to_string()),
        from_id: from_id.map(str::to_string),
        summary: summary.to_string(),
        usage,
    }
}

/// Convenience constructor for a `tool-call` record (tests and the core loop).
pub fn tool_call_record(
    ts: u64,
    id: impl Into<String>,
    call: &ToolCall,
    source: ToolSource,
) -> Record {
    Record::ToolCall {
        v: FORMAT_VERSION,
        ts,
        id: id.into(),
        parent: None,
        call_id: call.call_id.clone(),
        name: call.name.clone(),
        arguments: call.arguments.clone(),
        source,
    }
}
