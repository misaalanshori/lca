//! The session-turn feed's rules (gh #354, ADR-0052), row by row: the display
//! view it follows, the reasoning it excludes, the system prompt it drops, turns
//! as the unit, and the tail it keeps.
//!
//! Every row runs the **real store**: a hand-built `Vec<Record>` would prove what
//! this module does with a list, not what a session does. The rows that need a
//! branch or a context edit build them through `SessionStore`'s own functions,
//! exactly as the interface does.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use lca_protocol::{ContentBlock, FORMAT_VERSION, MessageRole, Record};
use lca_session::{SessionStore, ViewMode};
use lca_tools::TurnMessage;

fn session(name: &str) -> (SessionStore, lca_session::Session) {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    let store = SessionStore::new(root);
    let project = lca_testkit::scratch_path(&format!("{name}-project"));
    let _ = std::fs::remove_dir_all(&project);
    std::fs::create_dir_all(&project).expect("mkdir");
    let session = store.create_session(&project, "test").expect("create");
    (store, session)
}

fn user(id: &str, content: &str) -> Record {
    Record::User {
        v: FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        content: content.to_string(),
        attachments: Vec::new(),
        queue: None,
    }
}

fn assistant(id: &str, content: &str, reasoning: Option<&str>) -> Record {
    Record::Assistant {
        v: FORMAT_VERSION,
        ts: 2,
        id: id.to_string(),
        parent: None,
        content: vec![ContentBlock::Text {
            text: content.to_string(),
        }],
        reasoning: reasoning.map(str::to_string),
        reasoning_signature: reasoning.map(|_| "sig-should-not-travel".to_string()),
        provider_thinking_level: None,
        model: Some("test-model".to_string()),
        provider: Some("test".to_string()),
        usage: None,
    }
}

fn feed(
    store: &SessionStore,
    session: &lca_session::Session,
    max_turns: usize,
) -> Vec<TurnMessage> {
    let read = store.read_with(session, ViewMode::Display).expect("read");
    lca_core::recent_turns(&read.records, max_turns)
        .into_iter()
        .flatten()
        .collect()
}

fn texts(messages: &[TurnMessage]) -> Vec<String> {
    messages
        .iter()
        .map(|m| format!("{}={}", m.role.as_str(), m.text))
        .collect()
}

// Verifies: gh #354 row 1 (and FR-SESS-11) - the feed follows the tip, so an
// abandoned branch is not part of "the conversation" the document describes.
// Built through `summarize_branch`, the same call `/tree` uses to abandon one.
#[test]
fn the_feed_follows_the_tip_and_leaves_the_abandoned_branch_behind() {
    let (store, session) = session("core-turns-branch");
    store.append(&session, user("a", "first request")).unwrap();
    store
        .append(&session, assistant("b", "first answer", None))
        .unwrap();
    store.append(&session, user("c", "abandoned path")).unwrap();
    store
        .summarize_branch(&session, "a", "we tried the other thing")
        .unwrap();
    store.append(&session, user("d", "continued here")).unwrap();
    store
        .append(&session, assistant("e", "continued answer", None))
        .unwrap();

    let messages = feed(&store, &session, 200);
    let shown = texts(&messages);
    assert!(
        shown.contains(&"user=continued here".to_string()),
        "the live branch is in the feed: {shown:?}"
    );
    assert!(
        shown.contains(&"assistant=continued answer".to_string()),
        "and its answer: {shown:?}"
    );
    assert!(
        !shown.iter().any(|line| line.contains("abandoned path")),
        "the abandoned branch is out: {shown:?}"
    );
    // The record still exists in the log - this is the *feed* deciding, not a
    // missing record, which is what makes the row meaningful.
    let audit = store.resolved(&session, ViewMode::Audit).unwrap();
    assert!(
        audit
            .records
            .iter()
            .any(|r| matches!(r, Record::User { content, .. } if content == "abandoned path")),
        "the abandoned turn is still in the log"
    );
}

// Verifies: gh #354 - **the seam the host installs reads the display view.** The
/// rows above hand `recent_turns` a record list, which pins the builder but not the
/// source: a source that read the audit view (or raw log order) would pass every
/// one of them and still describe a conversation the agent never had. This row goes
/// through `StoreTurns` itself, with the abandoned branch present in the log.
#[test]
fn the_installed_source_reads_the_display_view_of_the_live_session() {
    let (store, session) = session("core-turns-source");
    store.append(&session, user("a", "first request")).unwrap();
    store
        .append(&session, user("b", "abandoned request"))
        .unwrap();
    store
        .summarize_branch(&session, "a", "we tried the other thing")
        .unwrap();
    store.append(&session, user("c", "live request")).unwrap();

    let source = lca_core::StoreTurns::new(
        std::sync::Arc::new(store),
        std::sync::Arc::new(std::sync::Mutex::new(session)),
    );
    let turns = lca_tools::TurnSource::recent_turns(&source, 200);
    let shown: Vec<String> = turns
        .iter()
        .flatten()
        .map(|m| format!("{}={}", m.role.as_str(), m.text))
        .collect();
    assert!(
        shown.contains(&"user=live request".to_string()),
        "{shown:?}"
    );
    assert!(
        !shown.iter().any(|line| line.contains("abandoned request")),
        "the source must read the display view, not the audit one: {shown:?}"
    );
}

// Verifies: gh #354 row 2 - a turn the context edit removed is absent from the
// feed. The display view suppresses compaction ranges; context edits are applied
// by the assembly the feed reuses, which is why this row would fail if the feed
// built its own text from raw records.
#[test]
fn a_turn_the_context_edit_removed_is_absent_from_the_feed() {
    let (store, session) = session("core-turns-edit");
    store.append(&session, user("a", "keep me")).unwrap();
    store.append(&session, user("b", "secret turn")).unwrap();
    store
        .append(
            &session,
            Record::ContextEdit {
                v: FORMAT_VERSION,
                ts: 3,
                id: "e1".to_string(),
                parent: None,
                target_id: "b".to_string(),
                replacement: None,
            },
        )
        .unwrap();
    store.append(&session, user("c", "keep me too")).unwrap();

    let messages = feed(&store, &session, 200);
    let shown = texts(&messages);
    assert!(shown.contains(&"user=keep me".to_string()), "{shown:?}");
    assert!(shown.contains(&"user=keep me too".to_string()), "{shown:?}");
    assert!(
        !shown.iter().any(|line| line.contains("secret turn")),
        "the edited-away turn is out: {shown:?}"
    );
}

// Verifies: gh #354 row 4 - reasoning is filtered, asserted **positively**: the
// turn is present and its reasoning is not. The signature goes with it: a
// document must not carry a replay artefact either.
#[test]
fn the_feed_carries_the_turn_and_not_its_reasoning() {
    let (store, session) = session("core-turns-reasoning");
    store.append(&session, user("a", "what is 2+2")).unwrap();
    store
        .append(
            &session,
            assistant("b", "it is 4", Some("private chain of thought")),
        )
        .unwrap();

    let messages = feed(&store, &session, 200);
    let answer = messages
        .iter()
        .find(|m| m.role == MessageRole::Assistant)
        .expect("the assistant turn is in the feed");
    assert_eq!(answer.text, "it is 4", "the text is the answer");
    assert!(
        !answer.text.contains("private chain of thought"),
        "reasoning must not travel: {:?}",
        answer.text
    );
    let flattened: String = messages.iter().map(|m| m.text.clone()).collect();
    assert!(
        !flattened.contains("sig-should-not-travel"),
        "and neither must its replay signature: {flattened:?}"
    );
}

// Verifies: gh #354 - `max_turns` counts **turns**, not messages, keeps the
// newest ones, and `0` answers nothing. A turn is its user message plus
// everything the agent did in response, so the last turn arrives whole.
#[test]
fn max_turns_keeps_the_newest_whole_turns_and_zero_answers_nothing() {
    let (store, session) = session("core-turns-count");
    for (turn, (u, a)) in [("u1", "a1"), ("u2", "a2"), ("u3", "a3")]
        .into_iter()
        .enumerate()
    {
        store
            .append(&session, user(&format!("u{turn}"), u))
            .unwrap();
        store
            .append(&session, assistant(&format!("a{turn}"), a, None))
            .unwrap();
    }

    let all = feed(&store, &session, 200);
    assert_eq!(
        texts(&all),
        vec![
            "user=u1",
            "assistant=a1",
            "user=u2",
            "assistant=a2",
            "user=u3",
            "assistant=a3"
        ],
        "oldest first, one turn after another"
    );
    let last_two = feed(&store, &session, 2);
    assert_eq!(
        texts(&last_two),
        vec!["user=u2", "assistant=a2", "user=u3", "assistant=a3"],
        "the newest two turns, each whole"
    );
    assert!(feed(&store, &session, 0).is_empty(), "zero means zero");
}

// Verifies: gh #354 - an empty or not-yet-started session answers an empty feed
// rather than an error (the guest turns that into its documented message).
#[test]
fn an_empty_session_answers_an_empty_feed() {
    let (store, session) = session("core-turns-empty");
    assert!(feed(&store, &session, 200).is_empty());
}

// Verifies: gh #354 - the host's system prompt is not conversation. It is
// rewritten per turn and quotes the agent's own configuration, and a handoff
// document must not publish it into the workspace.
#[test]
fn the_system_prompt_is_not_conversation() {
    let (store, session) = session("core-turns-system");
    store.append(&session, user("a", "hello")).unwrap();
    let messages = feed(&store, &session, 200);
    assert!(
        !messages.iter().any(|m| m.role == MessageRole::System),
        "no system message crosses the feed: {:?}",
        texts(&messages)
    );
    assert!(
        !messages
            .iter()
            .any(|m| m.text.contains("You are a terminal coding agent")),
        "and no text that only the system prompt carries: {:?}",
        texts(&messages)
    );
}

// Verifies: gh #354 - an assistant message that only asked for tools arrives with
// its calls attached (the document's summariser names what happened) instead of
// vanishing as an empty line.
#[test]
fn a_tool_call_rides_the_assistant_message_that_asked_for_it() {
    let (store, session) = session("core-turns-toolcall");
    store.append(&session, user("a", "run the tests")).unwrap();
    store
        .append(
            &session,
            Record::Assistant {
                v: FORMAT_VERSION,
                ts: 2,
                id: "b".to_string(),
                parent: None,
                content: Vec::new(),
                reasoning: None,
                reasoning_signature: None,
                provider_thinking_level: None,
                model: Some("test-model".to_string()),
                provider: Some("test".to_string()),
                usage: None,
            },
        )
        .unwrap();
    store
        .append(
            &session,
            Record::ToolCall {
                v: FORMAT_VERSION,
                ts: 3,
                id: "c".to_string(),
                parent: None,
                call_id: "call-1".to_string(),
                name: "shell".to_string(),
                arguments: "{\"command\":\"cargo test\"}".to_string(),
                source: lca_protocol::ToolSource::Builtin,
            },
        )
        .unwrap();
    store
        .append(
            &session,
            Record::ToolResult {
                v: FORMAT_VERSION,
                ts: 4,
                id: "d".to_string(),
                parent: None,
                call_id: "call-1".to_string(),
                status: lca_protocol::ToolResultStatus::Ok,
                content: Some("42 passed".to_string()),
                attachment: None,
                truncated: false,
                duration_ms: None,
                exit_code: Some(0),
                full_output_path: None,
                nested: Vec::new(),
                images: Vec::new(),
            },
        )
        .unwrap();

    let messages = feed(&store, &session, 200);
    let reply = messages
        .iter()
        .find(|m| m.role == MessageRole::Assistant)
        .expect("the assistant turn is there even with no text");
    assert_eq!(reply.text, "", "no invented text");
    assert_eq!(reply.tool_calls.len(), 1, "the call rides its message");
    assert_eq!(reply.tool_calls[0].name, "shell");
    let result = messages
        .iter()
        .find(|m| m.role == MessageRole::Tool)
        .expect("the result follows");
    assert_eq!(result.text, "42 passed");
    assert_eq!(result.tool_call_id.as_deref(), Some("call-1"));
}

// Verifies: gh #354 - a compaction summary stands in for the range it replaced,
// which is what "the conversation" means for a reader who was compacted: the
// summary is context, and the records it covers are gone from the display view.
#[test]
fn a_compaction_summary_stands_in_for_the_turns_it_replaced() {
    let (store, session) = session("core-turns-compaction");
    store.append(&session, user("a", "old request")).unwrap();
    store
        .append(&session, assistant("b", "old answer", None))
        .unwrap();
    store.append(&session, user("c", "new request")).unwrap();
    store
        .append(
            &session,
            Record::Compaction {
                v: FORMAT_VERSION,
                ts: 5,
                id: "s1".to_string(),
                parent: None,
                replaced_from: "a".to_string(),
                replaced_to: "b".to_string(),
                first_kept_id: "c".to_string(),
                read_files: Vec::new(),
                modified_files: Vec::new(),
                system_prompt: None,
                summary: "summarised: we did the old thing".to_string(),
                strategy: "test".to_string(),
                usage: None,
            },
        )
        .unwrap();

    let messages = feed(&store, &session, 200);
    let shown = texts(&messages);
    assert!(
        shown
            .iter()
            .any(|line| line.contains("summarised: we did the old thing")),
        "the summary is in the feed: {shown:?}"
    );
    assert!(
        !shown.iter().any(|line| line.contains("old request")),
        "the compacted range is out: {shown:?}"
    );
    assert!(
        shown.contains(&"user=new request".to_string()),
        "and what came after is in: {shown:?}"
    );
}
