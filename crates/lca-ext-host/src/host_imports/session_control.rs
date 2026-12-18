//! The **session-control** capability domain (gh #135): the host import that
//! lets a granted guest drive the active session through the interface's
//! `SessionControlSource`. Every call is gated by the manifest grant and
//! recorded on refusal, like every other capability domain; the adapter only
//! maps the engine's answer onto the WIT error shape.

use lca_protocol::CapabilityError;

use crate::HostState;

use lca_ext_abi::host::command::lca::host::session_control::{
    Error as SessionControlError, Host as SessionControlHost, SessionInfo as WitSessionInfo,
};

fn session_control_error(err: CapabilityError) -> SessionControlError {
    match err {
        CapabilityError::NotGranted(detail) | CapabilityError::Permission(detail) => {
            SessionControlError::NotGranted(detail)
        }
        CapabilityError::Invalid(detail) => SessionControlError::Invalid(detail),
        CapabilityError::Io(detail)
        | CapabilityError::NotFound(detail)
        | CapabilityError::Timeout(detail) => SessionControlError::Io(detail),
    }
}

impl SessionControlHost for HostState {
    fn submit_prompt(&mut self, text: String) -> Result<(), SessionControlError> {
        self.cap
            .session_control_submit(&text)
            .map_err(session_control_error)
    }

    fn abort_turn(&mut self) -> Result<(), SessionControlError> {
        self.cap
            .session_control_abort()
            .map_err(session_control_error)
    }

    fn get_session_info(&mut self) -> WitSessionInfo {
        let info = self.cap.session_control_info();
        WitSessionInfo {
            session_id: info.session_id,
            provider: info.provider,
            model: info.model,
            context_used: info.context_used,
            context_limit: info.context_limit,
            turn_running: info.turn_running,
        }
    }

    fn switch_session(&mut self, session_id: String) -> Result<(), SessionControlError> {
        self.cap
            .session_control_switch(&session_id)
            .map_err(session_control_error)
    }
}
