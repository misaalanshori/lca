//! Credential redaction for session `tool-result` payloads (gh #159, gh #718).
//!
//! The pattern engine is [`lca_debug::secret`] — the strict scanner for tool
//! text a model reads back, keeping the wide pass for `/bug` and debug logs.
//! This module owns only the **record mapping**: the write path redacts the
//! main text and nested call heads before persistence, and the export paths
//! apply the same mapping to old/unredacted logs. User and assistant messages,
//! reasoning, tool calls, and audit-only records are not touched.

use lca_protocol::{Record, ToolResult};

/// Redact one string with the strict tool-text scanner.
#[must_use]
pub fn redact_text(text: &str) -> String {
    lca_debug::secret::redact_tool_text(text).0
}

/// The line appended when tool text hid credentials (gh #718).
///
/// Empty when `count` is zero. The wording tells the model not to write a mask
/// back over the real value.
#[must_use]
pub fn hidden_note(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => "\n[1 value was hidden as <redacted>. Do not write it back: edit the other lines instead.]".to_string(),
        n => format!(
            "\n[{n} values were hidden as <redacted>. Do not write them back: edit the other lines instead.]"
        ),
    }
}

/// Redact one in-flight tool result's persisted fields: its text content and
/// the bounded heads of its nested calls. Images and ids are untouched.
///
/// Returns how many values the strict scanner hid in `content`; nested heads
/// are masked but not counted.
pub fn redact_tool_result_payload(result: &mut ToolResult) -> usize {
    let (content, hidden) = lca_debug::secret::redact_tool_text(&result.content);
    result.content = content;
    for nested in &mut result.nested {
        nested.content_head = lca_debug::secret::redact_tool_text(&nested.content_head).0;
    }
    if let Some(diff) = result.extras.get_mut("diff") {
        *diff = redact_text(diff);
    }
    hidden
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
