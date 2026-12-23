//! Gh #394 AC4: branching back from `/tree` offers restore-code vs keep-files
//! and announces the choice and outcome. Fixtures come from the parent tests.

use std::sync::{Arc, Mutex};

use lca_protocol::CommandEffect;

use super::Chat;
use super::tests::{options, strip};
use crate::state::{Action, BranchChoice, TreeRow, TreeRowKind, UiOptions};
use lca_tui::engine::keybindings::KeybindingsManager;

fn row(id: &str, kind: TreeRowKind, text: &str, live: bool, live_leaf: bool) -> TreeRow {
    TreeRow {
        id: id.to_string(),
        depth: 0,
        kind,
        text: text.to_string(),
        call: None,
        label: None,
        live,
        live_leaf,
    }
}

/// Two turns in a flat tree, cursor opens on the live leaf (a2).
fn two_turn_rows() -> Vec<TreeRow> {
    vec![
        row("u1", TreeRowKind::User, "first question", true, false),
        row("a1", TreeRowKind::Assistant, "first answer", true, false),
        row("u2", TreeRowKind::User, "second question", true, false),
        row("a2", TreeRowKind::Assistant, "second answer", true, true),
    ]
}

type Branched = Arc<Mutex<Vec<String>>>;
type Commands = Arc<Mutex<Vec<(String, String)>>>;

/// A chat whose tree has two turns and whose branch hook records its calls.
fn branch_chat(slash: Vec<&str>, dialog: Vec<&str>) -> (Chat, Branched, Commands) {
    branch_chat_with_status(slash, dialog, false)
}

/// [`branch_chat`] with the revert extension's `checkpoint-status` query
/// answering available or retained-unavailable (gh #676).
fn branch_chat_with_status(
    slash: Vec<&str>,
    dialog: Vec<&str>,
    unavailable: bool,
) -> (Chat, Branched, Commands) {
    let mut opts: UiOptions = options();
    opts.slash_commands = slash.into_iter().map(str::to_string).collect();
    opts.dialog_commands = dialog.into_iter().map(str::to_string).collect();
    opts.hooks.session_tree = Some(Arc::new(two_turn_rows));
    let branched = Arc::new(Mutex::new(Vec::new()));
    let seen = branched.clone();
    opts.hooks.branch_here = Some(Arc::new(move |id: &str| {
        seen.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(id.to_string());
        Some(Vec::new())
    }));
    let commands = Arc::new(Mutex::new(Vec::new()));
    let recorded = commands.clone();
    opts.invoke_command = Arc::new(move |name: &str, argument: &str| {
        if argument.starts_with("checkpoint-status ") {
            let text = if unavailable {
                "checkpoint unavailable: checkpoint for turn 1 is no longer retained (keeps the last 8 turns); nothing restored"
            } else {
                "checkpoint available for turn 1"
            };
            return vec![CommandEffect::ShowWidget(text.to_string())];
        }
        recorded
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((name.to_string(), argument.to_string()));
        vec![CommandEffect::ShowWidget(format!(
            "reverted 2 file(s) to {argument} (1 restored, 1 removed): a.txt, b.txt"
        ))]
    });
    (
        Chat::new(opts, Arc::new(KeybindingsManager::new())),
        branched,
        commands,
    )
}

/// Open `/tree` and walk from the live leaf to the first row (turn 1).
fn open_and_select_first(chat: &mut Chat) {
    for c in "/tree".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(
        chat.world.overlays.has::<crate::state::TreePicker>(),
        "tree open"
    );
    chat.handle_key("k");
    chat.handle_key("k");
    chat.handle_key("k");
    assert_eq!(
        chat.world
            .overlays
            .get::<crate::state::TreePicker>()
            .and_then(|picker| picker.selected_id()),
        Some("u1".to_string())
    );
}

// Verifies: gh #394 AC4 - selecting an older tree row opens the two-option
// choice; the branch does not happen before an answer, and Escape cancels the
// whole branch-back with no state change.
#[test]
fn branching_back_to_an_older_turn_offers_restore_code_or_keep_files() {
    let (mut chat, branched, commands) = branch_chat(vec!["/revert"], vec!["revert"]);
    open_and_select_first(&mut chat);
    let action = chat.handle_key("\r");
    assert_eq!(action, Action::Continue);
    assert!(
        !chat.world.overlays.has::<crate::state::TreePicker>(),
        "the navigator closes behind the choice"
    );
    let choice = chat
        .world
        .overlays
        .get::<BranchChoice>()
        .expect("the branch-back choice opened");
    assert_eq!(choice.turn, 1, "target is turn 1");
    assert_eq!(choice.selected, 0, "restore is the default option");
    assert!(
        branched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty(),
        "no branch happened before the answer"
    );
    let frame = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(
        frame.contains("Restore code to that turn's checkpoint")
            && frame.contains("Keep the files as they are"),
        "both options are offered:\n{frame}"
    );

    // Escape cancels the whole branch-back.
    chat.handle_key("\x1b");
    assert!(!chat.world.overlays.has::<BranchChoice>());
    assert!(
        branched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty(),
        "cancelling did not branch"
    );
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("branch cancelled")),
        "{:?}",
        chat.last_notice()
    );
    assert!(
        commands
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty(),
        "cancelling ran no revert command"
    );
}

// Verifies: gh #394 AC4 - choosing Restore code runs the revert extension's
// command for that turn through the normal dispatch path and announces the
// outcome in the transcript (after the branch replay, so it survives).
#[test]
fn choosing_restore_code_runs_the_revert_extension_for_that_turn_and_announces_the_outcome() {
    let (mut chat, branched, commands) = branch_chat(vec!["/revert"], vec!["revert"]);
    open_and_select_first(&mut chat);
    chat.handle_key("\r"); // open choice
    chat.handle_key("\r"); // choose restore

    assert_eq!(
        branched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_slice(),
        ["u1"],
        "the branch landed on the selected older row"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !chat
        .last_notice()
        .as_deref()
        .is_some_and(|notice| notice.contains("reverted 2 file(s)"))
    {
        let _ = chat.poll_dialog_command();
        assert!(
            std::time::Instant::now() < deadline,
            "the outcome is announced: {:?}",
            chat.last_notice()
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(
        commands
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_slice(),
        [("revert".to_string(), "to-turn-record u1".to_string())],
        "the revert extension was asked for the selected row's record id"
    );
}

// Verifies: gh #394 AC4 - choosing Keep files runs no restore command, leaves
// the workspace alone, announces the choice, and still branches.
#[test]
fn choosing_keep_files_announces_the_choice_and_leaves_the_workspace_untouched() {
    let (mut chat, branched, commands) = branch_chat(vec!["/revert"], vec!["revert"]);
    open_and_select_first(&mut chat);
    chat.handle_key("\r"); // open choice
    chat.handle_key("j"); // keep files
    let choice = chat.world.overlays.get::<BranchChoice>().expect("open");
    assert_eq!(choice.selected, 1);
    chat.handle_key("\r");

    assert_eq!(
        branched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_slice(),
        ["u1"]
    );
    assert!(
        commands
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty(),
        "keep files runs no revert command"
    );
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("kept the files as they are")),
        "the choice is announced: {:?}",
        chat.last_notice()
    );
}

// Verifies: gh #394 AC4 - without the revert extension registered, choosing
// Restore is refused by name and branches nothing, while choosing Keep files
// still works and branches.
#[test]
fn restoring_without_the_revert_extension_is_refused_by_name_and_keep_files_still_works() {
    let (mut chat, branched, commands) = branch_chat(Vec::new(), Vec::new());
    open_and_select_first(&mut chat);
    chat.handle_key("\r"); // open choice
    chat.handle_key("\r"); // choose restore

    assert!(
        branched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty(),
        "the refused restore did not branch"
    );
    assert!(
        commands
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty(),
        "no command was dispatched without the extension"
    );
    assert_eq!(
        chat.last_notice().as_deref(),
        Some("no checkpoint extension installed — install revert to restore code"),
        "the refusal names the missing extension and what to install"
    );
    assert!(!chat.world.overlays.has::<BranchChoice>());

    // Re-open and keep the files: the branch still works.
    open_and_select_first(&mut chat);
    chat.handle_key("\r"); // open choice
    chat.handle_key("j"); // keep
    chat.handle_key("\r");
    assert_eq!(
        branched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_slice(),
        ["u1"],
        "Keep files proceeds"
    );
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("kept the files as they are")),
        "{:?}",
        chat.last_notice()
    );
}

// Verifies: gh #676 - the restore dialog asks the revert extension for the
// selected row's checkpoint status and marks an evicted/unavailable target by
// name (retention limit), defaults to Keep files, and Escape cancels cleanly
// with no branch and no command; choosing the unavailable restore also refuses
// without branching.
#[test]
fn the_tree_restore_dialog_marks_an_unavailable_turn_and_escape_cancels_untouched() {
    let (mut chat, branched, commands) =
        branch_chat_with_status(vec!["/revert"], vec!["revert"], true);
    open_and_select_first(&mut chat);
    chat.handle_key("\r"); // open choice
    let choice = chat
        .world
        .overlays
        .get::<BranchChoice>()
        .expect("the branch-back choice opened");
    assert_eq!(choice.turn, 1);
    assert!(
        choice.restore_unavailable.is_some(),
        "the status query marked restore unavailable"
    );
    assert_eq!(
        choice.selected, 1,
        "Keep files is the default when restore is unavailable"
    );
    let frame = strip(&chat.viewport(120, 30, 0)).join("\n");
    assert!(
        frame.contains("unavailable")
            && frame.contains("no longer retained")
            && frame.contains("keeps the last 8 turns"),
        "the dialog names the unavailable/retained state:\n{frame}"
    );
    assert!(
        branched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty(),
        "no branch before a choice"
    );
    assert!(
        commands
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty(),
        "the read-only status query is not a restore command"
    );

    // Escape cancels the whole branch-back, untouched.
    chat.handle_key("\x1b");
    assert!(!chat.world.overlays.has::<BranchChoice>());
    assert!(
        branched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty()
    );
    assert!(
        commands
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty()
    );
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("branch cancelled")),
        "{:?}",
        chat.last_notice()
    );

    // Re-open, move to the unavailable Restore row and choose it: it refuses
    // by name and still does not branch or dispatch a restore.
    open_and_select_first(&mut chat);
    chat.handle_key("\r");
    chat.handle_key("k"); // move from Keep (1) back to Restore (0)
    chat.handle_key("\r");
    assert!(
        branched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty(),
        "an unavailable restore never branches"
    );
    assert!(
        commands
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty(),
        "no restore command was dispatched"
    );
    assert!(
        chat.last_notice()
            .as_deref()
            .is_some_and(|notice| notice.contains("no longer retained")),
        "the refusal names retention: {:?}",
        chat.last_notice()
    );
}
