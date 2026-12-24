//! Credential redaction for session `tool-result` payloads (gh #159).
//!
//! The pattern engine is [`lca_debug::secret`] — the same one `/bug` and
//! debug-log redaction use. This module owns only the **record mapping**: the
//! write path redacts the main text and nested call heads before persistence,
//! and the export paths apply the same mapping to old/unredacted logs. User and
//! assistant messages, reasoning, tool calls, and audit-only records are not
//! touched.

use lca_protocol::{Record, ToolResult};

/// Redact one string with the shared engine.
#[must_use]
pub fn redact_text(text: &str) -> String {
    lca_debug::secret::redact(text).0
}

/// Redact one in-flight tool result's persisted fields: its text content and
/// the bounded heads of its nested calls. Images and ids are untouched.
pub fn redact_tool_result_payload(result: &mut ToolResult) {
    result.content = redact_text(&result.content);
    for nested in &mut result.nested {
        nested.content_head = redact_text(&nested.content_head);
    }
}

/// Redact the tool-result payload of one record, leaving every other record
/// kind byte-identical.
pub fn redact_record(record: &mut Record) {
    if let Record::ToolResult {
        content, nested, ..
    } = record
    {
        if let Some(content) = content {
            *content = redact_text(content);
        }
        for nested in nested {
            nested.content_head = redact_text(&nested.content_head);
        }
    }
}

/// Apply [`redact_record`] across an exported record list.
pub fn redact_records(records: &mut [Record]) {
    for record in records {
        redact_record(record);
    }
}
