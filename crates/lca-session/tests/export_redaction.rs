//! Gh #159 / FR-SESS-7: JSON and HTML exports apply the shared tool-result
//! redaction to old/unredacted logs, stay idempotent, and still strip
//! audit-only records.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_protocol::{FORMAT_VERSION, Record, ToolResultStatus};
use lca_session::export_html::{HtmlView, render_html};
use lca_session::{ExportOptions, SessionStore};
use std::collections::BTreeMap;

const SECRET: &str = "sk-proj-1234567890abcdef";

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = lca_testkit::scratch_path(&format!("lca-export-redaction-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn tool_result(id: &str, content: &str) -> Record {
    Record::ToolResult {
        v: FORMAT_VERSION,
        ts: 2,
        id: id.to_string(),
        parent: None,
        call_id: format!("call-{id}"),
        status: ToolResultStatus::Ok,
        content: Some(content.to_string()),
        attachment: None,
        truncated: false,
        duration_ms: None,
        exit_code: None,
        full_output_path: None,
        nested: vec![lca_protocol::NestedCallRecord {
            name: "nested".to_string(),
            status: ToolResultStatus::Ok,
            content_head: format!("nested {SECRET}"),
            duration_ms: None,
        }],
        images: Vec::new(),
    }
}

// Verifies: gh #159 - an old log with a raw secret in a tool-result exports
// masked in both JSON and HTML, with audit-only records still stripped from
// the default export; a second export is byte-identical (idempotent).
#[test]
fn exports_redact_tool_results_and_strip_audit_records_idempotently() {
    let root = scratch("parity");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir project");
    let store = SessionStore::new(root.join("data"));
    let session = store
        .create_session(&project, "redaction")
        .expect("session");
    store
        .append(
            &session,
            Record::User {
                v: FORMAT_VERSION,
                ts: 1,
                id: "u1".to_string(),
                parent: None,
                content: "please inspect it".to_string(),
                attachments: Vec::new(),
                queue: None,
            },
        )
        .expect("user");
    store
        .append(
            &session,
            tool_result("r1", &format!("before OPENAI_API_KEY={SECRET} after")),
        )
        .expect("tool result");
    store
        .append(
            &session,
            Record::Permission {
                v: FORMAT_VERSION,
                ts: 3,
                id: "p1".to_string(),
                parent: None,
                action: "AUDIT-ONLY-ACTION".to_string(),
                decision: lca_session::PermissionDecision::Once,
                pattern: None,
            },
        )
        .expect("permission");
    store
        .append(
            &session,
            Record::Usage {
                v: FORMAT_VERSION,
                ts: 4,
                id: "use1".to_string(),
                parent: None,
                kind: "AUDIT-USAGE".to_string(),
                provider: None,
                model: None,
                usage: lca_protocol::Usage::default(),
            },
        )
        .expect("usage");
    // The old log itself is append-only and never rewritten retroactively.
    let raw_log = std::fs::read_to_string(session.log_path()).expect("raw log");
    assert!(raw_log.contains(SECRET), "fixture is an old raw log");

    let json_path = store
        .export(&session, ExportOptions::default())
        .expect("json export");
    let first_json = std::fs::read_to_string(&json_path).expect("read json");
    assert!(
        !first_json.contains(SECRET),
        "JSON export leaked the raw tool-result key:\n{first_json}"
    );
    assert!(
        first_json.contains("OPENAI_API_KEY=<redacted>")
            && first_json.contains("before ")
            && first_json.contains(" after"),
        "JSON export keeps surrounding text and the mask form:\n{first_json}"
    );
    assert!(
        !first_json.contains("nested") || !first_json.contains(SECRET),
        "nested content_head is masked too"
    );
    assert!(
        !first_json.contains("AUDIT-ONLY-ACTION") && !first_json.contains("AUDIT-USAGE"),
        "audit-only records are still stripped:\n{first_json}"
    );
    assert_eq!(
        std::fs::read_to_string(session.log_path()).expect("raw log after"),
        raw_log,
        "export never rewrites the append-only log"
    );

    let html_path = store
        .export_html(&session, ExportOptions::default(), &HtmlView::default())
        .expect("html export");
    let first_html = std::fs::read_to_string(&html_path).expect("read html");
    assert!(
        !first_html.contains(SECRET),
        "HTML export leaked the raw tool-result key:\n{first_html}"
    );
    assert!(
        first_html.contains("OPENAI_API_KEY=&lt;redacted&gt;"),
        "HTML escapes the mask form: {first_html}"
    );
    assert!(
        !first_html.contains("AUDIT-ONLY-ACTION") && !first_html.contains("AUDIT-USAGE"),
        "HTML default export strips audit-only records"
    );

    // Export again: the same records produce byte-identical files.
    let json_again = store
        .export(&session, ExportOptions::default())
        .expect("json export again");
    assert_eq!(
        std::fs::read_to_string(&json_again).expect("read json again"),
        first_json,
        "redaction/export is idempotent"
    );
    let html_again = store
        .export_html(&session, ExportOptions::default(), &HtmlView::default())
        .expect("html export again");
    assert_eq!(
        std::fs::read_to_string(&html_again).expect("read html again"),
        first_html,
        "HTML redaction/export is idempotent"
    );

    // The audit export keeps audit-only records but still redacts the tool
    // result (redaction applies to both export modes).
    let audit_path = store
        .export(&session, ExportOptions { audit: true })
        .expect("audit export");
    let audit = std::fs::read_to_string(&audit_path).expect("read audit");
    assert!(audit.contains("AUDIT-ONLY-ACTION") && audit.contains("AUDIT-USAGE"));
    assert!(
        !audit.contains(SECRET),
        "audit export also masks tool results"
    );
}

// Verifies: gh #159 - direct `render_html` callers get the same redaction, not
// only the store export wrapper.
#[test]
fn direct_html_rendering_redacts_tool_result_text() {
    let records = vec![tool_result("r1", &format!("OPENAI_API_KEY={SECRET} tail"))];
    let html = render_html("direct", &records, &BTreeMap::new(), &HtmlView::default());
    assert!(!html.contains(SECRET), "direct render leaked: {html}");
    assert!(html.contains("OPENAI_API_KEY=&lt;redacted&gt;"));
}

// Verifies: gh #718 - the strict scanner's write path and the export path
// agree on the same masked text, code and paths pass through unchanged, and
// the hidden count reports only the main content.
#[test]
fn the_export_and_the_log_agree_after_strict_redaction() {
    let root = scratch("strict-agree");
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir project");
    let store = SessionStore::new(root.join("data"));
    let session = store.create_session(&project, "agree").expect("session");
    let mut result = lca_protocol::ToolResult {
        call_id: "call-1".to_string(),
        status: lca_protocol::ToolResultStatus::Ok,
        content: format!(
            "OPENAI_API_KEY={SECRET}\nfrom './task-scheduler-service'\nlet password = prompt_for_password();\n"
        ),
        truncated: false,
        images: Vec::new(),
        extras: Default::default(),
        exit_code: None,
        full_output_path: None,
        nested: vec![lca_protocol::NestedCallRecord {
            name: "nested".to_string(),
            status: lca_protocol::ToolResultStatus::Ok,
            content_head: format!("nested {SECRET}"),
            duration_ms: None,
        }],
        duration_ms: None,
    };
    let hidden = lca_session::redact_tool_result_payload(&mut result);
    assert_eq!(hidden, 1, "nested heads are masked but not counted");
    assert!(result.content.contains("from './task-scheduler-service'"));
    assert!(
        result
            .content
            .contains("let password = prompt_for_password();")
    );
    store
        .append(
            &session,
            Record::ToolResult {
                v: FORMAT_VERSION,
                ts: 2,
                id: "r1".to_string(),
                parent: None,
                call_id: result.call_id.clone(),
                status: result.status,
                content: Some(result.content.clone()),
                attachment: None,
                truncated: false,
                duration_ms: None,
                exit_code: None,
                full_output_path: None,
                nested: result.nested.clone(),
                images: Vec::new(),
            },
        )
        .expect("append");
    let log = std::fs::read_to_string(session.log_path()).expect("raw log");
    assert!(!log.contains(SECRET));
    let json_path = store
        .export(&session, ExportOptions::default())
        .expect("export");
    let export = std::fs::read_to_string(&json_path).expect("read export");
    assert!(!export.contains(SECRET));
    for line in [
        "OPENAI_API_KEY=<redacted>",
        "from './task-scheduler-service'",
        "let password = prompt_for_password();",
    ] {
        assert!(log.contains(line), "log holds {line}");
        assert!(export.contains(line), "export holds {line}");
    }
    let parsed: serde_json::Value = serde_json::from_str(&export).expect("json");
    let exported_content = parsed["records"]
        .as_array()
        .expect("records")
        .iter()
        .find(|record| record["t"] == "tool-result")
        .and_then(|record| record["content"].as_str())
        .expect("tool-result content");
    assert_eq!(exported_content, result.content, "export equals the log");
}
