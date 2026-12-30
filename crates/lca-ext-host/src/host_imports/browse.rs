//! The **browse** capability domain (gh #771): the host import that lets a
//! granted guest load user-approved pages and their files. Every call is gated
//! by the manifest grant and recorded on refusal; this file maps the engine's
//! answer onto the WIT error shape and checks the call's own cancellation scope
//! before a wait or ask.

use lca_tools::{BrowseError, BrowseRequest, BrowseResponse};

use crate::HostState;

use lca_ext_abi::host::browse::lca::host::browse::{
    Error as BrowseWitError, Host as BrowseHost, Request as WitRequest, Response as WitResponse,
};

fn browse_error(err: BrowseError) -> BrowseWitError {
    match err {
        BrowseError::NotGranted(detail) => BrowseWitError::NotGranted(detail),
        BrowseError::Permission(detail) => BrowseWitError::Permission(detail),
        BrowseError::Invalid(detail) => BrowseWitError::Invalid(detail),
        BrowseError::Dns(detail) => BrowseWitError::Dns(detail),
        BrowseError::Tls(detail) => BrowseWitError::Tls(detail),
        BrowseError::Timeout(detail) => BrowseWitError::Timeout(detail),
        BrowseError::Limit(detail) => BrowseWitError::Limit(detail),
        BrowseError::Io(detail) => BrowseWitError::Io(detail),
        BrowseError::Cancelled => BrowseWitError::Cancelled,
    }
}

impl HostState {
    fn call_cancelled(&self) -> bool {
        self.scope
            .as_ref()
            .is_some_and(|scope| scope.is_cancelled())
    }
}

impl BrowseHost for HostState {
    fn open_visit(&mut self, url: String, timeout_ms: u64) -> Result<u32, BrowseWitError> {
        if self.call_cancelled() {
            return Err(BrowseWitError::Cancelled);
        }
        self.cap
            .browse_open_visit(&url, timeout_ms)
            .map_err(browse_error)
    }

    fn seal_visit(&mut self, visit: u32) -> Result<(), BrowseWitError> {
        self.cap.browse_seal_visit(visit).map_err(browse_error)
    }

    fn close_visit(&mut self, visit: u32) {
        self.cap.browse_close_visit(visit);
    }

    fn start(&mut self, visit: u32, request: WitRequest) -> Result<u32, BrowseWitError> {
        if self.call_cancelled() {
            return Err(BrowseWitError::Cancelled);
        }
        let request = BrowseRequest {
            method: request.method,
            url: request.url,
            headers: request.headers,
            body: request.body,
            timeout_ms: request.timeout_ms,
            max_body_bytes: request.max_body_bytes,
        };
        self.cap.browse_start(visit, request).map_err(browse_error)
    }

    fn wait(&mut self, timeout_ms: u64) -> Result<Vec<u32>, BrowseWitError> {
        if self.call_cancelled() {
            return Err(BrowseWitError::Cancelled);
        }
        self.cap.browse_wait(timeout_ms).map_err(browse_error)
    }

    fn take(&mut self, request: u32) -> Result<WitResponse, BrowseWitError> {
        let response: BrowseResponse = self.cap.browse_take(request).map_err(browse_error)?;
        Ok(WitResponse {
            status: response.status,
            headers: response.headers,
            body: response.body,
        })
    }

    fn cancel(&mut self, request: u32) {
        self.cap.browse_cancel(request);
    }
}
