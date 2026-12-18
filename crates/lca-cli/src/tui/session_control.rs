//! The CLI host's session-control source (gh #135): the bridge between the
//! `lca:host/session-control` import and the interface loop.
//!
//! **Why queued actions, not inline calls.** The host import runs on a
//! blocking thread (a tool/hook call) or on the extension's driver thread while
//! the interface waits for a command's plan; either way, waiting on the
//! interface loop from inside the source would deadlock. So `submit-prompt`,
//! `abort-turn` and `switch-session` validate against the last published
//! snapshot and push an action into the bridge, returning at once; the loop
//! drains the queue on its next iteration (`lca_ui::run` -> `session_control::
//! drain`) and applies each action through the same paths user input uses.
//! `get-session-info` reads the snapshot the loop publishes every iteration.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_protocol::CapabilityError;
use lca_session::{Session, SessionStore};
use lca_tools::{SessionControlSource, SessionInfo};
use lca_ui::SessionControlAction;

/// The shared mailbox between the capability source and the interface loop.
#[derive(Default)]
pub(super) struct SessionControlBridge {
    info: Mutex<SessionInfo>,
    queue: Mutex<VecDeque<SessionControlAction>>,
}

impl SessionControlBridge {
    fn publish(&self, info: SessionInfo) {
        *self.info.lock().unwrap_or_else(|p| p.into_inner()) = info;
    }

    fn info(&self) -> SessionInfo {
        self.info.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn push(&self, action: SessionControlAction) {
        self.queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(action);
    }

    fn drain(&self) -> Vec<SessionControlAction> {
        self.queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
            .collect()
    }
}

/// The `SessionControlSource` the CLI installs on every loaded handle.
pub(super) struct CliSessionControl {
    bridge: Arc<SessionControlBridge>,
    store: Arc<SessionStore>,
    cwd: PathBuf,
    current_session: Arc<Mutex<Session>>,
}

impl CliSessionControl {
    pub(super) fn new(
        bridge: Arc<SessionControlBridge>,
        store: Arc<SessionStore>,
        cwd: PathBuf,
        current_session: Arc<Mutex<Session>>,
    ) -> Self {
        CliSessionControl {
            bridge,
            store,
            cwd,
            current_session,
        }
    }

    fn current_session_id(&self) -> String {
        crate::lock(&self.current_session).id().to_string()
    }
}

impl SessionControlSource for CliSessionControl {
    fn submit_prompt(&self, text: &str) -> Result<(), CapabilityError> {
        if text.trim().is_empty() {
            return Err(CapabilityError::Invalid(
                "cannot submit an empty prompt".to_string(),
            ));
        }
        if self.bridge.info().session_id.is_none() && self.current_session_id().is_empty() {
            return Err(CapabilityError::Io(
                "no active session is attached to this host".to_string(),
            ));
        }
        self.bridge
            .push(SessionControlAction::SubmitPrompt(text.to_string()));
        Ok(())
    }

    fn abort_turn(&self) -> Result<(), CapabilityError> {
        if !self.bridge.info().turn_running {
            return Err(CapabilityError::Invalid("no turn is running".to_string()));
        }
        self.bridge.push(SessionControlAction::AbortTurn);
        Ok(())
    }

    fn session_info(&self) -> SessionInfo {
        let mut info = self.bridge.info();
        if info.session_id.is_none() {
            let id = self.current_session_id();
            if !id.is_empty() {
                info.session_id = Some(id);
            }
        }
        info
    }

    fn switch_session(&self, id: &str) -> Result<(), CapabilityError> {
        if id.trim().is_empty() {
            return Err(CapabilityError::Invalid(
                "session id must not be empty".to_string(),
            ));
        }
        if self.bridge.info().turn_running {
            return Err(CapabilityError::Invalid(
                "a turn is running; finish or cancel it before switching".to_string(),
            ));
        }
        self.store
            .open_or_pending(&self.cwd, id)
            .map_err(|err| CapabilityError::Invalid(format!("unknown session `{id}`: {err}")))?;
        self.bridge
            .push(SessionControlAction::SwitchSession(id.to_string()));
        Ok(())
    }
}

impl super::Ui {
    /// The `UiHooks` poll that publishes the live session snapshot and drains
    /// queued session-control actions (gh #135).
    pub(super) fn session_control_poll(self: &Arc<Self>) -> lca_ui::SessionControlPoll {
        let bridge = self.session_control.clone();
        let identity = self.identity_cell.clone();
        let model = self.model_cell.clone();
        let window = self.context_window_cell.clone();
        let current_session = self.current_session.clone();
        Arc::new(move |view: lca_ui::SessionControlView| {
            let provider = identity.lock().unwrap_or_else(|p| p.into_inner()).clone();
            let model_id = model.lock().unwrap_or_else(|p| p.into_inner()).id.clone();
            let limit = *window.lock().unwrap_or_else(|p| p.into_inner());
            let session_id = view.session_id.or_else(|| {
                let id = crate::lock(&current_session).id().to_string();
                (!id.is_empty()).then_some(id)
            });
            let info = SessionInfo {
                context_used: session_id.as_ref().map(|_| view.context_used),
                session_id,
                provider: (!provider.is_empty()).then_some(provider),
                model: (!model_id.is_empty()).then_some(model_id),
                context_limit: (limit > 0).then_some(limit),
                turn_running: view.turn_running,
            };
            bridge.publish(info);
            bridge.drain()
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn sandbox(tag: &str) -> (Arc<SessionStore>, PathBuf) {
        let root = lca_testkit::scratch_path(&format!("lca-cli-session-control-{tag}"));
        let _ = std::fs::remove_dir_all(&root);
        let cwd = root.join("workspace");
        std::fs::create_dir_all(&cwd).expect("mkdir");
        (Arc::new(SessionStore::new(root)), cwd)
    }

    // Verifies: gh #135 - the CLI source validates against the live session
    // state and queues actions rather than blocking on the interface loop.
    #[test]
    fn the_cli_source_validates_and_queues_session_control_actions() {
        let (store, cwd) = sandbox("source");
        let current = store.create_session(&cwd, "one").expect("session");
        let current_session = Arc::new(Mutex::new(current));
        let bridge = Arc::new(SessionControlBridge::default());
        let source =
            CliSessionControl::new(bridge.clone(), store.clone(), cwd.clone(), current_session);

        assert!(matches!(
            source.submit_prompt("  "),
            Err(CapabilityError::Invalid(_))
        ));
        source.submit_prompt("hello").expect("queued");

        assert!(matches!(
            source.abort_turn(),
            Err(CapabilityError::Invalid(_))
        ));
        bridge.publish(SessionInfo {
            session_id: Some("s1".to_string()),
            turn_running: true,
            ..SessionInfo::default()
        });
        source.abort_turn().expect("queued");

        assert!(matches!(
            source.switch_session("missing"),
            Err(CapabilityError::Invalid(_))
        ));
        assert!(matches!(
            source.switch_session("s2"),
            Err(CapabilityError::Invalid(_))
        ));
        bridge.publish(SessionInfo {
            session_id: Some("s1".to_string()),
            turn_running: false,
            ..SessionInfo::default()
        });
        let second = store.create_session(&cwd, "two").expect("second session");
        let second_id = second.id().to_string();
        source
            .switch_session(&second_id)
            .expect("a known session queues a switch");
        assert_eq!(
            bridge.drain(),
            vec![
                SessionControlAction::SubmitPrompt("hello".to_string()),
                SessionControlAction::AbortTurn,
                SessionControlAction::SwitchSession(second_id),
            ],
            "every action reached the mailbox in order"
        );
    }
}
