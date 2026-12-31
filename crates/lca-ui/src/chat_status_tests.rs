//! Status-line coalescing, cost lines, and dropped-thinking rows (gh #402).

use super::{chat, options, strip};
use crate::state::Action;
use crate::transcript::Entry;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn chat_with_model_cycle() -> (crate::chat::Chat, Arc<AtomicUsize>) {
    let mut opts = options();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    opts.hooks.cycle_model = Some(Arc::new(move |_forward: bool| {
        let n = seen.fetch_add(1, Ordering::SeqCst) + 1;
        format!("model for this session: p/m{n}")
    }));
    (
        crate::chat::Chat::new(
            opts,
            Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
        ),
        count,
    )
}

fn status_rows(chat: &crate::chat::Chat) -> Vec<String> {
    chat.transcript
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            Entry::Status { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

// Verifies: gh #402 - two model changes in a row rewrite one status line.
#[test]
fn two_model_changes_in_a_row_share_one_line() {
    let (mut chat, _count) = chat_with_model_cycle();
    assert_eq!(chat.handle_key("\x10"), Action::Continue);
    assert_eq!(chat.handle_key("\x10"), Action::Continue);
    let rows = status_rows(&chat);
    assert_eq!(rows.len(), 1, "one coalesced status row: {rows:?}");
    assert!(rows[0].contains("p/m2"), "the latest model shows: {rows:?}");
    let frame = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert_eq!(
        frame.matches("model for this session").count(),
        1,
        "the frame paints one model change line:\n{frame}"
    );
}

// Verifies: gh #402 - a change, an answer, then a change starts a second line.
#[test]
fn a_model_change_an_answer_and_another_change_keep_two_lines() {
    let (mut chat, _count) = chat_with_model_cycle();
    assert_eq!(chat.handle_key("\x10"), Action::Continue);
    chat.transcript.push_user("an answer");
    assert_eq!(chat.handle_key("\x10"), Action::Continue);
    let rows = status_rows(&chat);
    assert_eq!(rows.len(), 2, "the answer broke the coalescing: {rows:?}");
    assert!(rows[0].contains("p/m1") && rows[1].contains("p/m2"));
}

// Verifies: gh #402 - compaction and branch-summary records carry a muted cost
// line both live and after a resume.
#[test]
fn a_compaction_and_branch_summary_paint_a_muted_cost_line() {
    let mut transcript = crate::transcript::Transcript::default();
    let usage = lca_protocol::Usage {
        input: 40_000,
        output: 5_200,
        cost: 0.14,
        ..Default::default()
    };
    transcript.replay_records(
        &[
            lca_protocol::Record::Compaction {
                v: 1,
                ts: 0,
                id: "c1".to_string(),
                parent: None,
                replaced_from: "u1".to_string(),
                replaced_to: "u2".to_string(),
                first_kept_id: String::new(),
                summary: "summary".to_string(),
                strategy: "llm".to_string(),
                usage: Some(usage.clone()),
                read_files: Vec::new(),
                modified_files: Vec::new(),
                system_prompt: None,
            },
            lca_protocol::Record::BranchSummary {
                v: 1,
                ts: 1,
                id: "b1".to_string(),
                parent: None,
                from_id: None,
                summary: "branch".to_string(),
                usage: Some(usage),
            },
        ],
        None,
    );
    let text = transcript
        .render(100, &crate::theme::Theme::default())
        .join("\n");
    assert!(
        text.contains("Compaction: 45,200 tokens billed (~$0.14)"),
        "the compaction cost line:\n{text}"
    );
    assert!(
        text.contains("Branch summary: 45,200 tokens billed (~$0.14)"),
        "the branch-summary cost line:\n{text}"
    );
    assert!(
        transcript
            .entries()
            .iter()
            .filter(|entry| matches!(entry, Entry::Muted(_)))
            .count()
            == 2,
        "both lines are muted entries"
    );
}

// Verifies: gh #402 - a provider's dropped-thinking count paints one line, and
// a repeated count is silent until it grows.
#[test]
fn a_provider_thinking_drop_paints_one_line_and_only_again_when_it_grows() {
    let mut chat = chat();
    chat.event(lca_protocol::TurnEvent::ExtensionEvent {
        extension: "provider".to_string(),
        event: "thinking-dropped".to_string(),
        detail: "2".to_string(),
    });
    let notices = chat.transcript.notices();
    assert_eq!(
        notices,
        vec!["the provider dropped thinking from 2 earlier answers".to_string()]
    );
    chat.event(lca_protocol::TurnEvent::ExtensionEvent {
        extension: "provider".to_string(),
        event: "thinking-dropped".to_string(),
        detail: "2".to_string(),
    });
    assert_eq!(
        chat.transcript.notices().len(),
        1,
        "a repeated count does not repeat the line"
    );
    chat.event(lca_protocol::TurnEvent::ExtensionEvent {
        extension: "provider".to_string(),
        event: "thinking-dropped".to_string(),
        detail: "3".to_string(),
    });
    assert_eq!(
        chat.transcript.notices().last().map(String::as_str),
        Some("the provider dropped thinking from 3 earlier answers")
    );
}
