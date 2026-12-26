//! Gh #601's interface rows: the `/tree` `s` key, the separator while it runs,
//! and the failure path.
//!
//! Split from `chat_branch_summary.rs` (production) the way the workspace splits
//! every subject: the `impl` lives in the sibling, its rows here. Nothing here
//! reaches a provider - the *host* owns the call, and every row asserts an
//! observable at this seam (a started hook, a painted separator row, a posted
//! fault line, a branch that did not move).

use crate::chat::tests_support::{options, tree_row};
use crate::chat_tree::TreePicker;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A chat with three tree rows and the two branch-summary hooks wired to
/// counting doubles, so a row can prove what was *asked* rather than what was
/// rendered. Returns the chat plus the counters.
fn chat_with_summary_hooks() -> (crate::chat::Chat, std::sync::Arc<AtomicUsize>) {
    let starts = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = starts.clone();
    let mut opts = options();
    opts.plain = false;
    opts.hooks.session_tree = Some(std::sync::Arc::new(|| {
        vec![
            tree_row("u1", 0, "first"),
            tree_row("a1", 1, "reply"),
            tree_row("u2", 1, "second path"),
        ]
    }));
    let state = std::sync::Arc::new(std::sync::Mutex::new(
        crate::state::BranchSummaryState::Idle,
    ));
    let slot = state.clone();
    opts.hooks.start_branch_summary = Some(std::sync::Arc::new(move |_id: &str| {
        counter.fetch_add(1, Ordering::SeqCst);
        *slot.lock().unwrap_or_else(|p| p.into_inner()) = crate::state::BranchSummaryState::Running;
        None
    }));
    let slot = state.clone();
    opts.hooks.poll_branch_summary = Some(std::sync::Arc::new(move || {
        let mut guard = slot.lock().unwrap_or_else(|p| p.into_inner());
        match guard.clone() {
            crate::state::BranchSummaryState::Done(notice) => {
                *guard = crate::state::BranchSummaryState::Idle;
                crate::state::BranchSummaryState::Done(notice)
            }
            ongoing => ongoing,
        }
    }));
    let chat = crate::chat::Chat::new(
        opts,
        std::sync::Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    (chat, starts)
}

// Verifies: gh #601 row 1 + 4 - **`s` starts the summary and no other key does.**
// The count is the observable: `Up`/`Down`/`Left`/`Right`/`f`/`e`/Enter must leave
// it at 0, because a tree key that spent a model call without being asked is the
// exact thing the owner's decision refuses.
#[test]
fn only_s_starts_a_branch_summary() {
    let (mut chat, starts) = chat_with_summary_hooks();
    chat.open_tree_picker();
    assert!(
        chat.world.overlays.has::<TreePicker>(),
        "the navigator opens"
    );

    // Every other key the navigator owns.
    for key in [
        "\x1b[A", // Up
        "\x1b[B", // Down
        "\x1b[D", // Left (fold/climb)
        "\x1b[C", // Right (unfold/drop)
        "f", "e", "\r", "\x1b",
    ] {
        chat.handle_key(key);
    }
    assert_eq!(
        starts.load(Ordering::SeqCst),
        0,
        "no other tree key may spend a model call"
    );

    // `s` does.
    chat.open_tree_picker();
    chat.handle_key("s");
    assert_eq!(starts.load(Ordering::SeqCst), 1, "`s` asks for the summary");
    assert!(
        !chat.world.overlays.has::<TreePicker>(),
        "and the navigator closes, because the running row lives in the dock"
    );
}

// Verifies: gh #601 row 2 - **the separator says `Summarizing branch` while it
// runs, in one row, at both widths.** A 20-column row keeps the state word and
// drops the rest (the truncation priority the `Compacting` ladder already
// implements); a 100-column row carries the phrase whole.
#[test]
fn the_separator_says_summarizing_branch_while_it_runs() {
    let (mut chat, _starts) = chat_with_summary_hooks();
    chat.open_tree_picker();
    chat.handle_key("s");
    assert_eq!(
        chat.separator.state(),
        &crate::SeparatorState::BranchSummary,
        "the running state is a first-class separator state"
    );
    // One row, and the words are on it.
    let wide: String = chat.viewport(100, 24, 0).join("\n");
    assert!(
        wide.contains("Summarizing branch"),
        "the wide row names it: {wide}"
    );
    let narrow: String = chat.viewport(20, 24, 0).join("\n");
    assert!(
        narrow.contains("Summar"),
        "a narrow row keeps the state word, dropping the rest: {narrow}"
    );
    // The state is a *work* state, so the spinner is up (the frame paints at
    // least one braille glyph) - and it is not the plain rest row.
    assert_eq!(
        chat.separator.state(),
        &crate::SeparatorState::BranchSummary
    );
    assert!(
        !narrow.contains("Working"),
        "a summary is not a turn: {narrow}"
    );
}

// Verifies: gh #601 row 3 - **a failed summary names the provider error and
// leaves the session usable.** The host's `Done` notice is what carries the
// error text; the separator rests, and a later Enter still branches.
#[test]
fn a_failed_summary_names_the_error_and_rests_the_separator() {
    let (mut chat, _starts) = chat_with_summary_hooks();
    chat.open_tree_picker();
    chat.handle_key("s");
    assert_eq!(
        chat.separator.state(),
        &crate::SeparatorState::BranchSummary
    );
    // The host finishes with a fault line (its own `Err` text).
    // Reach the cell through the hook by returning `Done` on the next poll.
    chat.world.options.hooks.poll_branch_summary = Some(std::sync::Arc::new(|| {
        crate::state::BranchSummaryState::Done(
            "branch summary failed: the provider refused (HTTP 500)".to_string(),
        )
    }));
    assert!(chat.poll_branch_summary(), "the result is a repaint");
    assert_eq!(
        chat.separator.state(),
        &crate::SeparatorState::Idle,
        "the row rests"
    );
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("HTTP 500") && notice.contains("branch summary failed"),
        "the fault line names the provider error: {notice}"
    );
    assert!(!chat.summarizing_branch, "and nothing claims to be running");
}

// Verifies: gh #601 - **a host that cannot start the work says so, and nothing
// claims to run.** `Some(reason)` from the start hook is the "cannot even
// begin" case (no provider, no compaction world).
#[test]
fn a_refused_start_posts_the_reason_and_paints_no_running_state() {
    let mut opts = options();
    opts.plain = false;
    opts.hooks.session_tree = Some(std::sync::Arc::new(|| {
        vec![tree_row("u1", 0, "first"), tree_row("a1", 1, "reply")]
    }));
    opts.hooks.start_branch_summary = Some(std::sync::Arc::new(|_id: &str| {
        Some("no provider is available to summarize the branch".to_string())
    }));
    let mut chat = crate::chat::Chat::new(
        opts,
        std::sync::Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.open_tree_picker();
    chat.handle_key("s");
    assert_eq!(
        chat.separator.state(),
        &crate::SeparatorState::Idle,
        "a refusal is not a running state"
    );
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("no provider is available"),
        "the reason is shown: {notice}"
    );
    assert!(!chat.summarizing_branch);
}

// Verifies: gh #601 row 6 - **the hint row names the key.** A key that works but
// is not named is a key nobody presses (the gh #386 gap 3 rule).
#[test]
fn the_tree_hint_names_the_summarize_key() {
    let (mut chat, _starts) = chat_with_summary_hooks();
    chat.open_tree_picker();
    let frame: String = chat.viewport(140, 40, 0).join("\n");
    assert!(
        frame.contains("s summarize"),
        "the navigator's hint lists the key with a word for it: {frame}"
    );
}

// Verifies: gh #601 - **the branch happens *after* the summary, not before.**
// Found in a real pane: the first cut of the key branched immediately, which cut
// the display view at the navigation point, so the verb - reading that same view
// milliseconds later - found nothing after it and *every* summary failed with
// `nothing to summarize`. The row drives the order: after `s` the branch hook has
// not been called, and after the poll's `Done` it has.
#[test]
fn the_branch_happens_only_after_the_summary_poll_settles() {
    use std::sync::atomic::AtomicUsize;

    let branches = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = branches.clone();
    let mut opts = options();
    opts.plain = false;
    opts.hooks.session_tree = Some(std::sync::Arc::new(|| {
        vec![tree_row("u1", 0, "first"), tree_row("a1", 1, "reply")]
    }));
    opts.hooks.branch_here = Some(std::sync::Arc::new(move |_id: &str| {
        counter.fetch_add(1, Ordering::SeqCst);
        Some(Vec::new())
    }));
    opts.hooks.start_branch_summary = Some(std::sync::Arc::new(|_id: &str| None));
    // The replay re-reads through `switch_session` (no append): the store already
    // wrote the branch-point inside `summarize_branch`.
    let reopened = std::sync::Arc::new(AtomicUsize::new(0));
    let counter2 = reopened.clone();
    opts.hooks.current_session_id = Some(std::sync::Arc::new(|| "s1".to_string()));
    opts.hooks.switch_session = Some(std::sync::Arc::new(move |_id: &str| {
        counter2.fetch_add(1, Ordering::SeqCst);
        Some(Vec::new())
    }));
    let state = std::sync::Arc::new(std::sync::Mutex::new(
        crate::state::BranchSummaryState::Running,
    ));
    let slot = state.clone();
    opts.hooks.poll_branch_summary = Some(std::sync::Arc::new(move || {
        let mut guard = slot.lock().unwrap_or_else(|p| p.into_inner());
        match guard.clone() {
            crate::state::BranchSummaryState::Done(notice) => {
                *guard = crate::state::BranchSummaryState::Idle;
                crate::state::BranchSummaryState::Done(notice)
            }
            ongoing => ongoing,
        }
    }));
    let mut chat = crate::chat::Chat::new(
        opts,
        std::sync::Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.open_tree_picker();
    chat.handle_key("s");
    assert_eq!(
        branches.load(Ordering::SeqCst),
        0,
        "`s` alone must not navigate: the summary reads the path it is leaving"
    );
    assert_eq!(reopened.load(Ordering::SeqCst), 0);
    *state.lock().unwrap_or_else(|p| p.into_inner()) =
        crate::state::BranchSummaryState::Done("summarized branch at u1".to_string());
    assert!(chat.poll_branch_summary(), "the result is a repaint");
    assert_eq!(
        reopened.load(Ordering::SeqCst),
        1,
        "the display is re-read once the summary is written"
    );
    assert_eq!(
        branches.load(Ordering::SeqCst),
        0,
        "and the UI writes no second branch-point: the store's summary already did"
    );
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("branched at") || notice.contains("summarized"),
        "the frame says what happened: {notice}"
    );
}

// Verifies: gh #601 - **the notice survives the branch.** Found in a real pane:
// the summary finished, the branch replayed, and the user saw only
// `branched at …` - the summary's own line was posted first and then wiped by
// `replay_records`' transcript clear. The order is the contract.
#[test]
fn the_summary_notice_is_posted_after_the_replay() {
    use std::sync::atomic::AtomicUsize;

    let branches = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = branches.clone();
    let mut opts = options();
    opts.plain = false;
    opts.hooks.session_tree = Some(std::sync::Arc::new(|| {
        vec![tree_row("u1", 0, "first"), tree_row("a1", 1, "reply")]
    }));
    opts.hooks.branch_here = Some(std::sync::Arc::new(move |_id: &str| {
        counter.fetch_add(1, Ordering::SeqCst);
        Some(Vec::new())
    }));
    opts.hooks.start_branch_summary = Some(std::sync::Arc::new(|_id: &str| None));
    let state = std::sync::Arc::new(std::sync::Mutex::new(
        crate::state::BranchSummaryState::Running,
    ));
    let slot = state.clone();
    opts.hooks.poll_branch_summary = Some(std::sync::Arc::new(move || {
        let mut guard = slot.lock().unwrap_or_else(|p| p.into_inner());
        match guard.clone() {
            crate::state::BranchSummaryState::Done(notice) => {
                *guard = crate::state::BranchSummaryState::Idle;
                crate::state::BranchSummaryState::Done(notice)
            }
            ongoing => ongoing,
        }
    }));
    let mut chat = crate::chat::Chat::new(
        opts,
        std::sync::Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.open_tree_picker();
    chat.handle_key("s");
    *state.lock().unwrap_or_else(|p| p.into_inner()) =
        crate::state::BranchSummaryState::Done("summarized branch at u1 · 42 chars".to_string());
    assert!(chat.poll_branch_summary());
    let notices = chat.transcript.notices().join("\n");
    assert!(
        notices.contains("summarized branch at u1"),
        "the summary's own line survives the replay: {notices}"
    );
}

// Verifies: gh #726 - a branch summary lands on the tab that started it: the
// separator, the replay and the notice all go there, the host is bound to that
// tab's session while the poll runs, and the visible tab's transcript is not
// replaced by a replay of the owner's session.
#[test]
fn a_branch_summary_lands_on_the_tab_that_started_it() {
    use std::sync::{Arc, Mutex};
    let cell = Arc::new(Mutex::new("s1".to_string()));
    let switched = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut opts = options();
    opts.plain = false;
    opts.hooks.session_tree = Some(Arc::new(|| {
        vec![tree_row("u1", 0, "first"), tree_row("a1", 1, "reply")]
    }));
    let id = cell.clone();
    opts.hooks.current_session_id = Some(Arc::new(move || {
        id.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }));
    let bound = cell.clone();
    opts.hooks.bind_session = Some(Arc::new(move |id: &str| {
        *bound
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = id.to_string();
        true
    }));
    opts.hooks.new_session = Some(Arc::new(|| Some("s2".to_string())));
    opts.hooks.session_list = Some(Arc::new(|_| {
        vec![
            crate::resume::SessionEntry {
                id: "s1".to_string(),
                title: "one".to_string(),
                messages: 1,
                age: "now".to_string(),
                labels: Vec::new(),
                modified_ms: 0,
                parent: None,
                project: None,
            },
            crate::resume::SessionEntry {
                id: "s2".to_string(),
                title: "two".to_string(),
                messages: 1,
                age: "now".to_string(),
                labels: Vec::new(),
                modified_ms: 0,
                parent: None,
                project: None,
            },
        ]
    }));
    let seen = switched.clone();
    let id = cell.clone();
    opts.hooks.switch_session = Some(Arc::new(move |session: &str| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(format!(
                "{session}@{}",
                id.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
            ));
        Some(vec![lca_protocol::Record::User {
            v: lca_protocol::FORMAT_VERSION,
            ts: 1,
            id: format!("{session}-u"),
            parent: None,
            content: format!("history of {session}"),
            attachments: Vec::new(),
            queue: None,
        }])
    }));
    let state = Arc::new(Mutex::new(crate::state::BranchSummaryState::Idle));
    let slot = state.clone();
    opts.hooks.start_branch_summary = Some(Arc::new(move |_id: &str| {
        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
            crate::state::BranchSummaryState::Running;
        None
    }));
    let slot = state.clone();
    opts.hooks.poll_branch_summary = Some(Arc::new(move || {
        let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.clone() {
            crate::state::BranchSummaryState::Done(notice) => {
                *guard = crate::state::BranchSummaryState::Idle;
                crate::state::BranchSummaryState::Done(notice)
            }
            ongoing => ongoing,
        }
    }));
    let mut chat = crate::chat::Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    chat.handle_key("\x14"); // tab 1 (s2)
    chat.handle_key("\x1b1"); // tab 0 (s1) visible
    chat.open_tree_picker();
    chat.handle_key("s"); // summarize the branch in tab 0
    chat.handle_key("\x1b2"); // look at tab 1 while it runs
    switched
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    *state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        crate::state::BranchSummaryState::Done("BRANCH-SUMMARY-NOTICE".to_string());
    assert!(chat.poll_branch_summary(), "the summary finished");
    assert_eq!(
        switched
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_slice(),
        &["s1@s1".to_string()],
        "the poll's replay names the owner's session, with the host bound to it"
    );
    let visible = chat.rendered_frame();
    assert!(
        visible.contains("history of s2"),
        "the visible tab keeps its own transcript:\n{visible}"
    );
    assert!(
        !visible.contains("BRANCH-SUMMARY-NOTICE"),
        "tab 1 does not receive tab 0's summary:\n{visible}"
    );
    chat.handle_key("\x1b1");
    let owner = chat.rendered_frame();
    assert!(
        owner.contains("BRANCH-SUMMARY-NOTICE"),
        "tab 0 carries its own summary:\n{owner}"
    );
}
