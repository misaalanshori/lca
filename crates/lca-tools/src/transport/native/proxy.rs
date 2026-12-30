//! Env-driven proxy routing for the `net` host client (gh #145, pi's
//! `HTTP_PROXY`/`HTTPS_PROXY` row via undici's `EnvHttpProxyAgent`).
//!
//! The rules and their errors live in `proxy_rules.rs` (gh #733); this file
//! keeps the connector. The connector wraps the pinned `HttpConnector` at the
//! TCP level, under the rustls layer: plain-http targets dial the proxy (and
//! carry `Proxy-Authorization` from the request built by `Proxies::prepare`),
//! while https targets go through hyper-util's `Tunnel` (`CONNECT`, then the
//! TLS handshake runs inside). An unusable proxy value is refused before any
//! connection is made.
use std::future::Future;
use std::pin::Pin;

use hyper_util::client::legacy::connect::HttpConnector;

use super::pins::PinnedResolver;
use super::proxy_rules::{Proxies, ProxyEndpoint, base64_encode};

/// The TCP layer under rustls: dials the proxy when the environment
/// selects one, tunnels `CONNECT` for https, and delegates untouched
/// otherwise. Always in the stack (one connector type), so proxied
/// and direct paths share every line above this one.
#[derive(Clone)]
pub struct ProxyTcp {
    inner: HttpConnector<PinnedResolver>,
    proxies: Proxies,
}

impl ProxyTcp {
    /// Wrap the pinned connector with the current process proxy
    /// configuration.
    pub fn new(inner: HttpConnector<PinnedResolver>, proxies: Proxies) -> ProxyTcp {
        ProxyTcp { inner, proxies }
    }

    /// The proxy dial URI for an endpoint (`http://host:port`, pathless:
    /// [`HttpConnector`] connects to the authority and ignores the rest).
    /// A `Result`, not a panic: the host came from the environment, and a
    /// value that parsed once can still fail rebuilt (an unbracketed IPv6
    /// literal), so the caller reports it like any other dial failure.
    fn dial_uri(endpoint: &ProxyEndpoint) -> std::io::Result<hyper::Uri> {
        format!("http://{}:{}", endpoint.host, endpoint.port)
            .parse()
            .map_err(|err| std::io::Error::other(format!("bad proxy address: {err}")))
    }
}

impl tower_service::Service<hyper::Uri> for ProxyTcp {
    type Response = ProxyStream;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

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
            // The proxy TCP itself resolves through the pinned
            // resolver (no pin exists for a proxy host, so this is
            // ordinary system DNS, exactly like the direct path's).
            let proxy_uri = Self::dial_uri(&endpoint)?;
            if scheme == "https" {
                // hyper-util's CONNECT tunnel; the rustls layer above
                // handshakes inside it, so the connection reports
                // unproxied (origin form inside TLS).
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
            // Plain http: the connection IS to the proxy, so the
            // client writes the absolute form (and `Host` still names
            // the target, set from the request URI at dispatch).
            inner
                .call(proxy_uri)
                .await
                .map(ProxyStream::proxied)
                .map_err(|err| io_error(&err))
        })
    }
}

/// One established TCP stream plus whether it ends at a proxy (gh
/// #145): the flag becomes hyper-util's `Connected::proxy`, which is
/// the only thing that flips a request between origin and absolute
/// form. HTTPS tunnels report unproxied — inside TLS the client
/// talks to the origin.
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
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl hyper::rt::Write for ProxyStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

impl hyper_util::client::legacy::connect::Connection for ProxyStream {
    fn connected(&self) -> hyper_util::client::legacy::connect::Connected {
        hyper_util::client::legacy::connect::Connected::new().proxy(self.proxied)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::super::PinnedAddress;
    use super::*;
    use hyper_util::client::legacy::connect::dns::GaiResolver;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tower_service::Service as _;

    #[test]
    fn base64_vectors_match_the_standard() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
    }

    /// A CONNECT proxy in front of a plaintext echo target (gh #145): the
    /// handshake reaches the proxy with decoded credentials (gh #733), and the
    /// tunnel carries bytes both ways.
    #[tokio::test]
    async fn connect_tunnels_bytes_to_the_target() {
        let echo = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let echo_addr = echo.local_addr().expect("addr");
        tokio::spawn(async move {
            let (mut stream, _) = echo.accept().await.expect("accept");
            let (mut read, mut write) = stream.split();
            tokio::io::copy(&mut read, &mut write).await.expect("echo");
        });
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_for_task = seen.clone();
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let proxy_addr = proxy.local_addr().expect("addr");
        tokio::spawn(async move {
            let (mut client, _) = proxy.accept().await.expect("accept");
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(client.read_u8().await.expect("read"));
            }
            seen_for_task
                .lock()
                .expect("log")
                .push(String::from_utf8_lossy(&head).into_owned());
            let mut upstream = tokio::net::TcpStream::connect(echo_addr)
                .await
                .expect("dial");
            client
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .await
                .expect("200");
            let (mut client_read, mut client_write) = client.split();
            let (mut up_read, mut up_write) = upstream.split();
            let first = tokio::io::copy(&mut client_read, &mut up_write);
            let second = tokio::io::copy(&mut up_read, &mut client_write);
            let _ = tokio::join!(first, second);
        });

        let proxies = Proxies::new(
            None,
            Some(ProxyEndpoint {
                host: "127.0.0.1".into(),
                port: proxy_addr.port(),
                auth: Some(b"user:p@ss".to_vec()),
            }),
            Vec::new(),
        );
        let pins: Arc<Mutex<HashMap<String, PinnedAddress>>> = Arc::new(Mutex::new(HashMap::new()));
        let mut http = HttpConnector::new_with_resolver(PinnedResolver {
            inner: GaiResolver::new(),
            pins,
        });
        http.enforce_http(false);
        let mut connector = ProxyTcp::new(http, proxies);
        let uri: hyper::Uri = "https://example.com:443/".parse().expect("uri");
        let mut tunneled = connector
            .call(uri)
            .await
            .expect("CONNECT establishes the tunnel")
            .inner
            .into_inner();
        tunneled.write_all(b"ping").await.expect("write");
        let mut back = [0u8; 4];
        tunneled.read_exact(&mut back).await.expect("echo");
        assert_eq!(&back, b"ping");

        let log = seen.lock().expect("log").join("");
        assert!(
            log.starts_with("CONNECT example.com:443 HTTP/1.1"),
            "the proxy saw the tunnel request: {log:?}"
        );
        assert!(
            log.contains("Proxy-Authorization: Basic dXNlcjpwQHNz"),
            "the decoded password rides the handshake: {log:?}"
        );
    }

    #[tokio::test]
    async fn an_unusable_proxy_never_connects() {
        let proxies = Proxies::from_lookup(|name| {
            (name == "HTTPS_PROXY").then(|| "socks5://proxy.example:1080".to_string())
        });
        let pins: Arc<Mutex<HashMap<String, PinnedAddress>>> = Arc::new(Mutex::new(HashMap::new()));
        let mut http = HttpConnector::new_with_resolver(PinnedResolver {
            inner: GaiResolver::new(),
            pins,
        });
        http.enforce_http(false);
        let mut connector = ProxyTcp::new(http, proxies);
        let uri: hyper::Uri = "https://example.com:443/".parse().expect("uri");
        let err = connector
            .call(uri)
            .await
            .err()
            .expect("the unusable proxy must fail the connect");
        assert!(err.to_string().contains("HTTPS_PROXY"), "{err}");
    }
}
