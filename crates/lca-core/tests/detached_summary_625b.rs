//! A detached summary must not capture the turn (gh #625 §2).
//!
//! A background `/compact` or a `/tree` branch summary appends **while a turn is
//! running**. The turn's next record used to be stamped from the log's tail -
//! "whatever landed last" - so the answer was grafted onto the summary and the
//! user's own message was orphaned: the transcript showed the old exchange, then
//! the summary, then an answer that did not belong to anything the user said.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::*;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::{CompletionRequest, FORMAT_VERSION, Record};
use lca_provider::{BoxFuture, EventSender, Provider, ProviderError};
use lca_session::ViewMode;
use lca_testkit::fake_usage;

/// A provider that appends a **detached summary** to the session on its first
/// call, then answers with a tool call so the turn runs a second round - the
/// shape a background summarizer creates mid-turn.
struct SummarizesMidTurn {
    store: lca_session::SessionStore,
    session: lca_session::Session,
    appended: Mutex<bool>,
    calls: std::sync::atomic::AtomicUsize,
}

impl Provider for SummarizesMidTurn {
    fn name(&self) -> &str {
        "summarizing"
    }
    fn list_models(&self) -> Vec<lca_protocol::ModelInfo> {
        Vec::new()
    }
    fn stream(
        &self,
        _request: CompletionRequest,
        tx: EventSender,
    ) -> BoxFuture<Result<(), ProviderError>> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut first = self.appended.lock().unwrap_or_else(|p| p.into_inner());
        if call == 0 && !*first {
            *first = true;
            // The branch point + summary a `/tree` navigation appends: its own
            // chain, naming the turn it forked from (the turn's own user record,
            // whose id the store generated).
            let anchor = self
                .store
                .resolved(&self.session, lca_session::ViewMode::Display)
                .expect("read")
                .records
                .iter()
                .rev()
                .find(|r| matches!(r, Record::User { .. }))
                .and_then(|r| r.id().map(str::to_string))
                .expect("the turn's user record");
            self.store
                .branch_at(&self.session, &anchor)
                .expect("branch point");
            self.store
                .append(
                    &self.session,
                    Record::BranchSummary {
                        v: FORMAT_VERSION,
                        ts: lca_session::now_ms(),
                        id: "bs".to_string(),
                        parent: None,
                        from_id: Some(anchor.clone()),
                        summary: "the abandoned path learned X".to_string(),
                        usage: None,
                    },
                )
                .expect("branch summary");
        }
        drop(first);
        Box::pin(async move {
            let _ = tx
                .send(lca_protocol::StreamEvent::TextDelta {
                    delta: if call == 0 { "preamble" } else { "the answer" }.to_string(),
                })
                .await;
            if call == 0 {
                // Round two: a tool call, so the turn keeps writing records after
                // the summary landed.
                let _ = tx
                    .send(lca_protocol::StreamEvent::ToolCallStart {
                        call_id: "c1".to_string(),
                        name: "read".to_string(),
                    })
                    .await;
                let _ = tx
                    .send(lca_protocol::StreamEvent::ToolCallArgDelta {
                        call_id: "c1".to_string(),
                        delta: "{\"path\":\"inside.txt\"}".to_string(),
                    })
                    .await;
                let _ = tx
                    .send(lca_protocol::StreamEvent::ToolCallEnd {
                        call_id: "c1".to_string(),
                    })
                    .await;
            }
            let _ = tx
                .send(lca_protocol::StreamEvent::Usage {
                    usage: fake_usage(10, 5, 0, 0),
                })
                .await;
            Ok(())
        })
    }
}

struct Allow;
impl lca_permissions::PermissionPrompt for Allow {
    fn ask(&mut self, _: &lca_permissions::Action) -> lca_permissions::Decision {
        lca_permissions::Decision::Always
    }
    fn review_proposals(&mut self, _: &lca_permissions::ProposalDiff) -> bool {
        false
    }
}

struct Quiet;
impl lca_core::TurnSink for Quiet {
    fn on_event(&mut self, _: lca_core::TurnEvent) {}
}

struct Fixture {
    store: lca_session::SessionStore,
    session: lca_session::Session,
    project: PathBuf,
    grants: Arc<Mutex<lca_permissions::GrantStore>>,
    tools: lca_tools::ToolExecutor,
    config: lca_core::AgentConfig,
}

fn fixture(name: &str) -> Fixture {
    let root = scratch(name);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = lca_session::SessionStore::new(root.join("data"));
    let session = store.create_session(&project, "t").expect("session");
    let grants = Arc::new(Mutex::new(
        lca_permissions::GrantStore::open(&root.join("grants.json")).expect("grants"),
    ));
    let tools = lca_tools::ToolExecutor::new(
        Arc::new(lca_tools::NativeOps::default()),
        project.clone(),
        project.clone(),
        65536,
        Some(std::time::Duration::from_secs(30)),
    );
    let config = lca_core::AgentConfig {
        provider: "summarizing".to_string(),
        model: "faux-1".to_string(),
        retry_base_delay: std::time::Duration::ZERO,
        ..lca_core::AgentConfig::default()
    };
    Fixture {
        store,
        session,
        project,
        grants,
        tools,
        config,
    }
}

// Verifies: gh #625 §2 - **a background summary during a turn does not graft the
// answer.** The turn's records link to each other (its user record, its tool call,
// its result, its assistant), so the summary appears as its own fold and the
// user's message stays on the transcript.
#[tokio::test]
async fn a_background_compaction_during_a_turn_does_not_graft_the_answer() {
    let mut h = fixture("625b-graft");
    std::fs::write(h.project.join("inside.txt"), "notes").expect("write");
    let provider = SummarizesMidTurn {
        store: h.store.clone(),
        session: h.session.clone(),
        appended: Mutex::new(false),
        calls: std::sync::atomic::AtomicUsize::new(0),
    };
    let mut prompt = Allow;
    let mut sink = Quiet;
    let mut agent = lca_core::Agent::new(
        &h.store,
        &h.session,
        &provider,
        &mut h.tools,
        h.grants.clone(),
        &mut prompt,
        None,
        h.config.clone(),
    );
    let outcome = agent
        .run_turn("u-turn", &mut sink, &lca_tools::CancelFlag::new())
        .await;
    assert_eq!(outcome.status, lca_core::TurnStatus::Ok, "{outcome:?}");

    // The turn's user record is on the displayed transcript, and the answer's
    // parent is the record the turn itself wrote before it - never the summary.
    let displayed = h
        .store
        .resolved(&h.session, ViewMode::Display)
        .expect("display");
    let user = displayed
        .records
        .iter()
        .rev()
        .find(|r| matches!(r, Record::User { .. }))
        .expect("the turn's user record is displayed");
    let user_id = user.id().expect("an id").to_string();
    let assistants: Vec<&Record> = displayed
        .records
        .iter()
        .filter(|r| matches!(r, Record::Assistant { .. }))
        .collect();
    assert!(!assistants.is_empty(), "the turn wrote an answer");
    for assistant in &assistants {
        assert_ne!(
            assistant.parent(),
            Some("bs"),
            "no answer is grafted onto the detached summary"
        );
    }
    // The answer's chain reaches the user record.
    let last = assistants.last().expect("an assistant");
    let mut cursor = last.parent().map(str::to_string);
    let mut seen = Vec::new();
    while let Some(id) = cursor {
        seen.push(id.clone());
        cursor = displayed
            .records
            .iter()
            .find(|r| r.id() == Some(id.as_str()))
            .and_then(|r| r.parent().map(str::to_string));
    }
    assert!(
        seen.contains(&user_id),
        "the answer's ancestry reaches the turn's own user record ({user_id}): {seen:?}"
    );
}

// Verifies: gh #625 §2 - **a compaction that lands mid-turn stays on the turn's
// path, and a detached summary does not.** The converse of the row above, at the
// seam that decides it: `continuing_tip` reports the log's tip as the link target
// only when the tip's chain reaches the turn's own tail.
#[test]
fn a_mid_turn_compaction_continues_the_chain_but_a_summary_does_not() {
    let h = fixture("625b-continuing-tip");
    let user = Record::User {
        v: FORMAT_VERSION,
        ts: lca_session::now_ms(),
        id: "u-turn".to_string(),
        parent: None,
        content: "q".to_string(),
        attachments: Vec::new(),
        queue: None,
    };
    h.store.append(&h.session, user).expect("user");

    // A compaction appended mid-turn: its parent is stamped from the tip (the
    // turn's user record), so the chain reaches the anchor.
    h.store
        .append(
            &h.session,
            Record::Compaction {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: "cmp".to_string(),
                parent: None,
                replaced_from: "nothing".to_string(),
                replaced_to: "nothing".to_string(),
                first_kept_id: String::new(),
                read_files: Vec::new(),
                modified_files: Vec::new(),
                system_prompt: None,
                summary: "s".to_string(),
                strategy: "t".to_string(),
                usage: None,
            },
        )
        .expect("compaction");
    assert_eq!(
        h.store
            .continuing_tip(&h.session, "u-turn")
            .expect("read")
            .as_deref(),
        Some("cmp"),
        "a compaction that inherited the turn's tail continues the chain"
    );

    // A navigation: branch point + summary. The summary's chain starts at the
    // branch point's target, so it does not reach the turn's tail.
    h.store.branch_at(&h.session, "u-turn").expect("branch");
    h.store
        .append(
            &h.session,
            Record::BranchSummary {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: "bs".to_string(),
                parent: None,
                from_id: Some("u-turn".to_string()),
                summary: "abandoned".to_string(),
                usage: None,
            },
        )
        .expect("summary");
    assert_eq!(
        h.store.continuing_tip(&h.session, "cmp").expect("read"),
        None,
        "the summary's own chain does not continue the turn"
    );
}

// Verifies: gh #720 - an anchor 40 records back is found, and one more than
// 1 MiB before the end is still found; running out of a read window is never
// treated as a diverging branch.
#[test]
fn running_out_of_room_is_not_a_divergence() {
    let h = fixture("625b-out-of-room");
    h.store
        .append(
            &h.session,
            Record::User {
                v: FORMAT_VERSION,
                ts: lca_session::now_ms(),
                id: "u-turn".to_string(),
                parent: None,
                content: "turn".to_string(),
                attachments: Vec::new(),
                queue: None,
            },
        )
        .expect("u-turn");
    for index in 0..40 {
        h.store
            .append(
                &h.session,
                Record::User {
                    v: FORMAT_VERSION,
                    ts: lca_session::now_ms(),
                    id: format!("u{index}"),
                    parent: None,
                    content: format!("m{index}"),
                    attachments: Vec::new(),
                    queue: None,
                },
            )
            .expect("user");
    }
    assert_eq!(
        h.store
            .continuing_tip(&h.session, "u-turn")
            .expect("read")
            .as_deref(),
        Some("u39"),
        "the anchor 41 records back is found through the growing window"
    );

    let big = "x".repeat(100_000);
    for index in 0..13 {
        h.store
            .append(
                &h.session,
                Record::Custom {
                    v: FORMAT_VERSION,
                    ts: lca_session::now_ms(),
                    id: format!("big{index}"),
                    parent: None,
                    custom_type: "test".to_string(),
                    data: serde_json::json!(big),
                },
            )
            .expect("big record");
    }
    assert!(
        std::fs::metadata(h.session.log_path()).expect("log").len() > 1_200_000,
        "more than 1.2 MB of records after the anchor"
    );
    assert_eq!(
        h.store
            .continuing_tip(&h.session, "u-turn")
            .expect("read")
            .as_deref(),
        Some("big12"),
        "the tip still finds the anchor more than 1 MiB back"
    );
}
