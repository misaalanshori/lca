//! The outbound HTTP seam (gh #686): every HTTP request that leaves the host
//! goes through [`HttpTransport`], so the capability gate, consent, denial
//! records, pinning policy and redirect rules stay above the backend while the
//! native hyper/rustls/proxy stack and the browser's fetch backend sit below it.
//!
//! A backend follows these rules:
//! 1. Never follow a redirect. The gate checked one URL.
//! 2. Send `request.url`, not the caller's string. The gate decided on the
//!    parsed form, and two parsers can disagree about the host.
//! 3. Dropping the `start` future aborts the request. Dropping the body closes
//!    the stream.
//! 4. Dropping a `next_chunk` future loses no bytes. The next call continues;
//!    the engine relies on it because a timed-out read is not fatal.
//! 5. `max` is a request. The native backend returns one frame whole, as it did
//!    before this trait existed.
//! 6. No default `User-Agent`, no grant logic, no retries.

use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;

pub use http::{HeaderMap, HeaderName, HeaderValue, Method, Uri};

/// One transport operation's future, boxed so the trait stays object safe.
pub type TransportFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, TransportError>> + Send + 'a>>;

/// Outbound HTTP, below the capability gate.
pub trait HttpTransport: Send + Sync {
    /// Start one request the gate has allowed. Resolves at the response head.
    fn start(&self, request: OutboundRequest) -> TransportFuture<'_, OutboundResponse>;

    /// Whether this backend can see the addresses behind a name.
    fn address_policy(&self) -> AddressPolicy;

    /// Why this transport cannot send to `url` at all, whatever the grants say.
    /// Asked before the user is. Natively: a proxy variable that cannot be used
    /// (gh #733).
    fn preflight(&self, _url: &Uri) -> Result<(), String> {
        Ok(())
    }
}

/// The response body stream below the capability gate.
pub trait BodySource: Send {
    /// The next non-empty chunk; `None` at the end.
    fn next_chunk(&mut self, max: usize) -> TransportFuture<'_, Option<Vec<u8>>>;
}

/// One request that has passed the capability gate.
pub struct OutboundRequest {
    /// HTTP method.
    pub method: Method,
    /// The parsed URL the gate decided on; the backend sends this, never the
    /// caller's original string.
    pub url: Uri,
    /// Request headers, exact bytes as the caller supplied them (plus the
    /// engine's default `User-Agent` when none was set).
    pub headers: HeaderMap,
    /// Request body bytes.
    pub body: Vec<u8>,
    /// What the rebinding check saw. Empty means there is nothing to pin.
    pub checked_addresses: Vec<IpAddr>,
}

/// One response head and its streaming body.
pub struct OutboundResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response headers as received.
    pub headers: HeaderMap,
    /// The streaming body.
    pub body: Box<dyn BodySource>,
}

/// Whether a backend can see and pin the addresses behind a hostname.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressPolicy {
    /// The backend resolves and pins the addresses the gate checked.
    Pinned,
    /// The backend cannot see addresses (a browser hides them), so the engine
    /// decides from the host name alone.
    HostnameOnly,
}

/// Why a transport operation failed.
#[derive(Debug)]
pub enum TransportError {
    /// No response head; the text carries the whole cause chain.
    Connect(String),
    /// The stream broke after the head.
    Body(String),
    /// The server redirected and this transport cannot see where to.
    OpaqueRedirect,
    /// Nothing is installed.
    Unavailable,
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportError::Connect(text) | TransportError::Body(text) => {
                write!(formatter, "{text}")
            }
            TransportError::OpaqueRedirect => write!(formatter, "the server redirected"),
            TransportError::Unavailable => write!(formatter, "no transport is installed"),
        }
    }
}

impl std::error::Error for TransportError {}

/// The transport a new engine gets: a fresh native client (so each engine keeps
/// its own pool and pins) or the installed browser transport, with a refusing
/// stub when the page provided none.
#[must_use]
pub fn default_transport() -> Arc<dyn HttpTransport> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        Arc::new(native::HyperTransport::new())
    }
    #[cfg(target_arch = "wasm32")]
    {
        wasm::default()
    }
}

/// Install the browser's transport for this instance (once per instance).
///
/// # Errors
///
/// Returns the transport back when one was already installed.
#[cfg(target_arch = "wasm32")]
pub fn install(transport: Arc<dyn HttpTransport>) -> Result<(), Arc<dyn HttpTransport>> {
    wasm::install(transport)
}

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::{Proxies, ProxyEndpoint, ProxyError, base64_encode};

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::sync::{Arc, OnceLock};

    use http::Uri;

    use super::{
        AddressPolicy, HttpTransport, OutboundRequest, OutboundResponse, TransportError,
        TransportFuture,
    };

    /// The refusing stub a wasm engine gets when the page installed no transport.
    pub(super) struct StubTransport;

    impl HttpTransport for StubTransport {
        fn start(&self, _request: OutboundRequest) -> TransportFuture<'_, OutboundResponse> {
            Box::pin(async { Err(TransportError::Unavailable) })
        }

        fn address_policy(&self) -> AddressPolicy {
            AddressPolicy::HostnameOnly
        }

        fn preflight(&self, _url: &Uri) -> Result<(), String> {
            Ok(())
        }
    }

    static INSTALLED: OnceLock<Arc<dyn HttpTransport>> = OnceLock::new();

    pub(super) fn default() -> Arc<dyn HttpTransport> {
        INSTALLED
            .get()
            .cloned()
            .unwrap_or_else(|| Arc::new(StubTransport))
    }

    pub(super) fn install(transport: Arc<dyn HttpTransport>) -> Result<(), Arc<dyn HttpTransport>> {
        INSTALLED.set(transport)
    }
}
