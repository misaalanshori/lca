//! The request-assembly snapshot (testing-plan section "the assembled
//! request"): for a canonical session state - fixed history, fixed
//! prompt, no variation - the exact message list the host would hand a
//! provider's `stream-completion` call is committed to the repository.
//! A change to prompt assembly, tool-call merging, or the record-to-
//! message mapping shows up as a file diff in review instead of as a
//! quiet cache break against a real provider that a fake provider
//! would never notice.
//!
//! Refresh deliberately with `UPDATE_SNAPSHOT=1 cargo test -p lca-core
//! --test assembly_snapshot` and read the diff before committing it.

use lca_core::assemble;
use lca_protocol::{Record, ToolResultStatus, ToolSource};

/// The prompt for the canonical session: ordinary instructions plus a
/// skill line, so the snapshot covers prompt-side content the way a
/// real session assembles it.
const SYSTEM_PROMPT: &str = "\
You are the LCA coding agent. Follow the repository's instructions.

# skill: commit-style
Write commit messages as one intent-bearing sentence.

Rules:
- answer in English
- never invent file paths";

/// The canonical history: a greeting turn, then a tool-using turn with
/// reasoning attached to the answer, plus records that must not reach
/// the wire at all (session markers, a permission decision).
fn canonical_records() -> Vec<Record> {
    vec![
        Record::SessionStart {
            v: 1,
            ts: 1_700_000_000_000,
            agent_version: "lca-1.0.0".into(),
            abi_version: "0.5".into(),
            working_dir: "/workspace/project".into(),
        },
        Record::User {
            v: 1,
            ts: 1_700_000_001_000,
            id: "u-1".into(),
            parent: None,
            content: "List the Rust files in src/.".into(),
            attachments: vec![],
            queue: None,
        },
        Record::Assistant {
            v: 1,
            ts: 1_700_000_002_000,
            id: "a-1".into(),
            parent: None,
            content: vec![],
            reasoning: Some("The user wants a listing; the shell tool fits.".into()),
            reasoning_signature: None,
            provider_thinking_level: None,
            model: Some("fixture-model".into()),
            provider: Some("openai-compatible".into()),
            usage: None,
        },
        Record::ToolCall {
            v: 1,
            ts: 1_700_000_002_500,
            id: "t-1".into(),
            parent: None,
            call_id: "call-1".into(),
            name: "shell".into(),
            arguments: "{\"command\":[\"ls\",\"src\"]}".into(),
            source: ToolSource::Builtin,
        },
        Record::ToolResult {
            v: 1,
            ts: 1_700_000_003_000,
            id: "r-1".into(),
            parent: None,
            call_id: "call-1".into(),
            status: ToolResultStatus::Ok,
            content: Some("main.rs\nlib.rs\n".into()),
            attachment: None,
            truncated: false,
            duration_ms: None,
            exit_code: None,
            nested: Vec::new(),
            full_output_path: None,
            images: Vec::new(),
        },
        Record::Assistant {
            v: 1,
            ts: 1_700_000_004_000,
            id: "a-2".into(),
            parent: None,
            content: vec![lca_protocol::ContentBlock::Text {
                text: "src/ holds main.rs and lib.rs.".into(),
            }],
            reasoning: None,
            reasoning_signature: None,
            provider_thinking_level: None,
            model: Some("fixture-model".into()),
            provider: Some("openai-compatible".into()),
            usage: None,
        },
        Record::Permission {
            v: 1,
            ts: 1_700_000_004_500,
            id: "p-1".into(),
            parent: None,
            action: "run ls in /workspace/project".into(),
            decision: lca_protocol::PermissionDecision::Denied,
            pattern: None,
        },
        Record::User {
            v: 1,
            ts: 1_700_000_005_000,
            id: "u-2".into(),
            parent: None,
            content: "Thanks.".into(),
            attachments: vec![],
            queue: None,
        },
    ]
}

#[test]
fn the_request_assembly_snapshot_never_drifts_silently() {
    let assembled = assemble(&canonical_records(), SYSTEM_PROMPT);
    let json = serde_json::to_string_pretty(&serde_json::json!({
        "messages": assembled.messages,
        "stable_prefix": assembled.stable_prefix,
        "compaction_seen": assembled.compaction_seen,
    }))
    .expect("assembly serializes")
        + "\n";

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("snapshots")
        .join("request-assembly.json");
    if std::env::var_os("UPDATE_SNAPSHOT").is_some() {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, &json).expect("write snapshot");
        return;
    }
    let committed = std::fs::read_to_string(&path).expect(
        "the committed snapshot is missing - run with UPDATE_SNAPSHOT=1 and commit the file",
    );
    assert_eq!(
        committed, json,
        "the assembled request drifted from tests/snapshots/request-assembly.json; \
         review what changed and refresh deliberately with UPDATE_SNAPSHOT=1"
    );
}

// Verifies: FR-CACHE-5/FR-CACHE-6 (the stable prefix ends at the compaction
// summary; a turn after the compaction stays in the dynamic suffix, so the
// new user message does not invalidate the cached prefix). A regression here
// is expensive and invisible in functional tests.
#[test]
fn after_compaction_a_new_turn_stays_outside_the_stable_prefix() {
    fn text(message: &lca_protocol::ChatMessage) -> String {
        message
            .content
            .iter()
            .filter_map(|block| match block {
                lca_protocol::ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    let records = vec![
        Record::User {
            v: 1,
            ts: 1,
            id: "u1".into(),
            parent: None,
            content: "old".into(),
            attachments: vec![],
            queue: None,
        },
        Record::Assistant {
            v: 1,
            ts: 2,
            id: "a1".into(),
            parent: None,
            content: vec![],
            reasoning: None,
            reasoning_signature: None,
            provider_thinking_level: None,
            model: None,
            provider: None,
            usage: None,
        },
        Record::Compaction {
            v: 1,
            ts: 3,
            id: "c1".into(),
            parent: None,
            replaced_from: "u1".into(),
            replaced_to: "a1".into(),
            first_kept_id: String::new(),
            read_files: Vec::new(),
            modified_files: Vec::new(),
            system_prompt: None,
            summary: "the summary".into(),
            strategy: "compaction-default".into(),
            usage: None,
        },
        Record::User {
            v: 1,
            ts: 4,
            id: "u2".into(),
            parent: None,
            content: "new turn".into(),
            attachments: vec![],
            queue: None,
        },
    ];
    let assembled = assemble(&records, "sys");
    let summary = assembled
        .messages
        .iter()
        .position(|message| text(message).contains("the summary"))
        .expect("the summary is on the wire");
    let new_turn = assembled
        .messages
        .iter()
        .position(|message| text(message) == "new turn")
        .expect("the new turn is on the wire");
    assert_eq!(
        assembled.stable_prefix,
        summary + 1,
        "everything through the summary is the stable prefix"
    );
    assert!(
        new_turn >= assembled.stable_prefix,
        "the new turn is in the dynamic suffix, not the cached prefix"
    );
}

// Verifies: FR-CTX-1 (a compaction summary is framed as the agent's own
// compacted memory, not as a bare user message - cycle-3 kink 2). The wire
// role stays `user`; the framing is what stops the model treating its own
// memory as hearsay.
#[test]
fn a_compaction_summary_is_framed_as_the_agents_own_memory() {
    fn text(message: &lca_protocol::ChatMessage) -> String {
        message
            .content
            .iter()
            .filter_map(|block| match block {
                lca_protocol::ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }
    let records = vec![
        Record::User {
            v: 1,
            ts: 1,
            id: "u1".into(),
            parent: None,
            content: "old".into(),
            attachments: vec![],
            queue: None,
        },
        Record::Compaction {
            v: 1,
            ts: 2,
            id: "c1".into(),
            parent: None,
            replaced_from: "u1".into(),
            replaced_to: "u1".into(),
            first_kept_id: String::new(),
            read_files: Vec::new(),
            modified_files: Vec::new(),
            system_prompt: None,
            summary: "the codeword is BANANA".into(),
            strategy: "compaction-default".into(),
            usage: None,
        },
    ];
    let assembled = assemble(&records, "sys");
    let summary = assembled
        .messages
        .iter()
        .find(|message| text(message).contains("BANANA"))
        .expect("the summary is on the wire");
    let body = text(summary);
    assert!(
        body.starts_with(
            "The conversation history before this point was compacted into the following summary:"
        ),
        "framed as compacted history, not a user note: {body}"
    );
    assert!(
        body.contains("<summary>") && body.contains("</summary>"),
        "self-describing tags: {body}"
    );
    assert!(body.contains("BANANA"), "the fact survives: {body}");
    assert_eq!(
        assembled.messages[0].role,
        lca_protocol::MessageRole::System,
        "the system prompt stays first across the boundary"
    );
    assert!(
        assembled
            .messages
            .iter()
            .any(|message| text(message) == "sys"),
        "and intact"
    );
}

// Verifies: FR-SESS-11 (a branch summary rides the new branch as
// context, and the abandoned path does not).
#[test]
fn a_branch_summary_is_injected_and_the_abandoned_path_is_absent() {
    fn text(message: &lca_protocol::ChatMessage) -> String {
        message
            .content
            .iter()
            .filter_map(|block| match block {
                lca_protocol::ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }
    // What a Display read hands assembly after branching at u1 with a
    // summary and continuing: the abandoned u2 never arrives.
    let records = vec![
        Record::User {
            v: 1,
            ts: 1,
            id: "u1".into(),
            parent: None,
            content: "start here".into(),
            attachments: vec![],
            queue: None,
        },
        Record::BranchSummary {
            v: 1,
            ts: 2,
            id: "s1".into(),
            parent: Some("u1".into()),
            from_id: Some("u2".into()),
            summary: "tried X".into(),
            usage: None,
        },
        Record::User {
            v: 1,
            ts: 3,
            id: "u3".into(),
            parent: Some("s1".into()),
            content: "try Y instead".into(),
            attachments: vec![],
            queue: None,
        },
    ];
    let assembled = assemble(&records, "sys");
    let bodies: Vec<String> = assembled.messages.iter().map(text).collect();
    assert!(
        bodies.iter().any(|body| body.contains("tried X")),
        "the abandoned lesson is on the wire: {bodies:?}"
    );
    assert!(
        bodies.iter().any(|body| body == "try Y instead"),
        "the new branch is on the wire: {bodies:?}"
    );
    assert!(
        !bodies.iter().any(|body| body.contains("abandoned message")),
        "nothing from the cut path leaks: {bodies:?}"
    );
}
