//! The **screen** capability domain (gh #168): the host import that lets a
//! granted guest read the rendered frame and queue raw keys through the
//! interface's `ScreenSource`. Every call is gated by the manifest grant and
//! recorded on refusal, like every other capability domain; this file only maps
//! the engine's answer onto the WIT error shape.

use lca_protocol::CapabilityError;

use crate::HostState;

use lca_ext_abi::host::serve_http::lca::host::screen::{
    Error as ScreenError, Frame as WitFrame, Host as ScreenHost,
};

fn screen_error(err: CapabilityError) -> ScreenError {
    match err {
        CapabilityError::NotGranted(detail) | CapabilityError::Permission(detail) => {
            ScreenError::NotGranted(detail)
        }
        CapabilityError::Invalid(detail) => ScreenError::Invalid(detail),
        CapabilityError::Io(detail)
        | CapabilityError::NotFound(detail)
        | CapabilityError::Timeout(detail) => ScreenError::Io(detail),
    }
}

impl ScreenHost for HostState {
    fn snapshot(&mut self) -> Result<Option<WitFrame>, ScreenError> {
        self.cap
            .screen_snapshot()
            .map_err(screen_error)
            .map(|snapshot| {
                snapshot.map(|snapshot| WitFrame {
                    cols: snapshot.cols,
                    rows: snapshot.rows,
                    lines: snapshot.lines,
                })
            })
    }

    fn send_keys(&mut self, data: String) -> Result<(), ScreenError> {
        self.cap.screen_send_keys(&data).map_err(screen_error)
    }
}
