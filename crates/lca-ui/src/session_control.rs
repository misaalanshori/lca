//! The session-control drain (gh #135): the interface loop calls this once per
//! iteration, hands the host's source the live session facts, and applies the
//! queued actions through the same paths user input uses.

use crate::chat::Chat;
use crate::run::TurnState;
use crate::state::{SessionControlAction, SessionControlView};

/// Drain queued session-control actions and apply them. Returns whether
/// anything changed (the caller requests a frame).
pub(crate) fn drain(chat: &mut Chat, turns: &mut TurnState) -> bool {
    let Some(poll) = chat.world.options.hooks.session_control.clone() else {
        return false;
    };
    let view = SessionControlView {
        session_id: chat.visible_session_id(),
        context_used: chat.context_used,
        turn_running: chat.turn_running,
    };
    let actions = poll(view);
    if actions.is_empty() {
        return false;
    }
    for action in actions {
        match action {
            SessionControlAction::SubmitPrompt(text) => {
                let _ = chat.control_submit_prompt(text);
            }
            SessionControlAction::SubmitPromptFor { session_id, text } => {
                let target = if chat.visible_session_id().as_deref() == Some(session_id.as_str()) {
                    Some(chat.visible_tab())
                } else {
                    chat.tabs
                        .iter()
                        .find(|tab| tab.session_id == session_id)
                        .map(|tab| tab.id)
                };
                if let Some(tab) = target {
                    let _ = chat.with_tab_state(tab, |chat| {
                        let _ = chat.control_submit_prompt(text);
                    });
                }
            }
            SessionControlAction::AbortTurn => {
                if chat.turn_running {
                    turns.aborted = true;
                    let _ = crate::overlays::abort(chat);
                    if let Some(cancel) = &turns.cancel {
                        cancel.cancel();
                    }
                }
            }
            SessionControlAction::AbortTurnFor { session_id } => {
                let owner_session = chat
                    .turn_tab
                    .and_then(|owner| chat.tab_index(owner))
                    .and_then(|index| chat.tabs.get(index))
                    .map(|tab| tab.session_id.as_str());
                if chat.turn_running && owner_session == Some(session_id.as_str()) {
                    turns.aborted = true;
                    let _ = crate::overlays::abort(chat);
                    if let Some(cancel) = &turns.cancel {
                        cancel.cancel();
                    }
                }
            }
            SessionControlAction::SwitchSession(id) => {
                chat.control_switch_session(&id);
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::run::TurnState;
    use crate::run::tests::{options, test_waker};
    use crate::state::{SessionControlAction, SessionControlPoll, SessionControlView};
    use lca_tui::engine::keybindings::KeybindingsManager;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    fn turn_state() -> TurnState {
        let (prompt_tx, prompt_rx) = std::sync::mpsc::sync_channel(1);
        let (_dialog_tx, dialog_rx) = std::sync::mpsc::channel();
        TurnState::new(prompt_tx, prompt_rx, dialog_rx, test_waker())
    }

    fn queue(
        queued: Arc<Mutex<VecDeque<SessionControlAction>>>,
        seen: Arc<Mutex<Vec<SessionControlView>>>,
    ) -> SessionControlPoll {
        Arc::new(move |view| {
            seen.lock().unwrap().push(view);
            queued.lock().unwrap().drain(..).collect()
        })
    }

    // Verifies: gh #135 - a queued submit-prompt reaches the same submit path a
    // typed prompt takes, and a queued switch-session moves the visible session
    // and says so; the poll sees the live session facts first.
    #[test]
    fn a_queued_session_control_submit_and_switch_reach_the_interface() {
        let queued = Arc::new(Mutex::new(VecDeque::from([
            SessionControlAction::SubmitPrompt("from the probe".to_string()),
            SessionControlAction::SwitchSession("s2".to_string()),
        ])));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut opts = options();
        opts.model_label = Arc::new(Mutex::new("p/m".into()));
        opts.hooks.current_session_id = Some(Arc::new(|| "s1".to_string()));
        opts.hooks.switch_session = Some(Arc::new(|id: &str| (id == "s2").then(Vec::new)));
        opts.hooks.session_control = Some(queue(queued.clone(), seen.clone()));
        let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
        chat.context_used = 77;
        let mut turns = turn_state();

        assert!(
            drain(&mut chat, &mut turns),
            "actions changed the interface"
        );
        let views = seen.lock().unwrap();
        assert_eq!(views.len(), 1, "one poll per drain");
        assert_eq!(
            views[0].session_id.as_deref(),
            Some("s1"),
            "the poll sees the live session id"
        );
        assert_eq!(views[0].context_used, 77);
        assert!(!views[0].turn_running);
        drop(views);

        let submitted = chat
            .take_submitted()
            .expect("the prompt reached the submit path");
        assert_eq!(submitted.text, "from the probe");
        assert_eq!(
            chat.visible_session_id().as_deref(),
            Some("s2"),
            "the switch moved the visible session"
        );
        assert!(
            chat.last_notice()
                .is_some_and(|notice| notice.contains("switched to session s2")),
            "and the switch named the new session"
        );
    }

    // Verifies: gh #135 - a queued abort-turn cancels the live turn's flag and
    // marks the turn aborted, and an abort with no turn running is a no-op.
    #[test]
    fn a_queued_abort_turn_cancels_the_running_turn() {
        let queued = Arc::new(Mutex::new(VecDeque::from([
            SessionControlAction::AbortTurn,
        ])));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut opts = options();
        opts.hooks.session_control = Some(queue(queued.clone(), seen.clone()));
        let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
        let mut turns = turn_state();
        let _ = drain(&mut chat, &mut turns);
        assert!(!turns.aborted, "an idle interface has no turn to abort");
        assert!(turns.cancel.is_none(), "and no cancel flag is armed");

        let flag = lca_tools::CancelFlag::new();
        turns.cancel = Some(flag.clone());
        chat.turn_running = true;
        queued
            .lock()
            .unwrap()
            .push_back(SessionControlAction::AbortTurn);
        assert!(drain(&mut chat, &mut turns));
        assert!(turns.aborted, "the loop marks the turn aborted");
        assert!(flag.is_cancelled(), "and cancels the turn's own flag");
        assert!(
            seen.lock()
                .unwrap()
                .last()
                .is_some_and(|view| view.turn_running),
            "the poll saw the running turn"
        );
    }
}
