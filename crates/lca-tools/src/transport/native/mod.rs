//! Native outbound HTTP: hyper, rustls, the proxy connector and the pinned
//! resolver, all below [`super::HttpTransport`].

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use http::Uri;
use http_body_util::{BodyExt as _, Full};
use hyper_util::client::legacy::Client;

use lca_protocol::CapabilityError;

use super::{
    AddressPolicy, BodySource, HttpTransport, OutboundRequest, OutboundResponse, TransportError,
    TransportFuture,
};

mod pins;
mod proxy;
mod proxy_rules;
mod tls;

pub(crate) use pins::PinnedAddress;
pub(crate) use proxy::ProxyTcp;
pub use proxy_rules::{Proxies, ProxyEndpoint, ProxyError, base64_encode};

pub(super) type HttpClient =
    Client<hyper_rustls::HttpsConnector<ProxyTcp>, Full<hyper::body::Bytes>>;

/// The hyper/rustls transport: one client and pin map per engine, with the
/// process proxy configuration read once when it is built.
pub(crate) struct HyperTransport {
    client: HttpClient,
    pins: Arc<Mutex<HashMap<String, PinnedAddress>>>,
    proxies: Proxies,
}

impl HyperTransport {
    /// Build the native transport from the process environment.
    pub(crate) fn new() -> HyperTransport {
        let proxies = Proxies::from_env();
        let pins: Arc<Mutex<HashMap<String, PinnedAddress>>> = Arc::new(Mutex::new(HashMap::new()));
        let client = tls::stack(&pins, &proxies, None);
        HyperTransport {
            client,
            pins,
            proxies,
        }
    }

    /// Build a transport with explicit proxies and an optional extra trust
    /// anchor (gh #94, gh #733). The new transport starts with no pins; each
    /// request pins its own checked addresses first.
    pub(crate) fn with(
        proxies: Proxies,
        trust_anchor: Option<&[u8]>,
    ) -> Result<HyperTransport, CapabilityError> {
        let pins: Arc<Mutex<HashMap<String, PinnedAddress>>> = Arc::new(Mutex::new(HashMap::new()));
        let config = trust_anchor.map(tls::anchored_config).transpose()?;
        let client = tls::stack(&pins, &proxies, config);
        Ok(HyperTransport {
            client,
            pins,
            proxies,
        })
    }

    fn pin(&self, host: &str, addrs: &[IpAddr]) {
        let entries: Vec<SocketAddr> = addrs.iter().map(|ip| SocketAddr::new(*ip, 0)).collect();
        self.pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(host.to_ascii_lowercase(), PinnedAddress::fresh(entries));
    }
}

impl HttpTransport for HyperTransport {
    fn start(&self, request: OutboundRequest) -> TransportFuture<'_, OutboundResponse> {
        Box::pin(async move {
            let host = request.url.host().unwrap_or("").to_ascii_lowercase();
            if !request.checked_addresses.is_empty() {
                self.pin(&host, &request.checked_addresses);
            }
            let mut hyper_request = hyper::Request::new(Full::new(
                hyper::body::Bytes::copy_from_slice(&request.body),
            ));
            *hyper_request.method_mut() = request.method;
            *hyper_request.uri_mut() = request.url;
            *hyper_request.headers_mut() = request.headers;
            self.proxies
                .prepare(&mut hyper_request)
                .map_err(|err| TransportError::Connect(err.to_string()))?;
            let response = self
                .client
                .request(hyper_request)
                .await
                .map_err(|err| TransportError::Connect(cause_chain(&err)))?;
            let status = response.status().as_u16();
            let headers = response.headers().clone();
            Ok(OutboundResponse {
                status,
                headers,
                body: Box::new(HyperBody(response.into_body())),
            })
        })
    }

    fn address_policy(&self) -> AddressPolicy {
        AddressPolicy::Pinned
    }

    fn preflight(&self, url: &Uri) -> Result<(), String> {
        let scheme = url.scheme_str().unwrap_or("").to_ascii_lowercase();
        let host = url.host().unwrap_or("").to_ascii_lowercase();
        let port = url
            .port_u16()
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        self.proxies
            .endpoint_for(&scheme, &host, port)
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
}

/// The connection error text with its whole cause chain, because hyper's
/// Display stops at "client error (Connect)".
fn cause_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut chain = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        chain.push_str(": ");
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    chain
}

/// One hyper response body behind the transport trait.
struct HyperBody(hyper::body::Incoming);

impl BodySource for HyperBody {
    fn next_chunk(&mut self, _max: usize) -> TransportFuture<'_, Option<Vec<u8>>> {
        Box::pin(async move {
            loop {
                match self.0.frame().await {
                    None => return Ok(None),
                    Some(Err(err)) => return Err(TransportError::Body(err.to_string())),
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data()
                            && !data.is_empty()
                        {
                            return Ok(Some(data.to_vec()));
                        }
                    }
                }
            }
        })
    }
}
