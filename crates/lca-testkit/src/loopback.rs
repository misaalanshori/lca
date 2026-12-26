//! A loopback HTTP/1.1 server for tests (gh #753).
//!
//! The listener blocks on purpose: on Windows an accepted socket inherits the
//! listener's non-blocking mode, and a server that polls `accept` then fails
//! its first read whenever the request has not arrived yet.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Longest wait for one read or write on a connection.
const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest request head.
const MAX_HEAD: usize = 64 * 1024;
/// Largest request body.
const MAX_BODY: usize = 8 * 1024 * 1024;

type Handler = Arc<dyn Fn(&LoopbackRequest) -> LoopbackResponse + Send + Sync>;

/// One request, as it arrived.
#[derive(Clone, Debug)]
pub struct LoopbackRequest {
    /// `GET`, `POST`, `CONNECT`.
    pub method: String,
    /// The target exactly as sent: `/path?query`, an absolute URI from a client
    /// that uses this server as its proxy, or `host:port` for `CONNECT`.
    pub target: String,
    /// Names in lower case, values trimmed, in order.
    pub headers: Vec<(String, String)>,
    /// The body, by `content-length`; empty without that header.
    pub body: Vec<u8>,
}

impl LoopbackRequest {
    /// The target up to the first `?`.
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or_default()
    }

    /// The first header with this name, compared without case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// One answer. `content-length` and `connection: close` are added on writing.
#[derive(Clone, Debug)]
pub struct LoopbackResponse {
    /// The status code.
    pub status: u16,
    /// Headers besides the two that are added.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
}

impl LoopbackResponse {
    /// An answer with this status, content type and body.
    pub fn new(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> LoopbackResponse {
        LoopbackResponse {
            status,
            headers: vec![("content-type".to_string(), content_type.to_string())],
            body: body.into(),
        }
    }

    /// 200 with `text/plain`.
    pub fn text(body: impl Into<Vec<u8>>) -> LoopbackResponse {
        LoopbackResponse::new(200, "text/plain", body)
    }

    /// 200 with `application/json`.
    pub fn json(value: &serde_json::Value) -> LoopbackResponse {
        LoopbackResponse::new(200, "application/json", value.to_string())
    }

    /// The same answer with one more header.
    pub fn with_header(mut self, name: &str, value: &str) -> LoopbackResponse {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

/// A loopback HTTP/1.1 server that lives until it is dropped.
pub struct LoopbackServer {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<LoopbackRequest>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LoopbackServer {
    /// Answer every request with `handler`.
    pub fn start(
        handler: impl Fn(&LoopbackRequest) -> LoopbackResponse + Send + Sync + 'static,
    ) -> LoopbackServer {
        LoopbackServer::run(Some(Arc::new(handler)))
    }

    /// Count every connection and close it without reading: proof that nothing connected.
    pub fn refusing() -> LoopbackServer {
        LoopbackServer::run(None)
    }

    fn run(handler: Option<Handler>) -> LoopbackServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let addr = listener.local_addr().expect("the bound address");
        let hits = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, log, stopped) = (hits.clone(), requests.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            loop {
                let accepted = listener.accept();
                if stopped.load(Ordering::SeqCst) {
                    return;
                }
                let Ok((stream, _)) = accepted else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                seen.fetch_add(1, Ordering::SeqCst);
                if let Some(handler) = handler.clone() {
                    let log = log.clone();
                    // Its own thread: a silent client must not hold up the next one.
                    std::thread::spawn(move || serve(stream, &log, &handler));
                }
            }
        });
        LoopbackServer {
            addr,
            hits,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    /// `http://127.0.0.1:<port>`, without a slash at the end.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// The port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Accepted connections so far.
    pub fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    /// Every request read so far. A request is in here before its answer is sent.
    pub fn requests(&self) -> Vec<LoopbackRequest> {
        crate::lock(&self.requests).clone()
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the blocking `accept`. Without that connection, joining would hang.
        if TcpStream::connect_timeout(&self.addr, Duration::from_secs(1)).is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

fn serve(mut stream: TcpStream, log: &Mutex<Vec<LoopbackRequest>>, handler: &Handler) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let response = match read_request(&mut stream) {
        Ok(request) => {
            crate::lock(log).push(request.clone());
            handler(&request)
        }
        Err((status, why)) => LoopbackResponse::new(status, "text/plain", why),
    };
    let reason = if response.status < 400 { "OK" } else { "Error" };
    let mut head = format!("HTTP/1.1 {} {reason}\r\n", response.status);
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n",
        response.body.len()
    ));
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

fn read_request(stream: &mut TcpStream) -> Result<LoopbackRequest, (u16, &'static str)> {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    let head_end = loop {
        if let Some(at) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break at;
        }
        if bytes.len() > MAX_HEAD {
            return Err((413, "the request head is over 64 KiB"));
        }
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return Err((400, "the request head ended early")),
            Ok(count) => bytes.extend_from_slice(&buffer[..count]),
        }
    };
    let head = String::from_utf8_lossy(&bytes[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target)) = (first.next(), first.next()) else {
        return Err((400, "the request line is not `METHOD target HTTP/1.1`"));
    };
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    let mut request = LoopbackRequest {
        method: method.to_string(),
        target: target.to_string(),
        headers,
        body: bytes.split_off(head_end + 4),
    };
    if request.header("transfer-encoding").is_some() {
        return Err((501, "the test server does not read chunked bodies"));
    }
    let length: usize = match request.header("content-length") {
        Some(value) => value
            .parse()
            .map_err(|_| (400, "content-length is not a number"))?,
        None => 0,
    };
    if length > MAX_BODY {
        return Err((413, "the request body is over 8 MiB"));
    }
    while request.body.len() < length {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return Err((400, "the request body ended early")),
            Ok(count) => request.body.extend_from_slice(&buffer[..count]),
        }
    }
    request.body.truncate(length);
    Ok(request)
}
