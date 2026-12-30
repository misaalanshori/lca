//! The HTTPS connector stack and the trust-anchor hook (gh #94), below the
//! transport trait.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::connect::dns::GaiResolver;
use lca_protocol::CapabilityError;

use super::pins::{PinnedAddress, PinnedResolver};
use super::{HttpClient, HyperTransport, Proxies, proxy::ProxyTcp};
use crate::capabilities::Capabilities;

/// The pinned-DNS HTTP connector under the proxy layer (gh #145): one builder
/// for the engine's own client and for trust-anchor rebuilds, so the two can
/// never disagree about pins, `enforce_http`, or proxy discipline.
fn proxied_stack(pins: &Arc<Mutex<HashMap<String, PinnedAddress>>>, proxies: &Proxies) -> ProxyTcp {
    let mut http = HttpConnector::new_with_resolver(PinnedResolver {
        inner: GaiResolver::new(),
        pins: pins.clone(),
    });
    // The wrapped connector must accept `https`: hyper-rustls's `build()`
    // clears this on the connector it creates, but `wrap_connector` leaves a
    // caller-supplied one as-is, and the default `enforce_http` rejects the
    // scheme before TLS is even considered.
    http.enforce_http(false);
    ProxyTcp::new(http, proxies.clone())
}

/// The client over the configured connector and root set.
pub(super) fn stack(
    pins: &Arc<Mutex<HashMap<String, PinnedAddress>>>,
    proxies: &Proxies,
    config: Option<rustls::ClientConfig>,
) -> HttpClient {
    let connector = proxied_stack(pins, proxies);
    let https: HttpsConnector<ProxyTcp> = match config {
        Some(config) => hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(config)
            .https_or_http()
            .enable_http1()
            .wrap_connector(connector),
        None => hyper_rustls::HttpsConnectorBuilder::new()
            .with_webpki_roots()
            .https_or_http()
            .enable_http1()
            .wrap_connector(connector),
    };
    hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new()).build(https)
}

/// Add one CA certificate beside the webpki roots (gh #94).
pub(super) fn anchored_config(ca_pem: &[u8]) -> Result<rustls::ClientConfig, CapabilityError> {
    use rustls::pki_types::pem::PemObject;
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut anchored = 0usize;
    for cert in rustls::pki_types::CertificateDer::pem_slice_iter(ca_pem) {
        let cert = cert.map_err(|err| CapabilityError::Invalid(format!("bad CA pem: {err}")))?;
        roots
            .add(cert)
            .map_err(|err| CapabilityError::Invalid(format!("bad CA cert: {err}")))?;
        anchored += 1;
    }
    if anchored == 0 {
        return Err(CapabilityError::Invalid(
            "the CA pem held no certificates".to_string(),
        ));
    }
    Ok(rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth())
}

impl Capabilities {
    /// Trust one more CA for this engine's HTTPS client (gh #94): the
    /// fixture anchor the offline TLS rows pin, beside the webpki roots
    /// every other request keeps. Test and advanced use only — it
    /// rebuilds the client, so in-flight requests keep the old roots —
    /// and unreachable from the WASM guest (no WIT import names it),
    /// so a curriculum extension cannot widen its own trust.
    pub fn add_trust_anchor(&mut self, ca_pem: &[u8]) -> Result<(), CapabilityError> {
        let transport = HyperTransport::with(self.proxies.clone(), Some(ca_pem))?;
        self.trust_anchor = Some(ca_pem.to_vec());
        self.transport = Arc::new(transport);
        Ok(())
    }

    /// Replace the proxy configuration and rebuild the client (gh #733).
    ///
    /// For tests and embedders; an extension cannot reach this. In-flight
    /// requests keep the old client.
    pub fn set_proxies(&mut self, proxies: Proxies) {
        // The stored anchor was validated when it was added, so `with` can
        // only fail on an anchor that cannot be re-parsed; keep the old
        // transport rather than dropping the anchor silently.
        if let Ok(transport) = HyperTransport::with(proxies.clone(), self.trust_anchor.as_deref()) {
            self.proxies = proxies;
            self.transport = Arc::new(transport);
        }
    }
}
