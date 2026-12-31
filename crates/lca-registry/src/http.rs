//! The HTTP stack the resolvers share (S3's ceiling split, gh #561): one
//! transport client and the plain GET with its shipped timeout and cap
//! (gh #355). Gh #686 moved the HTTP exchange behind `lca_tools::transport`;
//! this crate keeps only the OCI/plain-GET rules above it.

use std::sync::Arc;

use http::{HeaderMap, Method, StatusCode, Uri};
use lca_tools::transport::{BodySource, HttpTransport, OutboundRequest};

use super::Error;

/// One transport-backed client over `lca_tools::transport`.
pub(super) struct Client(Arc<dyn HttpTransport>);

/// One response head and its streaming body.
pub(super) struct Reply {
    pub(super) status: StatusCode,
    pub(super) headers: http::HeaderMap,
    pub(super) body: Box<dyn BodySource>,
}

impl Client {
    /// One plain GET through the transport, with no redirect following.
    pub(super) async fn get(&self, url: &str, headers: HeaderMap) -> Result<Reply, String> {
        let uri: Uri = url.parse().map_err(|err| format!("{url}: {err}"))?;
        self.0.preflight(&uri)?;
        let request = OutboundRequest {
            method: Method::GET,
            url: uri,
            headers,
            body: Vec::new(),
            checked_addresses: Vec::new(),
        };
        let response = self.0.start(request).await.map_err(|err| err.to_string())?;
        let status = StatusCode::from_u16(response.status)
            .map_err(|err| format!("{url}: bad response status: {err}"))?;
        Ok(Reply {
            status,
            headers: response.headers,
            body: response.body,
        })
    }
}

/// The client every fetch in the crate is built on.
pub(super) fn http_client() -> Client {
    Client(lca_tools::transport::default_transport())
}

/// How long one `plain_get` may take, end to end (gh #355).
///
/// The self-update paths used to inherit "wait forever": a stalled release
/// feed hung `lca update --check` and `--changelog` indefinitely. 30 seconds
/// is the installer's own network posture (gate 10's script, which these
/// downloads feed), and it is generous for a JSON feed or an installer script.
pub const PLAIN_GET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The most one `plain_get` body may retain (gh #355).
///
/// A release feed and an installer script are kilobytes; 8 MiB is three
/// orders of magnitude of headroom. The cap matters most on
/// `install_binary`, which used to collect a hostile mirror's whole body into
/// memory *before* the installer's verify-then-move path could run.
pub const PLAIN_GET_MAX_BYTES: usize = 8 * 1024 * 1024;

/// A plain GET for callers outside the OCI dance: the agent's update check,
/// the release feed, the installer, and the catalog documents. The same
/// client stack, no auth, the body as bytes. The User-Agent header is not
/// optional at the API that answers it - a request without one is refused.
///
/// **Bounded in time and size** (gh #355): [`PLAIN_GET_TIMEOUT`] covers the
/// whole request *and* body read, and [`PLAIN_GET_MAX_BYTES`] is enforced
/// while the frames arrive, so an endless or oversized body is refused
/// instead of accumulated. Callers inherit both by construction; the one
/// caller with a tighter need (the daily check, FR-CFG-6's 5 s) wraps this
/// from outside, which still works because the tighter bound wins.
pub async fn plain_get(url: &str) -> Result<Vec<u8>, Error> {
    plain_get_within_capped(url, PLAIN_GET_TIMEOUT, PLAIN_GET_MAX_BYTES).await
}

/// [`plain_get`] with an explicit deadline (the tests' seam).
///
/// One code path: `plain_get` is this function with the production constants,
/// so a test that exercises the timeout also exercises what ships.
pub async fn plain_get_within(url: &str, timeout: std::time::Duration) -> Result<Vec<u8>, Error> {
    plain_get_within_capped(url, timeout, PLAIN_GET_MAX_BYTES).await
}

/// [`plain_get`] with an explicit deadline *and* cap (the tests' seam).
pub async fn plain_get_within_capped(
    url: &str,
    timeout: std::time::Duration,
    max_bytes: usize,
) -> Result<Vec<u8>, Error> {
    let host = url
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or(url)
        .to_string();
    let work = async {
        let client = http_client();
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::USER_AGENT,
            http::HeaderValue::from_str(concat!("lca/", env!("CARGO_PKG_VERSION")))
                .map_err(|err| Error::Fetch(err.to_string()))?,
        );
        headers.insert(
            http::header::ACCEPT,
            http::HeaderValue::from_static("application/json"),
        );
        let response = client
            .get(url, headers)
            .await
            .map_err(|err| Error::Fetch(format!("GET {host}: {err}")))?;
        let status = response.status;
        if !status.is_success() {
            return Err(Error::Fetch(format!("GET {url} answered {status}")));
        }
        // A declared length over the cap is refused before reading a byte.
        if let Some(length) = response
            .headers
            .get(http::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|text| text.parse::<u64>().ok())
            && length > max_bytes as u64
        {
            return Err(too_large(url, length, max_bytes));
        }
        // Streamed, so the cap is a *stop* rather than a post-mortem: an
        // endless body is cut off at the limit instead of being collected in
        // full and then judged (which is what let a hostile mirror exhaust
        // memory, gh #355).
        let mut body = response.body;
        let mut collected: Vec<u8> = Vec::new();
        loop {
            let chunk = body
                .next_chunk(max_bytes.saturating_sub(collected.len()).max(1))
                .await
                .map_err(|err| Error::Fetch(format!("GET {host}: {err}")))?;
            let Some(chunk) = chunk else { break };
            if collected.len() + chunk.len() > max_bytes {
                return Err(too_large(
                    url,
                    (collected.len() + chunk.len()) as u64,
                    max_bytes,
                ));
            }
            collected.extend_from_slice(&chunk);
        }
        Ok(collected)
    };
    match lca_tools::rt::timeout(timeout, work).await {
        Ok(outcome) => outcome,
        Err(_) => Err(Error::Fetch(format!(
            "GET {host}: the host did not answer within {}s - check the network, or the host may be down",
            timeout.as_secs()
        ))),
    }
}

/// The refusal for a body over the cap: names the host and the limit, and says
/// what to do (the house refusal-copy style).
fn too_large(url: &str, bytes: u64, max_bytes: usize) -> Error {
    let host = url
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or(url);
    Error::Fetch(format!(
        "GET {host}: the response is {bytes} bytes, over the {max_bytes} byte limit for this fetch -          the host is serving something other than the file expected; check the feed URL or the mirror"
    ))
}
