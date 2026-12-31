//! The `browse` capability (gh #771, ADR-0062): approve a page, not each
//! file it loads.
//!
//! A visit is one approved page. The host owns every connection, refuses
//! local and private targets from public pages, pins checked addresses like
//! `net`, and keeps at most 32 requests in flight on the process-long runtime
//! so requests outlive the turn that started them. Requests can check the
//! answer later through `wait`/`take`; redirects are never followed.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, ToSocketAddrs};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lca_permissions::{Action, is_local_address, normalize_ip};
use lca_protocol::CapabilityError;

use super::net::{Ask, is_local_name};
use super::*;

/// At most 32 requests run at once.
pub const MAX_BROWSE_CONCURRENT_REQUESTS: usize = 32;
/// At most 256 unfinished or not-yet-taken requests.
pub const MAX_BROWSE_REQUESTS: usize = 256;
/// At most 64 open visits.
pub const MAX_BROWSE_VISITS: usize = 64;
/// At most 128 MiB of finished bodies waiting to be taken.
pub const MAX_BROWSE_HELD_BYTES: u64 = 128 * 1024 * 1024;
/// Largest body one request may ask for.
pub const MAX_BROWSE_BODY_BYTES: u64 = 32 * 1024 * 1024;
/// Longest request timeout.
pub const MAX_BROWSE_TIMEOUT_MS: u64 = 60_000;
/// Longest `wait` call.
pub const MAX_BROWSE_WAIT_MS: u64 = 1_000;

/// Why a browse call was refused or failed, mirroring the WIT error variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowseError {
    /// The manifest does not declare `browse`.
    NotGranted(String),
    /// The user said no, a deny rule matched, or the visit may not reach this host.
    Permission(String),
    /// Malformed URL, headers, timeout or id.
    Invalid(String),
    /// Hostname resolution failed.
    Dns(String),
    /// TLS or certificate failure.
    Tls(String),
    /// The request or wait hit its deadline.
    Timeout(String),
    /// Too large, or too many at once.
    Limit(String),
    /// Transport or host failure.
    Io(String),
    /// The user stopped the turn.
    Cancelled,
}

impl std::fmt::Display for BrowseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BrowseError::NotGranted(detail) => write!(f, "not granted: {detail}"),
            BrowseError::Permission(detail) => write!(f, "permission denied: {detail}"),
            BrowseError::Invalid(detail) => write!(f, "invalid argument: {detail}"),
            BrowseError::Dns(detail) => write!(f, "dns error: {detail}"),
            BrowseError::Tls(detail) => write!(f, "tls error: {detail}"),
            BrowseError::Timeout(detail) => write!(f, "timed out: {detail}"),
            BrowseError::Limit(detail) => write!(f, "limit exceeded: {detail}"),
            BrowseError::Io(detail) => write!(f, "i/o error: {detail}"),
            BrowseError::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for BrowseError {}

/// One request to start, mirroring the WIT record.
#[derive(Debug, Clone)]
pub struct BrowseRequest {
    /// HTTP method.
    pub method: String,
    /// Target URL.
    pub url: String,
    /// Headers as WIT strings: each character is one byte (0..=255).
    pub headers: Vec<(String, String)>,
    /// Optional request body.
    pub body: Option<Vec<u8>>,
    /// 1 to 60000 ms, covering resolve through last body byte.
    pub timeout_ms: u64,
    /// At most 32 MiB.
    pub max_body_bytes: u64,
}

/// One finished response, mirroring the WIT record.
#[derive(Debug, Clone)]
pub struct BrowseResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response headers in receive order; each character is one received byte.
    pub headers: Vec<(String, String)>,
    /// Body as received; content decoding is not applied.
    pub body: Vec<u8>,
}

struct Visit {
    host: String,
    local: bool,
    sealed: bool,
    contacted: HashSet<String>,
}

struct BackgroundTask {
    #[cfg(not(target_arch = "wasm32"))]
    task: tokio::task::AbortHandle,
    #[cfg(target_arch = "wasm32")]
    cancel: crate::CancelFlag,
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_background_send<F: std::future::Future<Output = ()> + Send + 'static>(
    future: F,
) -> BackgroundTask {
    BackgroundTask {
        task: crate::rt::shared_runtime().spawn(future).abort_handle(),
    }
}

#[cfg(target_arch = "wasm32")]
fn spawn_background_send<F: std::future::Future<Output = ()> + 'static>(
    future: F,
) -> BackgroundTask {
    let cancel = crate::CancelFlag::new();
    let stop = cancel.clone();
    crate::rt::spawn_local("browse.request", async move {
        tokio::select! {
            biased;
            () = stop.wait_cancelled() => {}
            () = future => {}
        }
    });
    BackgroundTask { cancel }
}

impl BackgroundTask {
    fn abort(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.task.abort();
        #[cfg(target_arch = "wasm32")]
        self.cancel.cancel();
    }
}

enum Slot {
    Running {
        visit: u32,
        task: BackgroundTask,
    },
    Done {
        visit: u32,
        result: Result<BrowseResponse, BrowseError>,
    },
}

struct Table {
    next: u32,
    visits: HashMap<u32, Visit>,
    slots: HashMap<u32, Slot>,
    finished: VecDeque<u32>,
    held: u64,
}

impl Table {
    fn new() -> Table {
        Table {
            next: 1,
            visits: HashMap::new(),
            slots: HashMap::new(),
            finished: VecDeque::new(),
            held: 0,
        }
    }

    /// Never reuse an id; returning `None` at the ceiling refuses rather than
    /// wrapping onto a live or forgotten id.
    fn next_id(&mut self) -> Option<u32> {
        if self.next == u32::MAX {
            return None;
        }
        let id = self.next;
        self.next += 1;
        Some(id)
    }

    fn drop_slot(&mut self, id: u32) -> Option<(Option<BackgroundTask>, bool)> {
        match self.slots.remove(&id) {
            Some(Slot::Running { task, .. }) => Some((Some(task), false)),
            Some(Slot::Done { result, .. }) => {
                let decrement = result
                    .as_ref()
                    .ok()
                    .map(|response| response.body.len() as u64);
                if let Some(bytes) = decrement {
                    self.held = self.held.saturating_sub(bytes);
                }
                Some((None, true))
            }
            None => None,
        }
    }
}

pub(crate) struct Browse {
    table: Mutex<Table>,
    ready: tokio::sync::Notify,
    permits: Arc<tokio::sync::Semaphore>,
}

impl Browse {
    pub(super) fn new() -> Browse {
        Browse {
            table: Mutex::new(Table::new()),
            ready: tokio::sync::Notify::new(),
            permits: Arc::new(tokio::sync::Semaphore::new(MAX_BROWSE_CONCURRENT_REQUESTS)),
        }
    }
}

fn normalize_host(host: &str) -> String {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// `www.HOST` and `HOST` are one site everywhere approvals are checked.
fn site_variants(host: &str) -> Vec<String> {
    let host = normalize_host(host);
    if let Some(bare) = host.strip_prefix("www.") {
        vec![host.clone(), bare.to_string()]
    } else {
        vec![host.clone(), format!("www.{host}")]
    }
}

fn site_key(host: &str) -> String {
    let host = normalize_host(host);
    host.strip_prefix("www.").unwrap_or(&host).to_string()
}

fn is_loopback_name(host: &str) -> bool {
    let host = normalize_host(host);
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    host.parse::<IpAddr>()
        .map(|ip| normalize_ip(ip).is_loopback())
        .unwrap_or(false)
}

fn parse_ip_host(host: &str) -> Option<IpAddr> {
    normalize_host(host)
        .parse::<IpAddr>()
        .ok()
        .map(normalize_ip)
}

fn chars_to_bytes(value: &str, label: &str) -> Result<Vec<u8>, BrowseError> {
    let mut bytes = Vec::with_capacity(value.len());
    for ch in value.chars() {
        let code = ch as u32;
        if code > 255 {
            return Err(BrowseError::Invalid(format!(
                "{label} has a character above 255"
            )));
        }
        bytes.push(code as u8);
    }
    Ok(bytes)
}

fn bytes_to_chars(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| char::from(*byte)).collect()
}

fn valid_request_header(key: &str, value: &str) -> Result<(), BrowseError> {
    let name_bytes = chars_to_bytes(key, &format!("header name {key:?}"))?;
    http::header::HeaderName::from_bytes(&name_bytes)
        .map_err(|err| BrowseError::Invalid(format!("bad header name {key}: {err}")))?;
    let value_bytes = chars_to_bytes(value, &format!("header value for {key}"))?;
    http::header::HeaderValue::from_bytes(&value_bytes)
        .map_err(|err| BrowseError::Invalid(format!("bad header value for {key}: {err}")))?;
    Ok(())
}

fn resolve_addrs_for(
    host: &str,
    port: u16,
    test_resolver: &Arc<Mutex<Option<TestResolver>>>,
) -> Result<Vec<IpAddr>, BrowseError> {
    let resolver = lock(test_resolver).clone();
    if let Some(resolver) = resolver {
        return resolver(host, port)
            .map_err(|err| BrowseError::Dns(format!("cannot resolve {host}: {err}")));
    }
    (host, port)
        .to_socket_addrs()
        .map(|iter| iter.map(|addr| addr.ip()).collect())
        .map_err(|err| BrowseError::Dns(format!("cannot resolve {host}: {err}")))
}

fn classify_transport_error(err: crate::transport::TransportError) -> BrowseError {
    match err {
        crate::transport::TransportError::Connect(text) => {
            let lower = text.to_ascii_lowercase();
            if lower.contains("tls")
                || lower.contains("certificate")
                || lower.contains("handshake")
                || lower.contains("invalid peer certificate")
            {
                BrowseError::Tls(format!("request failed: {text}"))
            } else {
                BrowseError::Io(format!("request failed: {text}"))
            }
        }
        crate::transport::TransportError::Body(text) => {
            BrowseError::Io(format!("reading the response: {text}"))
        }
        crate::transport::TransportError::OpaqueRedirect => BrowseError::Io(
            "the server redirected, and a page cannot see where to. Use the final address"
                .to_string(),
        ),
        crate::transport::TransportError::Unavailable => {
            BrowseError::Io("this build has no network: the page did not provide one".to_string())
        }
    }
}

struct TaskContext {
    browse: Arc<Browse>,
    transport: Arc<dyn crate::transport::HttpTransport>,
    test_resolver: Arc<Mutex<Option<TestResolver>>>,
    denials: Arc<Mutex<Vec<Denial>>>,
    state_dir: std::path::PathBuf,
    name: String,
    visit_id: u32,
    request_id: u32,
    request: BrowseRequest,
    method: String,
    url: String,
    host: String,
    port: u16,
    target_local: bool,
}

impl TaskContext {
    fn record(&self, reason: &str) {
        record_denial(
            &self.denials,
            &self.state_dir,
            &self.name,
            "browse",
            &self.url,
            reason,
        );
    }
}

fn task_error(ctx: &TaskContext, err: BrowseError) -> BrowseError {
    // Refusals (permission and limit) are journaled like `net`'s; DNS, TLS and
    // I/O failures are transport errors, not policy refusals.
    if matches!(err, BrowseError::Permission(_) | BrowseError::Limit(_)) {
        ctx.record(&err.to_string());
    }
    err
}

fn check_resolved_addrs(ctx: &TaskContext, addrs: &[IpAddr]) -> Result<(), BrowseError> {
    if ctx.target_local {
        if is_local_name(&ctx.host)
            && addrs
                .iter()
                .any(|addr| !is_local_address(normalize_ip(*addr)))
        {
            return Err(BrowseError::Permission(format!(
                "{} resolves to a public address, not a local one",
                ctx.host
            )));
        }
        return Ok(());
    }
    if addrs
        .iter()
        .any(|addr| is_local_address(normalize_ip(*addr)))
    {
        return Err(BrowseError::Permission(format!(
            "rebinding: {} resolves to a local address",
            ctx.host
        )));
    }
    Ok(())
}

async fn run_task(ctx: TaskContext) {
    let timeout_ms = ctx.request.timeout_ms;
    let future = async {
        let permit = ctx
            .browse
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| BrowseError::Io("the request limiter is closed".to_string()))?;

        let host = ctx.host.clone();
        let port = ctx.port;
        let test_resolver = ctx.test_resolver.clone();
        let addrs = match parse_ip_host(&host) {
            Some(ip) => vec![ip],
            None => {
                let resolved =
                    crate::rt::blocking(move || resolve_addrs_for(&host, port, &test_resolver))
                        .await
                        .map_err(|err| {
                            BrowseError::Io(format!("resolution task failed: {err}"))
                        })??;
                if resolved.is_empty() {
                    return Err(BrowseError::Dns(format!(
                        "cannot resolve {}: no addresses",
                        ctx.host
                    )));
                }
                resolved
            }
        };
        check_resolved_addrs(&ctx, &addrs)?;

        super::net::log_http_request(
            &ctx.method,
            &ctx.url,
            &ctx.request
                .headers
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect::<Vec<_>>(),
            ctx.request.body.as_deref(),
        );
        let started = Instant::now();
        let http_method = http::Method::from_bytes(ctx.method.as_bytes())
            .map_err(|err| BrowseError::Invalid(format!("bad method {}: {err}", ctx.method)))?;
        let mut headers = http::HeaderMap::new();
        let mut has_user_agent = false;
        for (key, value) in &ctx.request.headers {
            let lower = key.to_ascii_lowercase();
            match lower.as_str() {
                "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
                | "keep-alive"
                | "upgrade"
                | "te"
                | "trailer"
                | "proxy-authorization"
                | "proxy-connection" => continue,
                "user-agent" => has_user_agent = true,
                _ => {}
            }
            let name_bytes = chars_to_bytes(key, &format!("header name {key:?}"))?;
            let name = http::header::HeaderName::from_bytes(&name_bytes)
                .map_err(|err| BrowseError::Invalid(format!("bad header name {key}: {err}")))?;
            let value_bytes = chars_to_bytes(value, &format!("header value for {key}"))?;
            let value = http::header::HeaderValue::from_bytes(&value_bytes).map_err(|err| {
                BrowseError::Invalid(format!("bad header value for {key}: {err}"))
            })?;
            headers
                .try_append(name, value)
                .map_err(|err| BrowseError::Invalid(format!("bad request: {err}")))?;
        }
        if !has_user_agent {
            let value = http::header::HeaderValue::from_str(&default_user_agent())
                .map_err(|err| BrowseError::Invalid(format!("bad request: {err}")))?;
            headers
                .try_insert(http::header::USER_AGENT, value)
                .map_err(|err| BrowseError::Invalid(format!("bad request: {err}")))?;
        }
        let uri: http::Uri = ctx
            .url
            .parse()
            .map_err(|err| BrowseError::Invalid(format!("bad url: {err}")))?;
        if let Err(text) = ctx.transport.preflight(&uri) {
            return Err(BrowseError::Invalid(text));
        }
        let request = crate::transport::OutboundRequest {
            method: http_method,
            url: uri,
            headers,
            body: ctx.request.body.clone().unwrap_or_default(),
            checked_addresses: addrs,
        };
        let response = ctx
            .transport
            .start(request)
            .await
            .map_err(classify_transport_error)?;
        let status = response.status;
        let headers: Vec<(String, String)> = response
            .headers
            .iter()
            .map(|(key, value)| (key.as_str().to_string(), bytes_to_chars(value.as_bytes())))
            .collect();
        super::net::log_http_response(status, started.elapsed().as_millis(), &headers);
        let mut body = response.body;
        let mut bytes = Vec::new();
        let max_body = ctx.request.max_body_bytes;
        loop {
            let chunk = body
                .next_chunk(max_body as usize)
                .await
                .map_err(classify_transport_error)?;
            let Some(data) = chunk else { break };
            let next_len = bytes.len().saturating_add(data.len()) as u64;
            if next_len > max_body {
                return Err(BrowseError::Limit(format!(
                    "response body exceeds the {} byte limit",
                    max_body
                )));
            }
            bytes.extend_from_slice(&data);
        }
        drop(permit);
        Ok(BrowseResponse {
            status,
            headers,
            body: bytes,
        })
    };
    let result = match super::net::within(Duration::from_millis(timeout_ms), future).await {
        Some(result) => result,
        None => Err(BrowseError::Timeout(format!(
            "the request did not finish within {timeout_ms} ms"
        ))),
    };
    let result = match result {
        Ok(response) => Ok(response),
        Err(err) => Err(task_error(&ctx, err)),
    };

    let mut table = lock(&ctx.browse.table);
    let still_running = matches!(
        table.slots.get(&ctx.request_id),
        Some(Slot::Running { visit, .. }) if *visit == ctx.visit_id
    );
    if !still_running {
        return;
    }
    let mut held_overflow = false;
    let result = match result {
        Ok(response) => {
            let bytes = response.body.len() as u64;
            if table.held.saturating_add(bytes) > MAX_BROWSE_HELD_BYTES {
                held_overflow = true;
                Err(BrowseError::Limit(format!(
                    "finished response bodies would exceed {} MiB; take or cancel some",
                    MAX_BROWSE_HELD_BYTES / (1024 * 1024)
                )))
            } else {
                table.held += bytes;
                Ok(response)
            }
        }
        Err(err) => Err(err),
    };
    table.slots.insert(
        ctx.request_id,
        Slot::Done {
            visit: ctx.visit_id,
            result,
        },
    );
    table.finished.push_back(ctx.request_id);
    drop(table);
    if held_overflow {
        ctx.record("finished response bodies exceed the held-bytes limit");
    }
    ctx.browse.ready.notify_one();
}

impl Capabilities {
    fn ensure_browse(&self, parameter: &str) -> Result<(), BrowseError> {
        if self.grants.browse {
            return Ok(());
        }
        let err = BrowseError::NotGranted(
            "the manifest does not declare the browse capability".to_string(),
        );
        self.record("browse", parameter, &err.to_string());
        Err(err)
    }

    fn browse_refuse(&self, parameter: &str, err: BrowseError) -> BrowseError {
        self.record("browse", parameter, &err.to_string());
        err
    }

    fn host_approved(&self, host: &str, port: u16, local: bool) -> bool {
        let patterns = self.live_adhoc_net();
        for candidate in site_variants(host) {
            for pattern in &patterns {
                if local {
                    if pattern.matches_host(&candidate) {
                        return true;
                    }
                } else if pattern.matches(&candidate, port) {
                    return true;
                }
            }
        }
        false
    }

    fn host_denied(&self, host: &str, local: bool) -> bool {
        let store = lock(&self.store);
        site_variants(host).iter().any(|candidate| {
            store.rule_denied(
                &self.project,
                &Action::Net {
                    host: candidate.clone(),
                    public_site: !local,
                },
            )
        })
    }

    fn parse_target(
        &self,
        url: &str,
        parameter: &str,
    ) -> Result<(String, String, String, u16, bool), BrowseError> {
        let uri: http::Uri = url.parse().map_err(|err| {
            self.browse_refuse(parameter, BrowseError::Invalid(format!("bad url: {err}")))
        })?;
        let scheme = uri.scheme_str().unwrap_or("").to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(self.browse_refuse(
                parameter,
                BrowseError::Invalid("url scheme must be http or https".to_string()),
            ));
        }
        let host = uri
            .host()
            .ok_or_else(|| {
                self.browse_refuse(
                    parameter,
                    BrowseError::Invalid("url has no host".to_string()),
                )
            })?
            .to_ascii_lowercase();
        let port = uri
            .port_u16()
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        let local = is_local_name(&host);
        Ok((scheme, host, uri.to_string(), port, local))
    }

    /// Open one visit at `url` (gh #771).
    pub fn browse_open_visit(&self, url: &str, timeout_ms: u64) -> Result<u32, BrowseError> {
        self.ensure_browse(url)?;
        let (scheme, host, _normalized_url, port, local) = self.parse_target(url, url)?;
        if scheme == "http" && !local {
            return Err(self.browse_refuse(
                url,
                BrowseError::Permission(format!("plain http is refused for {host}; use https")),
            ));
        }
        if self.host_denied(&host, local) {
            return Err(self.browse_refuse(
                url,
                BrowseError::Permission(format!("{host} is denied by a rule")),
            ));
        }
        if !self.host_approved(&host, port, local) {
            let deadline = Instant::now()
                .checked_add(Duration::from_millis(timeout_ms))
                .unwrap_or_else(|| Instant::now() + Duration::from_secs(60));
            let ask = Ask::asking(Some(deadline));
            if self
                .consent_to_host_as("browse", &host, port, ask)
                .is_none()
            {
                return Err(self.browse_refuse(
                    url,
                    BrowseError::Permission(format!(
                        "visiting {host} was not approved. Without an interface, pass --allow-host {host}"
                    )),
                ));
            }
        }
        let mut table = lock(&self.browse.table);
        if table.visits.len() >= MAX_BROWSE_VISITS {
            drop(table);
            return Err(self.browse_refuse(
                url,
                BrowseError::Limit(format!("at most {MAX_BROWSE_VISITS} visits may be open")),
            ));
        }
        let id = table
            .next_id()
            .ok_or_else(|| BrowseError::Limit("request ids are exhausted".to_string()))?;
        let mut contacted = HashSet::new();
        contacted.insert(site_key(&host));
        table.visits.insert(
            id,
            Visit {
                host: normalize_host(&host),
                local,
                sealed: false,
                contacted,
            },
        );
        Ok(id)
    }

    /// Seal a visit: a host it has not contacted yet now asks first.
    pub fn browse_seal_visit(&self, visit: u32) -> Result<(), BrowseError> {
        self.ensure_browse("seal-visit")?;
        let mut table = lock(&self.browse.table);
        match table.visits.get_mut(&visit) {
            Some(visit) => {
                visit.sealed = true;
                Ok(())
            }
            None => {
                drop(table);
                Err(self.browse_refuse(
                    "seal-visit",
                    BrowseError::Invalid(format!("unknown visit {visit}")),
                ))
            }
        }
    }

    /// End a visit and stop its requests.
    pub fn browse_close_visit(&self, visit: u32) {
        let mut aborts = Vec::new();
        {
            let mut table = lock(&self.browse.table);
            table.visits.remove(&visit);
            let ids: Vec<u32> = table
                .slots
                .iter()
                .filter(|(_, slot)| match slot {
                    Slot::Running { visit: v, .. } | Slot::Done { visit: v, .. } => *v == visit,
                })
                .map(|(id, _)| *id)
                .collect();
            table.finished.retain(|id| !ids.contains(id));
            for id in ids {
                if let Some((Some(abort), _)) = table.drop_slot(id) {
                    aborts.push(abort);
                }
            }
        }
        for abort in aborts {
            abort.abort();
        }
    }

    /// Start one request inside a visit and return its id at once.
    pub fn browse_start(&self, visit: u32, request: BrowseRequest) -> Result<u32, BrowseError> {
        self.ensure_browse(&request.url)?;
        if !(1..=MAX_BROWSE_TIMEOUT_MS).contains(&request.timeout_ms) {
            return Err(self.browse_refuse(
                &request.url,
                BrowseError::Invalid(format!(
                    "timeout-ms must be between 1 and {MAX_BROWSE_TIMEOUT_MS}"
                )),
            ));
        }
        if request.max_body_bytes > MAX_BROWSE_BODY_BYTES {
            return Err(self.browse_refuse(
                &request.url,
                BrowseError::Limit(format!(
                    "max-body-bytes may not exceed {} MiB",
                    MAX_BROWSE_BODY_BYTES / (1024 * 1024)
                )),
            ));
        }
        http::Method::from_bytes(request.method.as_bytes()).map_err(|err| {
            self.browse_refuse(
                &request.url,
                BrowseError::Invalid(format!("bad method {}: {err}", request.method)),
            )
        })?;
        for (key, value) in &request.headers {
            if let Err(err) = valid_request_header(key, value) {
                return Err(self.browse_refuse(&request.url, err));
            }
        }
        let (scheme, host, normalized_url, port, target_local) =
            self.parse_target(&request.url, &request.url)?;
        let snapshot = {
            let table = lock(&self.browse.table);
            let Some(entry) = table.visits.get(&visit) else {
                drop(table);
                return Err(self.browse_refuse(
                    &request.url,
                    BrowseError::Invalid(format!("unknown visit {visit}")),
                ));
            };
            (
                entry.host.clone(),
                entry.local,
                entry.sealed,
                entry.contacted.clone(),
            )
        };
        let (visit_host, visit_local, sealed, contacted) = snapshot;
        if self.host_denied(&host, target_local) {
            return Err(self.browse_refuse(
                &request.url,
                BrowseError::Permission(format!("{host} is denied by a rule")),
            ));
        }
        if target_local {
            if !visit_local {
                return Err(self.browse_refuse(
                    &request.url,
                    BrowseError::Permission(format!(
                        "a page on {visit_host} may not reach {host} on your network"
                    )),
                ));
            }
            let same_host = normalize_host(&host) == normalize_host(&visit_host);
            let both_this_computer = is_loopback_name(&host) && is_loopback_name(&visit_host);
            if !same_host && !both_this_computer {
                return Err(self.browse_refuse(
                    &request.url,
                    BrowseError::Permission(format!(
                        "a page on {visit_host} may not reach {host} on your network"
                    )),
                ));
            }
        } else if scheme == "http" {
            return Err(self.browse_refuse(
                &request.url,
                BrowseError::Permission(format!("plain http is refused for {host}; use https")),
            ));
        }
        let key = site_key(&host);
        if sealed && !contacted.contains(&key) && !self.host_approved(&host, port, target_local) {
            let deadline = Instant::now()
                .checked_add(Duration::from_millis(request.timeout_ms))
                .unwrap_or_else(|| Instant::now() + Duration::from_secs(60));
            let ask = Ask::asking(Some(deadline));
            if self
                .consent_to_host_as("browse", &host, port, ask)
                .is_none()
            {
                return Err(self.browse_refuse(
                    &request.url,
                    BrowseError::Permission(format!(
                        "visiting {host} was not approved. Without an interface, pass --allow-host {host}"
                    )),
                ));
            }
        }

        let id = {
            let mut table = lock(&self.browse.table);
            if !table.visits.contains_key(&visit) {
                drop(table);
                return Err(self.browse_refuse(
                    &request.url,
                    BrowseError::Invalid(format!("unknown visit {visit}")),
                ));
            }
            if table.slots.len() >= MAX_BROWSE_REQUESTS {
                drop(table);
                return Err(self.browse_refuse(
                    &request.url,
                    BrowseError::Limit(format!(
                        "at most {MAX_BROWSE_REQUESTS} requests may be unfinished or not yet taken"
                    )),
                ));
            }
            let Some(id) = table.next_id() else {
                drop(table);
                return Err(self.browse_refuse(
                    &request.url,
                    BrowseError::Limit("request ids are exhausted".to_string()),
                ));
            };
            id
        };

        let method = request.method.clone();
        let error_url = normalized_url.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let ctx = TaskContext {
            browse: self.browse.clone(),
            transport: self.transport.clone(),
            test_resolver: self.test_resolver.clone(),
            denials: self.denials.clone(),
            state_dir: self.roots.state_dir.clone(),
            name: self.name.clone(),
            visit_id: visit,
            request_id: id,
            request: BrowseRequest {
                url: normalized_url.clone(),
                ..request
            },
            method,
            url: normalized_url,
            host,
            port,
            target_local,
        };
        let abort = spawn_background_send(async move {
            let _ = rx.await;
            run_task(ctx).await;
        });
        {
            let mut table = lock(&self.browse.table);
            if !table.visits.contains_key(&visit) {
                drop(table);
                abort.abort();
                return Err(self.browse_refuse(
                    &error_url,
                    BrowseError::Invalid(format!("unknown visit {visit}")),
                ));
            }
            if table.slots.len() >= MAX_BROWSE_REQUESTS {
                drop(table);
                abort.abort();
                return Err(self.browse_refuse(
                    &error_url,
                    BrowseError::Limit(format!(
                        "at most {MAX_BROWSE_REQUESTS} requests may be unfinished or not yet taken"
                    )),
                ));
            }
            if let Some(entry) = table.visits.get_mut(&visit) {
                entry.contacted.insert(key);
            }
            table.slots.insert(id, Slot::Running { visit, task: abort });
        }
        let _ = tx.send(());
        Ok(id)
    }

    /// Requests that finished since the last `wait`; empty after `timeout_ms`.
    pub fn browse_wait(&self, timeout_ms: u64) -> Result<Vec<u32>, BrowseError> {
        self.ensure_browse("wait")?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.min(MAX_BROWSE_WAIT_MS));
        loop {
            {
                let mut table = lock(&self.browse.table);
                if !table.finished.is_empty() {
                    return Ok(table.finished.drain(..).collect());
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(Vec::new());
            }
            let remaining = deadline.saturating_duration_since(now);
            let notified = self.browse.ready.notified();
            match self.drive_cancellable(None, async move {
                super::net::within(remaining, notified).await
            }) {
                Ok(_) => {}
                Err(err) => {
                    return Err(match err {
                        CapabilityError::Io(detail)
                            if detail.contains("cancelled") || detail.contains("stopped") =>
                        {
                            BrowseError::Cancelled
                        }
                        other => BrowseError::Io(other.to_string()),
                    });
                }
            }
        }
    }

    /// Take one finished response, once.
    pub fn browse_take(&self, request: u32) -> Result<BrowseResponse, BrowseError> {
        self.ensure_browse("take")?;
        let mut table = lock(&self.browse.table);
        match table.slots.get(&request) {
            None => {
                drop(table);
                Err(self.browse_refuse(
                    "take",
                    BrowseError::Invalid(format!("unknown request {request}")),
                ))
            }
            Some(Slot::Running { .. }) => {
                drop(table);
                Err(self.browse_refuse(
                    "take",
                    BrowseError::Invalid(format!("request {request} is still running")),
                ))
            }
            Some(Slot::Done { .. }) => {
                table.finished.retain(|id| *id != request);
                let Some(Slot::Done { result, .. }) = table.slots.remove(&request) else {
                    return Err(BrowseError::Invalid(format!("unknown request {request}")));
                };
                if let Ok(response) = &result {
                    table.held = table.held.saturating_sub(response.body.len() as u64);
                }
                drop(table);
                result
            }
        }
    }

    /// Stop a request and forget it.
    pub fn browse_cancel(&self, request: u32) {
        let abort = {
            let mut table = lock(&self.browse.table);
            table.finished.retain(|id| *id != request);
            table.drop_slot(request).and_then(|(abort, _)| abort)
        };
        if let Some(abort) = abort {
            abort.abort();
        }
    }

    /// Stop everything and empty the table; ids are never reused.
    pub fn browse_reset(&self) {
        let aborts: Vec<BackgroundTask> = {
            let mut table = lock(&self.browse.table);
            table.visits.clear();
            table.finished.clear();
            table.held = 0;
            let ids: Vec<u32> = table.slots.keys().copied().collect();
            let mut aborts = Vec::new();
            for id in ids {
                if let Some((Some(abort), _)) = table.drop_slot(id) {
                    aborts.push(abort);
                }
            }
            aborts
        };
        for abort in aborts {
            abort.abort();
        }
    }
}
