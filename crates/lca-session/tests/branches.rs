//! In-file branch tests (gh #37 phase 2, ADR-0046, FR-SESS-11):
//! `branch-point` navigation keeps one log, reads follow the tip
//! ancestry, and summaries ride the new branch.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::{scratch, store, user_record};
use lca_protocol::{FORMAT_VERSION, Record};
use lca_session::{SessionStore, ViewMode};

fn ids(records: &[Record]) -> Vec<String> {
    records
        .iter()
        .filter_map(|r| r.id().map(str::to_string))
        .collect()
}

fn assistant_record(id: &str, parent: &str, text: &str) -> Record {
    Record::Assistant {
        v: FORMAT_VERSION,
        ts: 2,
        id: id.to_string(),
        parent: Some(parent.to_string()),
        content: vec![lca_protocol::ContentBlock::Text {
            text: text.to_string(),
        }],
        reasoning: None,
        reasoning_signature: None,
        provider_thinking_level: None,
        model: Some("m".to_string()),
        provider: Some("p".to_string()),
        usage: None,
    }
}

fn tool_call_record(id: &str, parent: &str, call_id: &str) -> Record {
    Record::ToolCall {
        v: FORMAT_VERSION,
        ts: 3,
        id: id.to_string(),
        parent: Some(parent.to_string()),
        call_id: call_id.to_string(),
        name: "read".to_string(),
        arguments: "{}".to_string(),
        source: lca_protocol::ToolSource::Builtin,
    }
}

fn tool_result_record(id: &str, parent: &str, call_id: &str, content: &str) -> Record {
    Record::ToolResult {
        v: FORMAT_VERSION,
        ts: 4,
        id: id.to_string(),
        parent: Some(parent.to_string()),
        call_id: call_id.to_string(),
        status: lca_protocol::ToolResultStatus::Ok,
        content: Some(content.to_string()),
        attachment: None,
        truncated: false,
        duration_ms: None,
        exit_code: None,
        full_output_path: None,
        images: Vec::new(),
        nested: Vec::new(),
    }
}

// Verifies: FR-SESS-11 (navigating to an earlier record and
// continuing keeps ONE log: no new session directory, the abandoned
// path excluded from display reads)
#[test]
fn branching_at_a_record_and_resuming_the_branch_keeps_one_log() {
    let root = scratch("branch-one-log");
    let store = SessionStore::new(root.clone());
    let project = scratch("branch-one-log-project");
    let session = store.create_session(&project, "test").expect("create");
    for id in ["a", "b", "c"] {
        store.append(&session, user_record(id, id)).expect("append");
    }
    store.branch_at(&session, "b").expect("branch");
    store
        .append(&session, user_record("d", "d"))
        .expect("resume");

    // One session directory: a fork would have made two.
    fn session_dirs(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.join("log.jsonl").is_file() {
                    found.push(path);
                } else {
                    session_dirs(&path, found);
                }
            }
        }
    }
    let mut dirs = vec![];
    session_dirs(&root, &mut dirs);
    assert_eq!(dirs.len(), 1, "no new session directory: {dirs:?}");

    // The display view walks the live chain only.
    let shown = store
        .resolved(&session, ViewMode::Display)
        .expect("display");
    let shown_ids = ids(&shown.records);
    assert!(shown_ids.contains(&"b".to_string()));
    assert!(shown_ids.contains(&"d".to_string()));
    assert!(
        !shown_ids.contains(&"c".to_string()),
        "the abandoned path leaves the live view: {shown_ids:?}"
    );
    assert!(
        shown_ids.iter().position(|id| id == "b") < shown_ids.iter().position(|id| id == "d"),
        "chain order: {shown_ids:?}"
    );

    // Audit still walks everything.
    let audit = store.resolved(&session, ViewMode::Audit).expect("audit");
    let audit_ids = ids(&audit.records);
    assert!(
        audit_ids.contains(&"c".to_string()),
        "audit keeps all: {audit_ids:?}"
    );
}

// Verifies: FR-SESS-11 (branching at nothing fails loudly)
#[test]
fn branching_at_a_missing_record_fails() {
    let store = store("branch-missing");
    let project = scratch("branch-missing-project");
    let session = store.create_session(&project, "test").expect("create");
    let err = store
        .branch_at(&session, "nope")
        .expect_err("missing target");
    assert!(err.to_string().contains("nope"), "{err}");
}

// Verifies: FR-SESS-11 (records written before linkage read linearly)
#[test]
fn pre_linkage_logs_read_in_log_order() {
    let store = store("branch-linear");
    let project = scratch("branch-linear-project");
    let session = store.create_session(&project, "test").expect("create");
    // Raw lines, bypassing the auto-stamp: exactly what an old log holds.
    let mut log = std::fs::read_to_string(session.log_path()).expect("read");
    for id in ["a", "b"] {
        log.push_str(&serde_json::to_string(&user_record(id, id)).expect("json"));
        log.push('\n');
    }
    std::fs::write(session.log_path(), log).expect("write");
    let shown = store
        .resolved(&session, ViewMode::Display)
        .expect("display");
    let shown_ids = ids(&shown.records);
    assert!(shown_ids.contains(&"a".to_string()) && shown_ids.contains(&"b".to_string()));
}

// Verifies: FR-SESS-11 (a navigation may record the abandoned path,
// and the new branch inherits it)
#[test]
fn branch_summary_records_the_abandoned_path() {
    let store = store("branch-summary");
    let project = scratch("branch-summary-project");
    let session = store.create_session(&project, "test").expect("create");
    for id in ["a", "b", "c"] {
        store.append(&session, user_record(id, id)).expect("append");
    }
    store
        .summarize_branch(&session, "b", "tried X, failed")
        .expect("summarize");

    let audit = store.resolved(&session, ViewMode::Audit).expect("audit");
    let summary = audit
        .records
        .iter()
        .find_map(|record| match record {
            Record::BranchSummary {
                parent,
                from_id,
                summary,
                ..
            } => Some((parent.clone(), from_id.clone(), summary.clone())),
            _ => None,
        })
        .expect("summary recorded");
    assert_eq!(summary.0, Some("b".to_string()), "at the navigation point");
    assert_eq!(
        summary.1,
        Some("c".to_string()),
        "covering the abandoned leaf"
    );
    assert_eq!(summary.2, "tried X, failed");

    // The live chain carries the summary past the jump.
    let shown = store
        .resolved(&session, ViewMode::Display)
        .expect("display");
    let shown_ids = ids(&shown.records);
    assert!(shown_ids.contains(&"b".to_string()));
    assert!(!shown_ids.contains(&"c".to_string()), "{shown_ids:?}");
    assert!(
        audit
            .records
            .iter()
            .any(|r| matches!(r, Record::BranchPoint { .. })),
        "the jump marker persisted"
    );
}

// Verifies: FR-SESS-11 (appends stamp the tip; the first append after
// session-start stays unstamped)
#[test]
fn appends_stamp_the_tip_parent() {
    let store = store("branch-stamp");
    let project = scratch("branch-stamp-project");
    let session = store.create_session(&project, "test").expect("create");
    store.append(&session, user_record("a", "a")).expect("a");
    store.append(&session, user_record("b", "b")).expect("b");
    let raw = store.read(&session).expect("read");
    let parents: Vec<(String, Option<String>)> = raw
        .records
        .iter()
        .filter_map(|r| {
            r.id()
                .map(|id| (id.to_string(), r.parent().map(str::to_string)))
        })
        .collect();
    assert_eq!(
        parents,
        vec![
            ("a".to_string(), None),
            ("b".to_string(), Some("a".to_string())),
        ],
        "{parents:?}"
    );
}

// Verifies: FR-SESS-11 (bookmarks are file-global: a label on an
// abandoned path still resolves)
#[test]
fn labels_survive_branching() {
    let store = store("branch-labels");
    let project = scratch("branch-labels-project");
    let session = store.create_session(&project, "test").expect("create");
    for id in ["a", "b", "c"] {
        store.append(&session, user_record(id, id)).expect("append");
    }
    store
        .set_label(&session, "c", Some("detour"))
        .expect("label");
    store.branch_at(&session, "b").expect("branch");
    assert_eq!(
        store.resolve_label(&session, "detour").expect("resolve"),
        Some("c".to_string())
    );
}

// Verifies: FR-SESS-11 (sweeping never deletes an abandoned branch's
// attachments: the log still holds them)
#[test]
fn gc_keeps_abandoned_branch_attachments() {
    let store = store("branch-gc");
    let project = scratch("branch-gc-project");
    let session = store.create_session(&project, "test").expect("create");
    let dir = session.dir().join("attachments");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let hash = "a".repeat(64);
    std::fs::write(dir.join(&hash), "full text").expect("write");
    store.append(&session, user_record("a", "a")).expect("a");
    store
        .append(
            &session,
            Record::ToolResult {
                v: FORMAT_VERSION,
                ts: 2,
                id: "t".into(),
                parent: None,
                call_id: "c".into(),
                status: lca_protocol::ToolResultStatus::Ok,
                content: Some("truncated".into()),
                attachment: Some(hash.clone()),
                truncated: true,
                duration_ms: None,
                exit_code: None,
                nested: Vec::new(),
                full_output_path: None,
                images: Vec::new(),
            },
        )
        .expect("tool");
    store.branch_at(&session, "a").expect("branch");
    store
        .append(&session, user_record("d", "d"))
        .expect("resume");
    let deleted = store.gc(&session).expect("gc");
    assert!(
        !deleted.contains(&hash),
        "abandoned content survives: {deleted:?}"
    );
    assert!(dir.join(&hash).is_file(), "the file stays");
}

// Verifies: FR-SESS-11 (forking at a branched record inherits its
// chain, not the raw prefix with the abandoned path)
#[test]
fn fork_at_a_branched_record_inherits_its_chain() {
    let store = store("branch-fork");
    let project = scratch("branch-fork-project");
    let session = store.create_session(&project, "test").expect("create");
    for id in ["a", "b", "c"] {
        store.append(&session, user_record(id, id)).expect("append");
    }
    store.branch_at(&session, "b").expect("branch");
    store
        .append(&session, user_record("d", "d"))
        .expect("resume");
    let child = store.fork(&session, "d").expect("fork");
    let shown = store.resolved(&child, ViewMode::Display).expect("display");
    let shown_ids = ids(&shown.records);
    assert!(shown_ids.contains(&"d".to_string()));
    assert!(
        !shown_ids.contains(&"c".to_string()),
        "no abandoned path: {shown_ids:?}"
    );
}

// Verifies: FR-UI-16 (the entry tree rows the `/tree` picker shows:
// record order oldest-first, depth-indented branches, labels, live
// marks, summaries; tool and jump records stay out).
#[test]
fn entry_tree_rows_branches_labels_and_live_marks() {
    let store = store("entry-tree");
    let project = scratch("entry-tree-project");
    let session = store.create_session(&project, "test").expect("create");
    for id in ["a", "b", "c"] {
        let mut record = user_record(id, &format!("message {id}"));
        if let Record::User { content, .. } = &mut record {
            content.push_str("\nsecond line");
        }
        store.append(&session, record).expect("append");
    }
    store.set_label(&session, "b", Some("mark")).expect("label");
    store.branch_at(&session, "a").expect("branch");
    store
        .append(&session, user_record("d", "new path"))
        .expect("d");

    let rows = store.entry_tree(&session).expect("tree");
    let texts: Vec<String> = rows.iter().map(|row| row.text.clone()).collect();
    // Jump/session rows never appear; the abandoned path does
    // (the tree shows every branch, not the live chain).
    assert!(texts.iter().any(|t| t.contains("message a")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("message c")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("new path")), "{texts:?}");
    assert_eq!(
        rows.len(),
        4,
        "three users plus the branch child: {texts:?}"
    );

    let by_id: std::collections::HashMap<&str, &lca_session::EntryRow> =
        rows.iter().map(|row| (row.id.as_str(), row)).collect();
    assert_eq!(by_id["b"].label.as_deref(), Some("mark"));
    assert_eq!(by_id["a"].depth, 0);
    assert_eq!(by_id["d"].depth, 1, "the branch child indents");
    assert!(by_id["d"].live, "the live chain marks");
    assert!(by_id["a"].live);
    assert!(!by_id["c"].live, "the abandoned path unmarks");
    assert!(!texts.iter().any(|t| t.contains('\n')), "one line per row");
}

// Verifies: gh #231 - tool traffic joins the entry tree as its own
// kind (the DAG navigator filters it); calls read `tool: <name>`,
// results read their content head.
#[test]
fn entry_tree_carries_tool_rows_with_kinds() {
    use lca_protocol::{FORMAT_VERSION, Record};
    let store = store("entry-tree-tools");
    let project = scratch("entry-tree-tools-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("u", "do it"))
        .expect("user");
    store
        .append(
            &session,
            Record::ToolCall {
                v: FORMAT_VERSION,
                ts: 2,
                id: "c".to_string(),
                parent: Some("u".to_string()),
                call_id: "k".to_string(),
                name: "read".to_string(),
                arguments: "{\"path\": \"/x\"}".to_string(),
                source: lca_protocol::ToolSource::Builtin,
            },
        )
        .expect("call");
    store
        .append(
            &session,
            Record::ToolResult {
                v: FORMAT_VERSION,
                ts: 3,
                id: "r".to_string(),
                parent: Some("c".to_string()),
                call_id: "k".to_string(),
                status: lca_protocol::ToolResultStatus::Ok,
                content: Some("file bytes".to_string()),
                attachment: None,
                truncated: false,
                duration_ms: None,
                exit_code: None,
                full_output_path: None,
                images: Vec::new(),
                nested: Vec::new(),
            },
        )
        .expect("result");
    let rows = store.entry_tree(&session).expect("tree");
    let by_id: std::collections::HashMap<&str, &lca_session::EntryRow> =
        rows.iter().map(|row| (row.id.as_str(), row)).collect();
    assert_eq!(by_id["c"].kind, lca_session::EntryKind::Tool);
    assert_eq!(by_id["r"].kind, lca_session::EntryKind::Tool);
    assert_eq!(by_id["u"].kind, lca_session::EntryKind::User);
    assert!(
        by_id["c"].text.contains("read"),
        "the call names its tool: {:?}",
        by_id["c"].text
    );
    assert!(
        by_id["r"].text.contains("file bytes"),
        "the result heads its content: {:?}",
        by_id["r"].text
    );
    assert_eq!(by_id["r"].depth, 2, "the result nests under its call");
}

// Verifies: gh #137 - extension state joins the entry tree as its
// own kinds: `custom` reads its type, `custom-message` its head.
#[test]
fn entry_tree_carries_custom_rows_with_kinds() {
    use lca_protocol::{FORMAT_VERSION, Record};
    let store = store("entry-tree-custom");
    let project = scratch("entry-tree-custom-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("u", "do it"))
        .expect("user");
    store
        .append(
            &session,
            Record::Custom {
                v: FORMAT_VERSION,
                ts: 2,
                id: "x".to_string(),
                parent: Some("u".to_string()),
                custom_type: "tool-set-change".to_string(),
                data: serde_json::json!({"active": []}),
            },
        )
        .expect("custom");
    store
        .append(
            &session,
            Record::CustomMessage {
                v: FORMAT_VERSION,
                ts: 3,
                id: "m".to_string(),
                parent: Some("x".to_string()),
                custom_type: "my-extension".to_string(),
                content: "injected context".to_string(),
                display: true,
                details: None,
            },
        )
        .expect("message");
    let rows = store.entry_tree(&session).expect("tree");
    let by_id: std::collections::HashMap<&str, &lca_session::EntryRow> =
        rows.iter().map(|row| (row.id.as_str(), row)).collect();
    assert_eq!(by_id["x"].kind, lca_session::EntryKind::Custom);
    assert_eq!(by_id["m"].kind, lca_session::EntryKind::CustomMessage);
    assert!(
        by_id["x"].text.contains("tool-set-change"),
        "the state names its type: {:?}",
        by_id["x"].text
    );
    assert!(
        by_id["m"].text.contains("injected context"),
        "the message heads its content: {:?}",
        by_id["m"].text
    );
    assert_eq!(by_id["m"].depth, 2, "the message nests under the state");
}

// Verifies: gh #137 - branch navigation leaves abandoned extension
// state behind: a `custom-message` off the live chain never reaches
// the Display view the model assembles from.
#[test]
fn abandoned_custom_messages_leave_the_display_view() {
    use lca_protocol::{FORMAT_VERSION, Record};
    let store = store("branch-custom");
    let project = scratch("branch-custom-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("u1", "first"))
        .expect("u1");
    store
        .append(
            &session,
            Record::CustomMessage {
                v: FORMAT_VERSION,
                ts: 2,
                id: "m1".to_string(),
                parent: Some("u1".to_string()),
                custom_type: "my-extension".to_string(),
                content: "abandoned injection".to_string(),
                display: true,
                details: None,
            },
        )
        .expect("custom");
    store.branch_at(&session, "u1").expect("branch");
    store
        .append(&session, user_record("u2", "second path"))
        .expect("u2");

    let display = store
        .resolved(&session, ViewMode::Display)
        .expect("display");
    let ids: Vec<&str> = display
        .records
        .iter()
        .filter_map(|record| record.id())
        .collect();
    assert!(
        !ids.contains(&"m1"),
        "the abandoned injection leaves: {ids:?}"
    );
    assert!(ids.contains(&"u2"), "the live path stays: {ids:?}");
    let audit = store.resolved(&session, ViewMode::Audit).expect("audit");
    assert!(
        audit.records.iter().any(|record| record.id() == Some("m1")),
        "audit keeps it"
    );
}

// Verifies: gh #394 fix 3 - a tool result row carries its call's resolved
// arguments, so the tree navigator can say `[read: /x:1-50]` instead of
// echoing the result head. A result whose call is missing from the log
// carries none, and every other kind carries none.
#[test]
fn entry_tree_resolves_a_tool_result_to_its_calls_arguments() {
    use lca_protocol::{FORMAT_VERSION, Record};
    let store = store("entry-tree-call-label");
    let project = scratch("entry-tree-call-label-project");
    let session = store.create_session(&project, "test").expect("create");
    store
        .append(&session, user_record("u", "read it"))
        .expect("user");
    for (id, call_id, name, arguments) in [
        (
            "c-read",
            "k1",
            "read",
            "{\"path\":\"/x\",\"offset\":1,\"limit\":50}",
        ),
        (
            "c-grep",
            "k2",
            "grep",
            "{\"pattern\":\"needle\",\"path\":\"src\"}",
        ),
        ("c-pager", "k3", "read", "{\"path\":\"/y\"}"),
        (
            "c-shell",
            "k4",
            "shell",
            "{\"command\":\"cargo test -p lca-ui\"}",
        ),
    ] {
        store
            .append(
                &session,
                Record::ToolCall {
                    v: FORMAT_VERSION,
                    ts: 2,
                    id: id.to_string(),
                    parent: Some("u".to_string()),
                    call_id: call_id.to_string(),
                    name: name.to_string(),
                    arguments: arguments.to_string(),
                    source: lca_protocol::ToolSource::Builtin,
                },
            )
            .expect("call");
        store
            .append(
                &session,
                Record::ToolResult {
                    v: FORMAT_VERSION,
                    ts: 3,
                    id: format!("{id}-result"),
                    parent: Some(id.to_string()),
                    call_id: call_id.to_string(),
                    status: lca_protocol::ToolResultStatus::Ok,
                    content: Some("the file bytes".to_string()),
                    attachment: None,
                    truncated: false,
                    duration_ms: None,
                    exit_code: None,
                    full_output_path: None,
                    images: Vec::new(),
                    nested: Vec::new(),
                },
            )
            .expect("result");
    }
    // A result whose call never landed in this log.
    store
        .append(
            &session,
            Record::ToolResult {
                v: FORMAT_VERSION,
                ts: 4,
                id: "orphan".to_string(),
                parent: Some("u".to_string()),
                call_id: "missing".to_string(),
                status: lca_protocol::ToolResultStatus::Ok,
                content: Some("orphan bytes".to_string()),
                attachment: None,
                truncated: false,
                duration_ms: None,
                exit_code: None,
                full_output_path: None,
                images: Vec::new(),
                nested: Vec::new(),
            },
        )
        .expect("orphan");
    let rows = store.entry_tree(&session).expect("tree");
    let by_id: std::collections::HashMap<&str, &lca_session::EntryRow> =
        rows.iter().map(|row| (row.id.as_str(), row)).collect();
    assert_eq!(
        by_id["c-read-result"].call.as_deref(),
        Some("[read: /x:1-50]"),
        "read resolves path and line window"
    );
    assert_eq!(
        by_id["c-grep-result"].call.as_deref(),
        Some("[grep: /needle/ in src]"),
        "grep resolves its pattern and root"
    );
    assert_eq!(
        by_id["c-pager-result"].call.as_deref(),
        Some("[read: /y]"),
        "an unbounded read names only the path"
    );
    assert_eq!(
        by_id["c-shell-result"].call.as_deref(),
        Some("[shell: cargo test -p lca-ui]"),
        "shell resolves its command"
    );
    assert_eq!(
        by_id["orphan"].call, None,
        "a result with no call in the log carries no label"
    );
    assert_eq!(by_id["u"].call, None, "only results carry a call label");
}

// Verifies: gh #719 - v0.7.0 sibling calls all under the assistant record plus
// an edit of that record still show every call and result in file order, and
// reading never rewrites the log.
#[test]
fn a_log_with_sibling_tool_calls_still_displays_every_call() {
    let store = store("719-sibling-calls");
    let project = scratch("719-sibling-calls-project");
    let session = store.create_session(&project, "test").expect("create");
    store.append(&session, user_record("u", "u")).expect("u");
    store
        .append(&session, assistant_record("a", "u", "old text"))
        .expect("a");
    store
        .append(
            &session,
            Record::ContextEdit {
                v: FORMAT_VERSION,
                ts: 2,
                id: "e".to_string(),
                parent: Some("a".to_string()),
                target_id: "a".to_string(),
                replacement: Some("replaced".to_string()),
            },
        )
        .expect("edit");
    for index in 0..3 {
        store
            .append(
                &session,
                tool_call_record(&format!("c{index}"), "a", &format!("k{index}")),
            )
            .expect("call");
    }
    store
        .append(&session, tool_result_record("r0", "c2", "k2", "r0"))
        .expect("r0");
    for index in 1..3 {
        store
            .append(
                &session,
                tool_result_record(
                    &format!("r{index}"),
                    &format!("r{}", index - 1),
                    "k2",
                    &format!("r{index}"),
                ),
            )
            .expect("result");
    }
    store
        .append(&session, assistant_record("a2", "r2", "answer"))
        .expect("a2");

    let raw_before = std::fs::read(session.log_path()).expect("raw before");
    let shown = store
        .resolved(&session, ViewMode::Display)
        .expect("display");
    let shown_ids = ids(&shown.records);
    assert_eq!(
        shown_ids,
        vec!["u", "a", "e", "c0", "c1", "c2", "r0", "r1", "r2", "a2"],
        "every sibling call/result and the edit appear in file order"
    );
    assert_eq!(
        std::fs::read(session.log_path()).expect("raw after"),
        raw_before,
        "the reader repairs without rewriting the log"
    );
}

// Verifies: gh #719 - #720-shaped results cut from the chain are all restored
// in file order without rewriting the log.
#[test]
fn a_log_with_results_cut_from_the_chain_still_displays_them() {
    let store = store("719-cut-results");
    let project = scratch("719-cut-results-project");
    let session = store.create_session(&project, "test").expect("create");
    store.append(&session, user_record("u", "u")).expect("u");
    store
        .append(&session, tool_call_record("c0", "u", "k"))
        .expect("c0");
    store
        .append(&session, tool_result_record("r0", "c0", "k", "r0"))
        .expect("r0");
    for index in 1..4 {
        store
            .append(
                &session,
                tool_result_record(
                    &format!("r{index}"),
                    &format!("r{}", index - 1),
                    "k",
                    &format!("r{index}"),
                ),
            )
            .expect("result");
    }
    store
        .append(&session, tool_result_record("r4", "c0", "k", "r4"))
        .expect("r4");

    let raw_before = std::fs::read(session.log_path()).expect("raw before");
    let shown = store
        .resolved(&session, ViewMode::Display)
        .expect("display");
    let shown_ids = ids(&shown.records);
    assert_eq!(
        shown_ids,
        vec!["u", "c0", "r0", "r1", "r2", "r3", "r4"],
        "all five results are shown in order"
    );
    assert_eq!(
        std::fs::read(session.log_path()).expect("raw after"),
        raw_before,
        "the reader repairs without rewriting the log"
    );
}

// Verifies: gh #719 - a branch point and summary between two records of a
// turn never join that turn's path.
#[test]
fn a_summary_between_two_records_of_a_turn_stays_off_its_path() {
    let store = store("719-summary-off-path");
    let project = scratch("719-summary-off-path-project");
    let session = store.create_session(&project, "test").expect("create");
    store.append(&session, user_record("u", "u")).expect("u");
    store
        .append(&session, tool_call_record("c0", "u", "k"))
        .expect("c0");
    store
        .summarize_branch(&session, "u", "abandoned path summary")
        .expect("summary");
    store
        .append(&session, tool_result_record("r0", "c0", "k", "r0"))
        .expect("r0");

    let raw_before = std::fs::read(session.log_path()).expect("raw before");
    let shown = store
        .resolved(&session, ViewMode::Display)
        .expect("display");
    let shown_ids = ids(&shown.records);
    assert_eq!(
        shown_ids,
        vec!["u", "c0", "r0"],
        "the branch point and summary stay off the turn's path"
    );
    assert!(
        !shown
            .records
            .iter()
            .any(|r| matches!(r, Record::BranchSummary { .. })),
        "no summary record in the display view"
    );
    assert_eq!(
        std::fs::read(session.log_path()).expect("raw after"),
        raw_before,
        "the reader repairs without rewriting the log"
    );
}
