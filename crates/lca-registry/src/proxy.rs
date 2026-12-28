//! Proxy routing for the registry's HTTP client (gh #308, gh #733): the rule
//! set and parser are the `net` capability's, shared from `lca-tools`, so the
//! two clients cannot drift. This file keeps the registry's plain connector
//! wrapper.
//!
//! Credentials are never logged.

pub use lca_tools::{Proxies, ProxyEndpoint, ProxyError, base64_encode};

/// The TCP layer under rustls: dials the proxy when the environment selects
/// one, tunnels `CONNECT` for https, and delegates untouched otherwise. Always
/// in the stack (one connector type), so proxied and direct paths share every
/// line above it.
#[derive(Clone)]
pub struct ProxyTcp {
    inner: hyper_util::client::legacy::connect::HttpConnector,
    proxies: Proxies,
}

impl ProxyTcp {
    /// Wrap the plain connector with a proxy configuration.
    pub fn new(
        inner: hyper_util::client::legacy::connect::HttpConnector,
        proxies: Proxies,
    ) -> ProxyTcp {
        ProxyTcp { inner, proxies }
    }

    /// The proxy dial URI for an endpoint (`http://host:port`, pathless: the
    /// connector connects to the authority and ignores the rest).
    fn dial_uri(endpoint: &ProxyEndpoint) -> std::io::Result<hyper::Uri> {
        format!("http://{}:{}", endpoint.host, endpoint.port)
            .parse()
            .map_err(|err| std::io::Error::other(format!("bad proxy address: {err}")))
    }
}

impl tower_service::Service<hyper::Uri> for ProxyTcp {
    type Response = ProxyStream;
    type Error = std::io::Error;
    type Future = std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Self::Response, Self::Error>> + Send>,
    >;

    fn poll_ready(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        self.inner
            .poll_ready(cx)
            .map_err(|err| std::io::Error::other(err.to_string()))
    }

    fn call(&mut self, uri: hyper::Uri) -> Self::Future {
        let scheme = uri.scheme_str().unwrap_or("").to_string();
        let host = uri.host().unwrap_or("").to_ascii_lowercase();
        let port = uri
            .port_u16()
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        let endpoint = match self.proxies.endpoint_for(&scheme, &host, port) {
            Ok(endpoint) => endpoint.cloned(),
            Err(err) => {
                let message = err.to_string();
                return Box::pin(async move { Err(std::io::Error::other(message)) });
            }
        };
        let mut inner = self.inner.clone();
        Box::pin(async move {
            let io_error = |err: &dyn std::fmt::Display| std::io::Error::other(err.to_string());
            let Some(endpoint) = endpoint else {
                return inner
                    .call(uri)
                    .await
                    .map(ProxyStream::direct)
                    .map_err(|err| io_error(&err));
            };
            let proxy_uri = Self::dial_uri(&endpoint)?;
            if scheme == "https" {
                // hyper-util's CONNECT tunnel; the rustls layer above
                // handshakes inside it, so the connection reports unproxied
                // (origin form inside TLS).
                let mut tunnel =
                    hyper_util::client::legacy::connect::proxy::Tunnel::new(proxy_uri, inner);
                if let Some(credentials) = endpoint.auth.as_deref() {
                    let mut value = hyper::header::HeaderValue::from_str(&format!(
                        "Basic {}",
                        base64_encode(credentials)
                    ))
                    .map_err(|err| io_error(&err))?;
                    value.set_sensitive(true);
                    tunnel = tunnel.with_auth(value);
                }
                return tunnel
                    .call(uri)
                    .await
                    .map(ProxyStream::tunneled)
                    .map_err(|err| io_error(&err));
            }
            // Plain http: the connection IS to the proxy, so the client writes
            // the absolute form (and `Host` still names the target).
            inner
                .call(proxy_uri)
                .await
                .map(ProxyStream::proxied)
                .map_err(|err| io_error(&err))
        })
    }
}

/// One established TCP stream plus whether it ends at a proxy: the flag becomes
/// hyper-util's `Connected::proxy`, the only thing that flips a request between
/// origin and absolute form. HTTPS tunnels report unproxied - inside TLS the
/// client talks to the origin.
pub struct ProxyStream {
    inner: hyper_util::rt::TokioIo<tokio::net::TcpStream>,
    proxied: bool,
}

impl ProxyStream {
    fn direct(inner: hyper_util::rt::TokioIo<tokio::net::TcpStream>) -> ProxyStream {
        ProxyStream {
            inner,
            proxied: false,
        }
    }

    fn proxied(inner: hyper_util::rt::TokioIo<tokio::net::TcpStream>) -> ProxyStream {
        ProxyStream {
            inner,
            proxied: true,
        }
    }

    fn tunneled(inner: hyper_util::rt::TokioIo<tokio::net::TcpStream>) -> ProxyStream {
        ProxyStream {
            inner,
            proxied: false,
        }
    }
}

impl hyper::rt::Read for ProxyStream {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl hyper::rt::Write for ProxyStream {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

impl hyper_util::client::legacy::connect::Connection for ProxyStream {
    fn connected(&self) -> hyper_util::client::legacy::connect::Connected {
        hyper_util::client::legacy::connect::Connected::new().proxy(self.proxied)
    }
}
