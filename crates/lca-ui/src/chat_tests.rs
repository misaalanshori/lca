use super::*;
use crate::state::PermissionModal;
use lca_protocol::CommandEffect;
use lca_protocol::{StopReason, ToolCall, ToolResult, TurnStatus};

// The shared fixtures live in `chat_tests_support.rs` (gh #575b, the piece
// gh #574 left behind): this file's rows cannot move without renaming them
// (it is a declared test module, `chat::tests::<row>`), but fixtures can,
// because no reported test name mentions them. The re-export keeps every
// sibling file's `use super::{chat, options, strip, tree_row}` unchanged.
pub(crate) use super::tests_support::options;
pub(super) use super::tests_support::{chat, chat_with_commands, strip, tree_row};

/// Gh #522: the frame is composed at the width its caller passes, not at a
/// remembered size. Declared here (a test module may own its own test modules)
/// because `chat.rs` sits exactly at gate 11's ceiling.
#[cfg(test)]
#[path = "chat_resize_tests.rs"]
mod resize;

#[test]
fn typing_edits_and_enter_submits() {
    let mut chat = chat();
    for c in "hello".chars() {
        assert_eq!(chat.handle_key(&c.to_string()), Action::Continue);
    }
    assert_eq!(chat.editor.text(), "hello");
    assert_eq!(chat.handle_key("\r"), Action::Submit);
    assert_eq!(
        chat.take_submitted()
            .map(|submitted| submitted.text)
            .as_deref(),
        Some("hello")
    );
    assert_eq!(chat.editor.text(), "");
}

#[test]
fn a_slash_command_dispatches_without_submitting() {
    let mut chat = chat();
    for c in "/help".chars() {
        chat.handle_key(&c.to_string());
    }
    assert_eq!(chat.handle_key("\r"), Action::Continue);
    // gh #234: the listing rides the transcript now, not the dock.
    let text: String = chat
        .transcript
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            crate::transcript::Entry::Notice(body) => Some(body.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("/model"), "{text}");
    assert!(chat.take_submitted().is_none());
}

// Verifies: FR-UI-9 - Tab completion covers slash commands, command
// arguments, and file paths, and shows the candidates in a menu.
#[test]
fn tab_applies_the_completion_popup() {
    let mut chat = chat();
    for c in "/mo".chars() {
        chat.handle_key(&c.to_string());
    }
    assert!(chat.editor.suggestions().is_some());
    chat.handle_key("\t");
    assert_eq!(chat.editor.text(), "/model ");
}

#[test]
fn argument_completion_offers_models() {
    let mut chat = chat();
    for c in "/model al".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\t");
    assert_eq!(chat.editor.text(), "/model alpha");
}

// Verifies: G2 (issue #3's safety half) - the `/model` completion menu
// shows the `model (provider)` label, but what Tab inserts is the raw id:
// a decorated insert would reach `/model <arg>` and be refused as an
// unknown model.
#[test]
fn model_completion_inserts_the_raw_id_and_shows_the_label() {
    let mut options = options();
    options.models = vec![crate::ModelRow::from((
        "deepseek-v4.1-flash".to_string(),
        "deepseek-v4.1-flash (openai-compatible)".to_string(),
    ))];
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));
    for c in "/model deep".chars() {
        chat.handle_key(&c.to_string());
    }
    let suggestions = chat.editor.suggestions().expect("the popup is open");
    assert_eq!(
        suggestions.items[0].label, "deepseek-v4.1-flash (openai-compatible)",
        "the menu row shows the label"
    );
    assert_eq!(
        suggestions.items[0].value, "deepseek-v4.1-flash",
        "the menu row's value is the raw id"
    );
    chat.handle_key("\t");
    assert_eq!(
        chat.editor.text(),
        "/model deepseek-v4.1-flash",
        "the insert is the raw id"
    );
}

// Verifies: gh #388 gap 3 - **`Escape` closes an autocomplete popup before it
// interrupts.** With a turn running and a completion popup open, the first Escape
// belongs to the popup; only the next one cancels. That is pi's rule and the
// issue's own words.
//
// **Red on the pre-cycle tree, measured**: the first Escape returned `CancelTurn`
// with the popup closing in the same keystroke, because the editor answered
// `EditorEvent::Changed` for a consumed key and the ladder then ran the same
// keystroke through `global_key`. The fix is a `Dismissed` variant the caller can
// tell apart from an edit.
#[test]
fn escape_closes_the_autocomplete_popup_before_it_interrupts() {
    let mut chat = chat();
    chat.turn_running = true;
    for c in "/mo".chars() {
        chat.handle_key(&c.to_string());
    }
    assert!(chat.editor.suggestions().is_some(), "the popup is open");

    assert_eq!(
        chat.handle_key("\x1b"),
        Action::Continue,
        "the first Escape closes the popup and leaves the turn running"
    );
    assert!(
        chat.editor.suggestions().is_none(),
        "and the popup really closed"
    );

    assert_eq!(
        chat.handle_key("\x1b"),
        Action::CancelTurn,
        "the second Escape interrupts, because there is no popup left"
    );
}

// Verifies: gh #388 gap 3 - **a user's history binding beats the app's binding while
// the editor is focused.** pi's rule (`custom-editor.ts`: "Explicit history bindings
// take precedence over app actions while the editor is focused. This lets users bind
// Ctrl+P even though it cycles models by default").
//
// `Ctrl+P` is `app.model.cycleForward` by default, so the user's override is what
// makes this a precedence question at all. Asserted as the **effect**: the editor's
// buffer shows the previous prompt, and no model-cycle notice was said.
//
// **Red on the pre-cycle tree, measured**: the app arm ran first, the editor never
// saw the key, and the notice was "model cycling is not available in this host".
#[test]
fn a_user_history_binding_beats_the_app_binding_while_the_editor_is_focused() {
    use std::collections::BTreeMap;
    let mut overrides = BTreeMap::new();
    overrides.insert(
        "tui.editor.historyPrevious".to_string(),
        vec!["ctrl+p".to_string()],
    );
    // The override has to reach the **manager**, not only the options map: `Chat::new`
    // takes the manager as its own argument, so an options-only override is a map
    // nothing reads (`KeybindingsManager::new()` ignores it).
    let mut chat = Chat::new(
        options(),
        Arc::new(KeybindingsManager::with_user_bindings(overrides)),
    );
    chat.turn_running = true;
    // One submitted prompt, so there is history to walk into.
    chat.editor.set_text("first prompt");
    chat.handle_key("\r");
    chat.take_submitted();
    chat.editor.set_text("draft");

    let action = chat.handle_key("\x10"); // Ctrl+P
    assert_eq!(
        action,
        Action::Continue,
        "the key is consumed, not submitted"
    );
    assert_eq!(
        chat.editor.text(),
        "first prompt",
        "the editor's history won, so the buffer holds the previous prompt"
    );
    assert!(
        !chat
            .last_notice()
            .unwrap_or_default()
            .contains("model cycling"),
        "and the app-level model cycle did not run: {:?}",
        chat.last_notice()
    );
}

#[test]
fn escape_cancels_a_running_turn() {
    let mut chat = chat();
    chat.turn_running = true;
    assert_eq!(chat.handle_key("\x1b"), Action::CancelTurn);
}

#[test]
fn ctrl_c_needs_two_taps_to_exit() {
    let mut chat = chat();
    assert_eq!(chat.handle_key("\x03"), Action::Continue);
    assert_eq!(chat.handle_key("\x03"), Action::Exit);
}

#[test]
fn reasoning_and_answer_are_separated() {
    let mut chat = chat();
    chat.on_turn_event(TurnEvent::ReasoningDelta(
        "line one\nline two\nline three\nline four".into(),
    ));
    chat.on_turn_event(TurnEvent::TextDelta("the answer".into()));
    chat.on_turn_event(TurnEvent::TurnEnded {
        status: TurnStatus::Ok,
        stop_reason: StopReason::Stop,
    });
    // R8: thinking is collapsed by default; expand to see it.
    chat.transcript.toggle_thinking_expanded();
    let text = strip(&chat.render(60)).join("\n");
    assert!(text.contains("line four"));
    assert!(text.contains("the answer"));
    assert!(!text.contains("line fourthe answer"));
}

#[test]
fn a_finished_tool_names_the_tool_not_the_call_id() {
    let mut chat = chat();
    chat.on_turn_event(TurnEvent::ToolStarted(ToolCall {
        call_id: "call-abc123".into(),
        name: "read".into(),
        arguments: "{\"path\":\"a.rs\"}".into(),
        parent_call_id: None,
    }));
    chat.on_turn_event(TurnEvent::ToolFinished(ToolResult::ok(
        "call-abc123",
        "body",
    )));
    let text = strip(&chat.render(80)).join("\n");
    assert!(text.contains("read"));
    assert!(!text.contains("abc123"));
}

#[test]
fn modals_composite_over_the_viewport() {
    let mut chat = chat();
    chat.world.show_permission("rm -rf /tmp/x".into());
    let viewport = chat.viewport(80, 24, 0);
    // In default scrollback mode, document length is preserved and overlays are bottom-anchored
    let text = strip(&viewport).join("\n");
    assert!(text.contains("rm -rf /tmp/x"));
}

// Verifies: S2 (issue #18) - dialogs are fully visible and centered in both
// scrollback (main-screen) and app-owned (alt-screen) modes, even at small terminal heights.
#[test]
fn dialogs_anchor_and_center_in_both_screen_modes() {
    let mut chat = chat();
    chat.world.show_permission("rm -rf /tmp/x".into());

    // 1. Main-screen (scrollback) mode at small height (12 rows)
    chat.screen_mode = false;
    let main_lines = chat.viewport(60, 12, 0);
    let main_text = strip(&main_lines).join("\n");
    assert!(
        main_text.contains("rm -rf /tmp/x"),
        "permission action is visible in main-screen mode"
    );
    assert!(
        main_text.contains("Allow this action?"),
        "modal title is visible in main-screen mode"
    );
    assert!(
        main_text.contains("╭─") && main_text.contains("╰─"),
        "modal frame is complete"
    );

    // 2. Alt-screen (fullscreen) mode at small height (12 rows)
    chat.screen_mode = true;
    let alt_lines = chat.viewport(60, 12, 0);
    let alt_text = strip(&alt_lines).join("\n");
    assert_eq!(
        alt_lines.len(),
        12,
        "alt screen sizes exactly to viewport height"
    );
    assert!(
        alt_text.contains("rm -rf /tmp/x"),
        "permission action is visible in alt-screen mode"
    );
    assert!(
        alt_text.contains("Allow this action?"),
        "modal title is visible in alt-screen mode"
    );
    assert!(
        alt_text.contains("╭─") && alt_text.contains("╰─"),
        "modal frame is complete"
    );
}

// Verifies: FR-UI-14 - `!cmd` runs and shows a bash card; `!!` is
// excluded from context.
#[test]
fn shell_mode_shows_a_bash_card() {
    let mut options = options();
    options.hooks.run_shell = Some(Arc::new(
        |cmd: &str, excluded: bool, sink: std::sync::mpsc::SyncSender<crate::state::ShellEvent>| {
            let _ = sink.send(crate::state::ShellEvent::Chunk(format!(
                "ran {cmd} excluded={excluded}"
            )));
            let _ = sink.send(crate::state::ShellEvent::Done(Some(0)));
            Arc::new(|| {}) as crate::state::ShellHandle
        },
    ));
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));
    for c in "!!echo hi".chars() {
        chat.handle_key(&c.to_string());
    }
    assert_eq!(chat.handle_key("\r"), Action::Continue);
    assert!(chat.shell_running());
    // R4: the output streams in on the loop's poll.
    assert!(chat.poll_shell());
    // Tool cards are collapsed by default (R8); expand to see the output.
    chat.transcript.toggle_tools_expanded();
    let text = strip(&chat.render(80)).join("\n");
    assert!(text.contains("bash"), "{text}");
    assert!(text.contains("echo hi"), "{text}");
    assert!(text.contains("excluded=true"), "{text}");
}

// Verifies: R4 - Escape cancels a running `!` command.
#[test]
fn escape_cancels_a_running_shell_command() {
    let mut options = options();
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = cancelled.clone();
    options.hooks.run_shell = Some(Arc::new(
        move |_cmd: &str,
              _excluded: bool,
              _sink: std::sync::mpsc::SyncSender<crate::state::ShellEvent>| {
            let flag = flag.clone();
            Arc::new(move || {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }) as crate::state::ShellHandle
        },
    ));
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));
    for c in "!sleep 9".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(chat.shell_running());
    chat.handle_key("\x1b");
    assert!(
        cancelled.load(std::sync::atomic::Ordering::SeqCst),
        "Escape called the cancel handle"
    );
}

// Verifies: R11 - modal focus: the modal owns keys while open, the editor
// regains them on close, and a key that only cancels the countdown keeps the
// responder alive.
#[test]
fn modal_focus_returns_to_the_editor_and_keeps_the_responder() {
    let mut chat = chat();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    chat.world.overlays.set(crate::state::PermissionModal {
        action: "rm -rf /tmp/x".into(),
        public_site: false,
        respond: Some(tx),
        remaining_auto_approve: Some(std::time::Duration::from_secs(30)),
        countdown_seen: None,
        ask_deadline: None,
    });
    // A key that is neither a decision nor Escape only cancels the countdown.
    for c in "xyz".chars() {
        chat.handle_key(&c.to_string());
    }
    assert!(
        chat.world.overlays.has::<PermissionModal>(),
        "the modal stays open"
    );
    assert_eq!(chat.editor.text(), "", "the modal owns the keys");
    // Deny closes the modal and reaches the waiting worker.
    chat.handle_key("d");
    assert!(!chat.world.overlays.has::<PermissionModal>());
    assert_eq!(rx.try_recv().ok(), Some(lca_permissions::Decision::Denied));
    // The editor receives keys again.
    for c in "hi".chars() {
        chat.handle_key(&c.to_string());
    }
    assert_eq!(chat.editor.text(), "hi");
}

// Verifies: R20 - `!!` tells the shell runner the command is excluded from
// the model's context.
#[test]
fn a_bang_bang_command_is_marked_excluded() {
    let mut options = options();
    let seen = Arc::new(std::sync::Mutex::new(None));
    let cell = seen.clone();
    options.hooks.run_shell = Some(Arc::new(
        move |cmd: &str,
              excluded: bool,
              sink: std::sync::mpsc::SyncSender<crate::state::ShellEvent>| {
            *cell.lock().unwrap_or_else(|p| p.into_inner()) = Some((cmd.to_string(), excluded));
            let _ = sink.send(crate::state::ShellEvent::Done(Some(0)));
            Arc::new(|| {}) as crate::state::ShellHandle
        },
    ));
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));
    for c in "!!ls".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert_eq!(
        *seen.lock().unwrap_or_else(|p| p.into_inner()),
        Some(("ls".to_string(), true))
    );
}

// Verifies: R20 - an aborted turn returns its queued message to the editor.
#[test]
fn an_aborted_turn_returns_the_queue_to_the_editor() {
    let mut chat = chat();
    chat.begin_turn(lca_protocol::steer_queue());
    chat.queue_submit("follow me".into(), lca_protocol::SubmitMode::FollowUp);
    assert_eq!(chat.pending.len(), 1);
    chat.restore_pending();
    assert!(chat.pending.is_empty());
    assert_eq!(chat.editor.text(), "follow me");
}

// Verifies: gh #9 (pi 1.0.0's `app.message.copy`) - Ctrl+X names a copy
// target only when the editor owns the keyboard, and the target is the
// sign-in URL on a waiting login screen, else the last assistant message
// as plain text. What actually reaches the clipboard is the loop's
// ladder (run.rs), tested there; this pins the target choice.
#[test]
fn ctrl_x_names_the_sign_in_url_or_the_last_assistant_message() {
    let mut chat = chat();
    assert!(
        chat.message_copy_key("\x18"),
        "Ctrl+X is pi's message-copy key"
    );
    assert!(
        !chat.message_copy_key("\x01"),
        "another key is not the copy key"
    );
    assert_eq!(chat.message_copy_text(), None, "nothing has been said yet");

    // The last assistant message, as plain text (the stored source, not
    // the rendered rows).
    chat.on_turn_event(lca_protocol::TurnEvent::TextDelta("the answer".into()));
    assert_eq!(
        chat.message_copy_text().as_deref(),
        Some("the answer"),
        "no selection involved: the last reply is the target"
    );

    // While a picker owns the keyboard, Ctrl+X is the picker's key.
    chat.world
        .overlays
        .set(crate::chat_pickers::ModelPicker::new(vec![
            crate::ModelRow::from(("m".to_string(), "m".to_string())),
        ]));
    assert!(
        !chat.message_copy_key("\x18"),
        "a picker owns the keyboard, so the key is not a copy"
    );
    chat.world.overlays.clear::<ModelPicker>();

    // On a waiting login screen the sign-in URL wins over the reply:
    // that is what the person is waiting on.
    chat.apply_login_next(LoginNext::Waiting {
        label: "Waiting for the browser...\n\nhttps://example.test/device?code=42".to_string(),
    });
    assert_eq!(
        chat.message_copy_text().as_deref(),
        Some("https://example.test/device?code=42"),
        "the waiting screen's URL is the copy target"
    );
}

// Verifies: FR-UI-15 - Ctrl+X Ctrl+E asks the loop for the external editor.
#[test]
fn ctrl_x_ctrl_e_opens_the_external_editor() {
    let mut chat = chat();
    assert_eq!(chat.handle_key("\x18"), Action::Continue); // Ctrl+X
    assert_eq!(chat.handle_key("\x05"), Action::ExternalEditor); // Ctrl+E
}

// Verifies: FR-UI-21 - `/fullscreen` toggles the screen mode and persists.
#[test]
fn fullscreen_toggles_and_persists() {
    let persisted = Arc::new(std::sync::Mutex::new(None));
    let sink = persisted.clone();
    let mut options = options();
    options.fullscreen = false;
    options.hooks.persist_screen_mode = Some(Arc::new(move |fullscreen| {
        *sink.lock().unwrap() = Some(fullscreen);
        Ok(())
    }));
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));
    assert!(!chat.screen_mode);
    for c in "/fullscreen".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(chat.screen_mode);
    assert_eq!(*persisted.lock().unwrap(), Some(true));
}

// Verifies: FR-UI-11 - Shift/Ctrl+Up and Shift/Ctrl+Down hop between the
// user's own messages.
//
// SANCTIONED CHANGE (gh #401): this row pinned `Alt+Up`/`Alt+Down` for the
// jump. `Alt+Up` is pi's `app.message.dequeue` key, so the jump's arrows
// lost their Alt spelling and keep Shift and Ctrl (the two LCA already
// bound). The row's intent - the arrow chords hop between prompts - is
// unchanged.
#[test]
fn the_arrow_chords_jump_between_prompts() {
    let mut chat = chat();
    chat.world.resize(80, 24);
    chat.transcript.push_user("first question");
    chat.transcript.append_text("an answer");
    chat.transcript.finish_assistant();
    chat.transcript.push_user("second question");
    assert!(chat.transcript.user_offsets(80, &chat.theme).len() >= 2);
    assert_eq!(chat.handle_key("\x1b[1;2A"), Action::Continue); // Shift+Up
    assert!(chat.jump_target.is_some());
    assert!(chat.take_jump_scroll(80, 24).is_some());
    assert_eq!(chat.handle_key("\x1b[1;2B"), Action::Continue); // Shift+Down
    assert!(chat.jump_target.is_some());
    assert_eq!(chat.handle_key("\x1b[1;5A"), Action::Continue); // Ctrl+Up
    assert!(chat.jump_target.is_some());
}

// Verifies: FR-UI-16 - `/tree` browses the live session's entry
// tree and selecting a row branches there in place (gh #37 phase 3:
// record rows replace the fork-directory rows; fork switching lives

// Verifies: FR-UI-18 - a permission prompt shows a visible, keyboard-interruptible countdown.
#[test]
fn permission_modal_shows_a_countdown() {
    let mut chat = chat();
    chat.world.overlays.set(crate::state::PermissionModal {
        action: "rm -rf /tmp/x".into(),
        public_site: false,
        respond: None,
        remaining_auto_approve: Some(std::time::Duration::from_secs(30)),
        countdown_seen: None,
        ask_deadline: None,
    });
    let viewport = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(viewport.contains("auto-approves in"), "{viewport}");
    // Requirement ids are for tests and docs, not for the person being
    // asked to approve something (manual tmux pass, 2026-10-01).
    assert!(!viewport.contains("FR-UI-18"), "{viewport}");
}

// Verifies: FR-UI-17 - `/theme` previews live and restores on cancel.
#[test]
fn theme_picker_previews_and_restores() {
    let mut chat = chat();
    let original = chat.theme_name.clone();
    for c in "/theme".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(chat.world.overlays.has::<ThemePicker>());
    let start = chat.world.overlays.get::<ThemePicker>().unwrap().selected;
    chat.handle_key("j");
    assert_eq!(
        chat.world.overlays.get::<ThemePicker>().unwrap().selected,
        (start + 1).min(crate::theme::THEMES.len() - 1)
    );
    assert_eq!(chat.theme_name, original, "preview does not commit");
    chat.handle_key("\x1b"); // Escape restores
    assert!(!chat.world.overlays.has::<ThemePicker>());
    assert_eq!(chat.theme_name, original);
}

// Verifies: pain point #4 - `/model` reads the live model-list hook, so a
// login's post-grant discovery reaches the picker without a restart.
#[test]
fn the_live_model_hook_feeds_the_picker() {
    let mut options = options();
    options.hooks.models = Some(Arc::new(|| {
        vec![
            crate::ModelRow::from(("live-a".to_string(), "live-a".to_string())),
            crate::ModelRow::from(("live-b".to_string(), "live-b (some-provider)".to_string())),
        ]
    }));
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));
    assert_eq!(
        chat.model_rows(),
        vec![
            crate::ModelRow::from(("live-a".to_string(), "live-a".to_string())),
            crate::ModelRow::from(("live-b".to_string(), "live-b (some-provider)".to_string())),
        ]
    );
    for c in "/model".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(chat.world.overlays.has::<ModelPicker>());
    // gh #232: the rows arrive on the background thread.
    chat.drain_model_refresh();
    let viewport = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(viewport.contains("live-a"), "{viewport}");
}

// Verifies: E3 - every picker overlay carries the shared hint row, so a
// swallowed slash command is no longer a surprise.
#[test]
fn pickers_show_the_hint_row() {
    let mut chat = chat();
    for c in "/theme".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let viewport = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(viewport.contains("enter apply"), "{viewport}");
    assert!(viewport.contains("esc restore"), "{viewport}");
    chat.handle_key("\x1b"); // close

    for c in "/model".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    let viewport = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(
        super::tests_support::flattened(&viewport).contains("type to filter"),
        "the legend names the filter affordance (it may wrap): {viewport}"
    );
}

// Verifies: R10 - the detected scheme sets the auto theme until an explicit
// pick wins.
#[test]
fn a_detected_scheme_sets_the_auto_theme() {
    let mut options = options();
    options.plain = false;
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));
    chat.apply_detected_scheme(lca_tui::engine::colors::ColorScheme::Light);
    assert_eq!(chat.theme_name, "light");
    chat.apply_detected_scheme(lca_tui::engine::colors::ColorScheme::Dark);
    assert_eq!(chat.theme_name, "dark");
    // An explicit pick wins over later detection.
    chat.set_theme("plain");
    chat.apply_detected_scheme(lca_tui::engine::colors::ColorScheme::Light);
    assert_eq!(chat.theme_name, "plain");
}

// Verifies: FR-UI-20 (the thinking level in the status area; R1)
#[test]
fn thinking_picker_sets_the_level() {
    let mut chat = chat();
    assert!(chat.thinking_level().is_none());
    for c in "/thinking".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    assert!(chat.world.overlays.has::<ThinkingPicker>());
    assert_eq!(
        chat.world
            .overlays
            .get::<ThinkingPicker>()
            .unwrap()
            .selected,
        0,
        "unset is the current row"
    );
    chat.handle_key("j"); // move to `off`
    chat.handle_key("\r");
    assert_eq!(chat.thinking_level().as_deref(), Some("off"));
    assert!(!chat.world.overlays.has::<ThinkingPicker>());
    let text = strip(&chat.render(120)).join("\n");
    assert!(
        text.contains("\u{2022} off"),
        "footer shows the level:\n{text}"
    );
}

// Verifies: E2 - the `/thinking` pick persists to the config file, and
// `unset` removes the key.
#[test]
fn thinking_pick_persists_to_config() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    let mut options = options();
    options.hooks.persist_setting = Some(Arc::new(move |key: &str, value: Option<String>| {
        sink.lock().unwrap().push((key.to_string(), value));
        Ok(())
    }));
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));
    for c in "/thinking".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    chat.handle_key("j"); // move to `off`
    chat.handle_key("\r");
    // Gh #397 §4.3: the pick shows on the frame and the write is queued behind
    // it, so the writer is asked on the *flush*, which the loop runs after the
    // paint.
    assert!(
        chat.has_pending_settings() && seen.lock().unwrap().is_empty(),
        "the value is on screen before the file hears about it"
    );
    chat.flush_pending_settings();
    assert_eq!(
        seen.lock().unwrap().last().unwrap(),
        &("thinking".to_string(), Some("off".to_string()))
    );
    // Re-open and choose unset (row 0): the key is removed.
    for c in "/thinking".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    chat.handle_key("k"); // back up to unset
    chat.handle_key("\r");
    chat.flush_pending_settings();
    assert_eq!(
        seen.lock().unwrap().last().unwrap(),
        &("thinking".to_string(), None)
    );
}

// Verifies: E2 - a committed `/theme` pick persists to the config file.
#[test]
fn theme_pick_persists_to_config() {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let sink = seen.clone();
    let mut options = options();
    options.hooks.persist_setting = Some(Arc::new(move |key: &str, value: Option<String>| {
        *sink.lock().unwrap() = Some((key.to_string(), value));
        Ok(())
    }));
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));
    for c in "/theme".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    chat.handle_key("\r"); // commit the highlighted row
    // Gh #397 §4.3: the commit is on screen already and the write is queued
    // behind the frame, so the flush is what hands it to the writer.
    assert!(
        chat.has_pending_settings(),
        "the value is shown before the file hears about it"
    );
    chat.flush_pending_settings();
    let seen = seen.lock().unwrap();
    let (key, value) = seen.as_ref().unwrap();
    assert_eq!(key, "ui.theme");
    assert!(value.is_some());
}

// Verifies: R2 - `/resume` opens a searchable session list and reports the
// resume command for the selected session.

// =============================================================================
// gh #27 (a): the prompt marker is two columns, so every editor row starts
// at the same visual column - the pad on the continuation rows, and the
// cursor marker's column following it.
// =============================================================================

/// Type `text` into the prompt, one key at a time.
fn type_prompt(chat: &mut Chat, text: &str) {
    for c in text.chars() {
        chat.handle_key(&c.to_string());
    }
}

/// The prompt's caret row and column, and that row's plain text.
fn caret_row(chat: &Chat, width: u16) -> (u16, String) {
    let (clean, pos) = lca_tui::engine::core::extract_cursor_position(&chat.render(width));
    let (row, col, _) = pos.expect("the prompt always carries the caret marker");
    (col, strip(&clean)[row as usize].clone())
}

// Verifies: gh #27 (a), gh #249 - line 1 opens with the frame's
// one-cell pad and line 2 carries the same single column, so no row
// steps back to column 0.
#[test]
fn every_editor_row_starts_at_the_marker_column() {
    let mut chat = chat();
    type_prompt(&mut chat, "alpha");
    chat.handle_key("\x1b[13;2u"); // shift+enter: a second prompt line
    type_prompt(&mut chat, "beta");

    chat.editor.cursor_up();
    chat.editor.cursor_line_start();
    let (column, row) = caret_row(&chat, 40);
    assert_eq!(column, 1, "the pad is one cell: {row:?}");
    assert_eq!(row, " alpha", "line 1 carries no prompt marker");

    chat.editor.cursor_down();
    chat.editor.cursor_line_start();
    let (column, row) = caret_row(&chat, 40);
    assert_eq!(
        column, 1,
        "a continuation line starts at the pad column, not column 0: {row:?}"
    );
    assert_eq!(row, " beta", "line 2 carries the same one-cell pad");
}

// Verifies: gh #27 (a), gh #249 - the cursor marker's column is
// uniform across every line of a multiline prompt: the same logical
// column reports the same raw cursor column on lines 1..n.
#[test]
fn the_cursor_column_is_uniform_across_every_editor_line() {
    let mut chat = chat();
    for (index, text) in ["alpha", "beta", "gamma"].iter().enumerate() {
        if index > 0 {
            chat.handle_key("\x1b[13;2u");
        }
        type_prompt(&mut chat, text);
    }

    // Start on the first line, so each `cursor_down` walks to the next one.
    chat.editor.cursor_line_start();
    chat.editor.cursor_up();
    chat.editor.cursor_up();

    let mut columns = Vec::new();
    for _ in 0..3 {
        chat.editor.cursor_line_start();
        for _ in 0..3 {
            chat.editor.cursor_right();
        }
        columns.push(caret_row(&chat, 40).0);
        chat.editor.cursor_down();
    }
    assert_eq!(
        columns,
        vec![4, 4, 4],
        "column 3 of the buffer, plus the one-cell pad, on every line: {columns:?}"
    );
}

// Verifies: gh #43 (pi's `/skill:name` colon form): the colon routes
// like the space form, so both reach the host's `skill` command with
// the name first.
#[test]
fn skill_colon_form_routes_like_the_space_form() {
    use std::sync::Mutex;
    let seen: std::sync::Arc<Mutex<Vec<(String, String)>>> =
        std::sync::Arc::new(Mutex::new(Vec::new()));
    let capture = seen.clone();
    let mut options = options();
    options.slash_commands = vec!["/skill".into()];
    options.invoke_command = std::sync::Arc::new(move |name, argument| {
        capture
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((name.to_string(), argument.to_string()));
        vec![CommandEffect::None]
    });
    let mut chat = Chat::new(options, std::sync::Arc::new(KeybindingsManager::new()));
    for c in "/skill:pdf-tools extract report.pdf".chars() {
        chat.handle_key(&c.to_string());
    }
    assert_eq!(chat.handle_key("\r"), Action::Continue);
    let seen = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(
        seen.as_slice(),
        &[(
            "skill".to_string(),
            "pdf-tools extract report.pdf".to_string()
        )],
        "colon form reaches the host as name + argument"
    );
}

// Verifies: gh #66 - `/hotkeys` prints the EFFECTIVE bindings: a rebound
// action shows its new key, not the default.
#[test]
fn hotkeys_shows_the_effective_rebound_key() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    use std::collections::BTreeMap;
    let mut user = BTreeMap::new();
    user.insert(
        "tui.editor.deleteCharBackward".to_string(),
        vec!["ctrl+q".to_string()],
    );
    let kb = std::sync::Arc::new(KeybindingsManager::with_user_bindings(user));
    let mut chat = Chat::new(options(), kb);
    for c in "/hotkeys".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
    // gh #234: the registry rides the transcript now, not the dock.
    let text: String = chat
        .transcript
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            crate::transcript::Entry::Notice(body) => Some(body.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("ctrl+q - Delete character backward"),
        "the rebound key is listed: {text}"
    );
    assert!(
        !text.contains("backspace - Delete character backward"),
        "the replaced default is not: {text}"
    );
}

// Verifies: gh #66 - a rebound key fires in the harness: with Backspace
// unbound and Ctrl+X bound to delete-backward, Ctrl+X deletes.
#[test]
fn a_rebound_key_fires() {
    use lca_tui::engine::keybindings::KeybindingsManager;
    use std::collections::BTreeMap;
    let mut user = BTreeMap::new();
    user.insert(
        "tui.editor.deleteCharBackward".to_string(),
        vec!["ctrl+q".to_string()],
    );
    let kb = std::sync::Arc::new(KeybindingsManager::with_user_bindings(user));
    let mut chat = Chat::new(options(), kb);
    for c in "ab".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\x11");
    assert_eq!(chat.editor.text(), "a", "Ctrl+Q deleted backward");
}

#[path = "chat_command_tests.rs"]
mod command_tests;

#[path = "chat_model_catalog_tests.rs"]
mod model_catalog_tests;

#[path = "chat_dialog_tests.rs"]
mod dialog_tests;

#[path = "chat_drawer_tests.rs"]
mod drawer_tests;

#[path = "chat_region_tests.rs"]
mod region_tests;

// Gh #409 §4.2: the delegate fleet's live footer rows.
#[path = "chat_fleet_tests.rs"]
mod fleet_tests;

// Gh #407 §4.4: the declarative tool-card override rows.
#[path = "chat_tool_card_tests.rs"]
mod tool_card_tests;

#[path = "chat_plan_tests.rs"]
mod plan_tests;

#[path = "chat_plan_choice_tests.rs"]
mod plan_choice_tests;

#[path = "chat_resume_stream_tests.rs"]
mod resume_stream_tests;

// Gh #395 slice 4: `Tab` widens `/resume` to every project.
#[path = "chat_resume_scope_tests.rs"]
mod resume_scope_tests;

// Gh #395 slice 4: `Ctrl+R` renames the highlighted session in place.
#[path = "chat_resume_rename_tests.rs"]
mod resume_rename_tests;

// Gh #395 slice 5: search reaches the conversation, lazily and in batches.
#[path = "chat_resume_search_tests.rs"]
mod resume_search_tests;

#[path = "chat_tooltip_tests.rs"]
mod tooltip_tests;

#[path = "chat_overlay_tests.rs"]
mod overlay_tests;

#[path = "chat_overlay_hover_tests.rs"]
mod overlay_hover_tests;

// gh #373 gap 6: the overlay visibility predicates, split at the ceiling.
#[path = "chat_panel_tests.rs"]
mod panel_tests;

// gh #372 bug 2 (the padding follows its reason), split at the ceiling.
#[path = "chat_padding_tests.rs"]
mod padding_tests;

// Gh #398 gap 1: the sign-in URL over SSH/tmux (one-key exact copy, in-place
// confirmation, and a clickable label only where clicking works).
#[path = "chat_auth_url_tests.rs"]
mod auth_url_tests;

// Gh #398 gap 2: a multi-step login keeps its trail (and a secret stays masked).
#[path = "chat_login_trail_tests.rs"]
mod login_trail_tests;

// Gh #637: one login surface at a time - a step applies to the surface that
// owns it, and an ending step spills the trail.
#[path = "chat_login_surface_tests.rs"]
mod login_surface_tests;

#[path = "chat_persona_tests.rs"]
mod persona_tests;

#[path = "chat_picker_hover_tests.rs"]
mod chat_picker_hover_tests;
#[path = "chat_mcp_tests.rs"]
mod mcp_tests;
#[path = "chat_picker_scroll_tests.rs"]
mod picker_scroll_tests;
#[path = "chat_settings_filter_tests.rs"]
mod settings_filter_tests;
// Gh #637: the filtered list's two index kinds.
#[path = "chat_picker_index_tests.rs"]
mod picker_index_tests;
// Gh #386 gap 3: the `/settings` description footer.
#[path = "chat_settings_footer_tests.rs"]
mod settings_footer_tests;
// Gh #397: the `/settings` project-override row.
#[path = "chat_project_override_tests.rs"]
mod project_override_tests;
#[path = "chat_toast_tests.rs"]
mod toast_tests;

// Gh #634: `tick_permission`'s two clocks - the FR-UI-18 countdown, and the
// withdrawal of a modal whose asker gave up.
#[path = "chat_poll_tests.rs"]
mod poll_tests;

// Gh #397: value-preserving cycles and stepped settings wizards.
#[path = "chat_wizard_tests.rs"]
mod wizard_tests;

// Gh #395 gap 1: threaded forks in `/resume`.
#[path = "chat_resume_tree_tests.rs"]
mod resume_tree_tests;

// The `/resume` overlay row, split from `chat_overlay_tests.rs` at the ceiling.
#[path = "chat_resume_wired_tests.rs"]
mod resume_wired_tests;

// Gh #400 gaps 2 and 3: the expandable header and its collision notices.
#[path = "chat_header_tests.rs"]
mod header_tests;

#[path = "chat_hub_tests.rs"]
mod hub_tests;

#[cfg(test)]
#[path = "chat_jump_tests.rs"]
mod jump_tests;
#[path = "chat_viewport_tests.rs"]
mod viewport_tests;

#[path = "chat_label_tests.rs"]
mod label_tests;

#[path = "chat_steering_tests.rs"]
mod steering_tests;

#[path = "chat_queue_tests.rs"]
mod queue_tests;

#[path = "chat_tree_tests.rs"]
mod tree_tests;

#[path = "chat_extman_tests.rs"]
mod extman_tests;

// Gh #397 slice 3: the `/config` resource manager.
#[path = "chat_config_tests.rs"]
mod config_tests;

// Gh #397 slice 4: empty-state and collection-summary copy.
#[path = "chat_copy_tests.rs"]
mod copy_tests;

#[path = "chat_tab_tests.rs"]
mod tab_tests;

#[path = "chat_resume_tests.rs"]
mod resume_tests;

// Verifies: gh #41 (a model without `high` thinking does not offer
// it): the picker hides unsupported levels instead of merely
// clamping after the fact.
#[test]
fn a_model_without_high_thinking_does_not_offer_it() {
    let mut chat = chat();
    chat.world.options.hooks.thinking_offered = Some(std::sync::Arc::new(|| {
        vec!["off".to_string(), "low".to_string()]
    }));
    chat.open_thinking_picker();
    let picker = chat
        .world
        .overlays
        .get::<ThinkingPicker>()
        .expect("the picker opens");
    assert_eq!(picker.offered, vec!["off".to_string(), "low".to_string()]);
    assert!(
        !picker.offered.iter().any(|level| level == "high"),
        "high is hidden, not offered: {:?}",
        picker.offered
    );
}

// Verifies: gh #41 (no offered set means every level, the historical
// behavior for models without a configured set).
#[test]
fn a_model_without_a_set_offers_every_level() {
    let mut chat = chat();
    chat.open_thinking_picker();
    let picker = chat
        .world
        .overlays
        .get::<ThinkingPicker>()
        .expect("the picker opens");
    assert_eq!(picker.offered.len(), 7, "unset + six levels");
    assert!(picker.offered.contains(&"high".to_string()));
}

// Verifies: gh #225 - the first C-c clears composer text (the hint's
// promise); empty-armed C-c exits on the second tap.

#[path = "chat_ctrl_c_tests.rs"]
mod ctrl_c_tests;

// Gh #382 AC1: the composer viewport cap and its embedded overflow labels.
#[path = "chat_editor_view_tests.rs"]
mod editor_view_tests;

#[path = "dock_tests.rs"]
mod dock_tests;

#[path = "key_hint_tests.rs"]
mod key_hint_tests;

// Gh #496: the live compaction marker. In its own file because the fixture it
// needs (`chat()`) is here and `chat_tests.rs` is near the line ceiling.
#[path = "chat_compaction_tests.rs"]
mod compaction_tests;

// Gh #396: `/thinking`'s save-as-default and the two pickers' footer hints. In its
// own file because the fixture it needs (`chat()`) is here and this file is near
// the line ceiling.
#[path = "chat_thinking_save_tests.rs"]
mod thinking_save_tests;

// Gh #403 gap 4: `Ctrl+Z` asks the loop to suspend, in every dialect.
#[path = "chat_keybindings_suspend_tests.rs"]
mod suspend_tests;

// Gh #371 bug 3: exactly one `CURSOR_MARKER` per frame, owned by whichever
// field has the keyboard (the IME anchor).
#[path = "chat_focus_tests.rs"]
mod focus_tests;

// Gh #371 bug 4: the caret's form as a display tuning - the interface's half of
// the config path.
#[path = "chat_hardware_cursor_tests.rs"]
mod hardware_cursor_tests;
// Gh #333: a tab switch closes every transient overlay.
#[path = "overlay_registry_tests.rs"]
mod overlay_close_tests;

#[cfg(test)]
#[path = "chat_truncation_tests.rs"]
mod truncation_tests;

#[cfg(test)]
#[path = "chat_error_digest_tests.rs"]
mod error_digest_tests;

// Gh #397 slice 2: theme pairs, preview bursts, and hot reload.
#[path = "chat_theme_tests.rs"]
mod theme_tests;

// Gh #407 §4.4: the composer-row override (editor-component) rows.
#[cfg(test)]
#[path = "chat_composer_tests.rs"]
mod composer_tests;
#[cfg(test)]
#[path = "chat_dialog_gap_398_tests.rs"]
mod dialog_gap_398_tests;
