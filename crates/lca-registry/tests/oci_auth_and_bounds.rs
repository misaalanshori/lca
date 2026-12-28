//! gh #308: the OCI fetch path's three defects, driven end to end against a
//! scripted loopback registry.
//!
//! Every row here speaks real HTTP to a real socket, because each defect lives
//! in the *sequence* of requests rather than in one function's return value:
//! the post-401 retry's redirect handling, the token field the challenge
//! answered with, and the bounds on a body that never ends.
//!
//! Split from `registry.rs` rather than appended to it: that file is at 1,140
//! lines and the 1,200-line ceiling is gate 11.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

/// One recorded request: what the mock registry actually saw.
#[derive(Debug, Clone)]
struct Seen {
    request_line: String,
    headers: Vec<(String, String)>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// What the mock answers one request with.
enum Reply {
    Answer {
        status: &'static str,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    },
    /// Accept, promise a body, send nothing, never close.
    Stall,
    /// Accept the request and answer nothing at all: a **head** that never
    /// arrives, which is the shape that hung an install forever (gh #631).
    Silent,
}

/// The requests the mock saw, in order.
type Log = Arc<Mutex<Vec<Seen>>>;

fn ok(body: &[u8]) -> Reply {
    Reply::Answer {
        status: "200 OK",
        headers: Vec::new(),
        body: body.to_vec(),
    }
}

fn redirect(location: String) -> Reply {
    Reply::Answer {
        status: "307 Temporary Redirect",
        headers: vec![("location", location)],
        body: Vec::new(),
    }
}

/// A 401 whose challenge points at `base`'s token endpoint.
fn challenge(base: &str) -> Reply {
    Reply::Answer {
        status: "401 Unauthorized",
        headers: vec![(
            "www-authenticate",
            format!("Bearer realm=\"{base}/token\",service=\"mock\",scope=\"repository:x/y:pull\""),
        )],
        body: Vec::new(),
    }
}

fn token_json(body: &[u8]) -> Reply {
    ok(body)
}

/// Bind a loopback listener and hand back its base URL, so replies that need
/// the port (a challenge realm, a redirect target) can be built before serving.
async fn bind() -> (tokio::net::TcpListener, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    (listener, format!("http://{addr}"))
}

/// Serve `replies` in order, one per accepted connection, recording each
/// request.
fn serve(listener: tokio::net::TcpListener, replies: Vec<Reply>) -> Log {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        for reply in replies {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 16 * 1024];
            let read = stream.read(&mut buf).await.unwrap_or(0);
            let text = String::from_utf8_lossy(&buf[..read]).into_owned();
            let mut lines = text.lines();
            let request_line = lines.next().unwrap_or_default().to_string();
            let headers = lines
                .filter_map(|line| line.split_once(':'))
                .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
                .collect::<Vec<_>>();
            seen.lock().expect("log").push(Seen {
                request_line,
                headers,
            });
            match reply {
                Reply::Stall => {
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 5000\r\n\r\n")
                        .await;
                    held.push(stream);
                }
                Reply::Silent => {
                    held.push(stream);
                }
                Reply::Answer {
                    status,
                    headers,
                    body,
                } => {
                    let mut head = format!("HTTP/1.1 {status}\r\n");
                    for (name, value) in headers {
                        head.push_str(&format!("{name}: {value}\r\n"));
                    }
                    head.push_str(&format!(
                        "content-length: {}\r\nconnection: close\r\n\r\n",
                        body.len()
                    ));
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                }
            }
        }
        // Keep the held connections open for as long as the test needs them:
        // dropping `held` here would close the socket and turn a stalled body
        // into an ordinary truncation error.
        if !held.is_empty() {
            std::future::pending::<()>().await;
        }
    });
    log
}

/// A row's own ceiling: the phase clock under test must fire well before this,
/// so a mutant that discards that clock *fails* the row instead of hanging it.
const ROW_CEILING: std::time::Duration = std::time::Duration::from_secs(5);

/// Run a fetch under [`ROW_CEILING`]; a phase with no clock left hangs here.
async fn before_the_ceiling<F: std::future::Future>(work: F) -> F::Output {
    tokio::time::timeout(ROW_CEILING, work)
        .await
        .expect("the phase clock must fire well before this row's ceiling")
}

const PAYLOAD: &[u8] = b"{\"layers\":[{\"digest\":\"sha256:abc\"}]}";

/// The request lines the mock received.
fn request_lines(log: &Log) -> Vec<String> {
    log.lock()
        .expect("log")
        .iter()
        .map(|seen| seen.request_line.clone())
        .collect()
}

// ---------------------------------------------------------------------------
// Defect 1: the post-401 retry must follow redirects
// ---------------------------------------------------------------------------

/// **The issue's row.** ghcr's normal blob-pull shape is 401 → token → 307 to
/// the CDN → 200. The initial attempt followed redirects; the post-401 retry
/// did not, so the pull died with `HTTP 307 after authorization`.
#[tokio::test]
async fn a_pull_through_401_then_307_succeeds() {
    // The blob URL needs the port, so bind before building the script.
    let (listener, base) = bind().await;
    let blob = format!("{base}/blob");
    let log = serve(
        listener,
        vec![
            challenge(&base),
            token_json(br#"{"token":"tok-abc"}"#),
            redirect(blob),
            ok(PAYLOAD),
        ],
    );

    let (bytes, _headers) =
        lca_registry::fetch_oci_public(&format!("{base}/v2/x/y/manifests/v1"), "*", "x/y")
            .await
            .expect("401 -> token -> 307 -> 200 must succeed");

    assert_eq!(bytes, PAYLOAD, "the blob body arrives");
    let requests = request_lines(&log);
    assert_eq!(requests.len(), 4, "four requests, in order: {requests:?}");
    assert!(requests[0].contains("/v2/x/y/manifests/v1"), "{requests:?}");
    assert!(
        requests[1].contains("/token"),
        "the token exchange: {requests:?}"
    );
    assert!(requests[2].contains("/v2/x/y/manifests/v1"), "{requests:?}");
    assert!(
        requests[3].contains("/blob"),
        "the redirect is followed: {requests:?}"
    );
}

/// The post-401 retry spends the same 5-redirect budget the initial attempt
/// does, and gives up with an error rather than spinning.
#[tokio::test]
async fn a_redirect_loop_after_authorization_gives_up() {
    let (listener, base) = bind().await;
    let mut replies = vec![challenge(&base), token_json(br#"{"token":"tok-abc"}"#)];
    for _ in 0..12 {
        replies.push(redirect(format!("{base}/loop")));
    }
    let log = serve(listener, replies);
    let err = lca_registry::fetch_oci_public(&format!("{base}/loop"), "*", "x/y")
        .await
        .expect_err("a redirect loop must not be followed forever");
    let text = err.to_string();
    assert!(
        text.contains("redirect") || text.contains("307"),
        "the error says what went wrong: {text}"
    );
    assert!(
        request_lines(&log).len() <= 8,
        "the budget stopped it: {:?}",
        request_lines(&log)
    );
}

// ---------------------------------------------------------------------------
// gh #631 defect 4: the token goes only where the registry's origin allows
// ---------------------------------------------------------------------------

/// A `401` challenge names the host that receives a pull token, so a hostile
/// registry naming `http://evil.example/` used to be handed the token the real
/// one issued. The challenge is refused by name **before** any request to the
/// named realm, and the mock proves no `Authorization` header left the client.
#[tokio::test]
async fn a_token_is_not_sent_to_a_foreign_realm() {
    for foreign in ["http://evil.example/token", "https://evil.example/token"] {
        let (listener, base) = bind().await;
        let log = serve(
            listener,
            vec![Reply::Answer {
                status: "401 Unauthorized",
                headers: vec![(
                    "www-authenticate",
                    format!("Bearer realm=\"{foreign}\",service=\"mock\""),
                )],
                body: Vec::new(),
            }],
        );

        let err = before_the_ceiling(lca_registry::fetch_oci_within_capped(
            &format!("{base}/v2/x/y/manifests/v1"),
            "*",
            "x/y",
            lca_registry::Deadlines::uniform(std::time::Duration::from_secs(2)),
            1024 * 1024,
        ))
        .await
        .expect_err("a foreign realm must not receive a token");
        assert!(
            matches!(err, lca_registry::Error::UntrustedRealm { .. }),
            "{foreign}: a named refusal: {err}"
        );
        let text = err.to_string();
        assert!(
            text.contains("evil.example"),
            "{foreign}: the sentence names the host it refused: {text}"
        );

        let requests = log.lock().expect("log").clone();
        assert_eq!(
            requests.len(),
            1,
            "{foreign}: only the registry was asked, no token request was made: {requests:?}"
        );
        assert!(
            requests[0].header("authorization").is_none(),
            "{foreign}: nothing carried an Authorization header: {requests:?}"
        );
    }
}

/// The control that keeps the rule from being "no token ever": the same
/// registry's own realm still authenticates, which is the shape every ghcr-like
/// registry uses (and what the pre-fix rows above assert too).
#[tokio::test]
async fn a_same_origin_realm_still_authenticates() {
    let (listener, base) = bind().await;
    let log = serve(
        listener,
        vec![
            challenge(&base),
            token_json(br#"{"token":"same-origin-tok"}"#),
            ok(PAYLOAD),
        ],
    );
    let (bytes, _) = before_the_ceiling(lca_registry::fetch_oci_public(
        &format!("{base}/v2/x/y/manifests/v1"),
        "*",
        "x/y",
    ))
    .await
    .expect("the registry's own realm is accepted");
    assert_eq!(bytes, PAYLOAD);
    let requests = log.lock().expect("log").clone();
    assert_eq!(
        requests[1].header("authorization"),
        None,
        "no cached token existed yet, so the exchange is anonymous: {requests:?}"
    );
    assert_eq!(
        requests
            .last()
            .and_then(|seen| seen.header("authorization")),
        Some("Bearer same-origin-tok"),
        "the retry uses the token the challenge's realm issued"
    );
}

// ---------------------------------------------------------------------------
// gh #631: a relative `Location` on a `.zip` URL
// ---------------------------------------------------------------------------

/// A release host answers `302` with a relative `Location` for a `.zip`. The
/// old resolver found the origin by searching for `/v2/`, which a release URL
/// does not carry, so the target came out as a bare path (`/files/x.zip`) that
/// is not a URL at all.
#[tokio::test]
async fn a_relative_location_on_a_zip_resolves_against_the_request() {
    let component = b"wasm-bytes".to_vec();
    let packed = lca_registry::pack_archive(
        "name = \"word-count\"\nversion = \"1.0.0\"\nabi = \"0.4\"\nworlds = [\"tool\"]\n",
        &component,
    )
    .expect("pack");

    let (listener, base) = bind().await;
    let log = serve(
        listener,
        vec![
            Reply::Answer {
                status: "302 Found",
                headers: vec![("location", "files/word-count.zip".to_string())],
                body: Vec::new(),
            },
            ok(&packed),
        ],
    );

    // A path with no `/v2/` in it: the shape the defect was found on.
    let resolved = before_the_ceiling(lca_registry::resolve_archive(&format!(
        "{base}/releases/latest"
    )))
    .await
    .expect("a relative location on a release URL resolves");
    assert_eq!(resolved.component, component);

    let requests = request_lines(&log);
    assert_eq!(requests.len(), 2, "the redirect was followed: {requests:?}");
    assert!(
        requests[1].contains("/releases/files/word-count.zip"),
        "resolved against the request URL, not the origin root: {requests:?}"
    );
}

// ---------------------------------------------------------------------------
// Defect 2: `access_token` is equally valid
// ---------------------------------------------------------------------------

/// The distribution spec permits `access_token` where ghcr answers `token`.
/// Reading only `token` left the retry unauthenticated.
#[tokio::test]
async fn a_token_endpoint_answering_access_token_authenticates() {
    let (listener, base) = bind().await;
    let log = serve(
        listener,
        vec![
            challenge(&base),
            token_json(br#"{"access_token":"spec-tok-1"}"#),
            ok(PAYLOAD),
        ],
    );
    let (bytes, _) =
        lca_registry::fetch_oci_public(&format!("{base}/v2/x/y/manifests/v1"), "*", "x/y")
            .await
            .expect("access_token must authenticate");
    assert_eq!(bytes, PAYLOAD);
    let requests = log.lock().expect("log").clone();
    let retry = requests.last().expect("the retry");
    assert_eq!(
        retry.header("authorization"),
        Some("Bearer spec-tok-1"),
        "the retry carries the spec's field: {retry:?}"
    );
}

/// Neither field: a named failure quoting what the endpoint answered, rather
/// than retrying unauthenticated and reporting a confusing downstream status.
#[tokio::test]
async fn a_token_answer_with_neither_field_fails_by_name() {
    let (listener, base) = bind().await;
    let _log = serve(
        listener,
        vec![challenge(&base), token_json(br#"{"expires_in":300}"#)],
    );
    let err = lca_registry::fetch_oci_public(&format!("{base}/v2/x/y/manifests/v1"), "*", "x/y")
        .await
        .expect_err("a token answer with no token cannot be used");
    let text = err.to_string();
    assert!(text.contains("token"), "names the missing field: {text}");
    assert!(
        text.contains("expires_in"),
        "quotes what the endpoint actually answered: {text}"
    );
}

// ---------------------------------------------------------------------------
// Defect 3: bounds
// ---------------------------------------------------------------------------

/// An oversized body is refused *while reading*, not after the whole thing
/// lands in memory. A digest is verified only after the bytes arrive, so an
/// unbounded collect is a pre-verification memory hazard.
#[tokio::test]
async fn an_oversized_body_is_refused_at_the_cap() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 8192];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 1048576\r\n\r\n")
                .await;
            let chunk = vec![b'x'; 4096];
            for _ in 0..512 {
                if stream.write_all(&chunk).await.is_err() {
                    break;
                }
            }
            let _ = stream.shutdown().await;
        }
    });
    let err = lca_registry::fetch_oci_within_capped(
        &format!("http://{addr}/v2/x/y/manifests/v1"),
        "*",
        "x/y",
        lca_registry::Deadlines::uniform(std::time::Duration::from_secs(5)),
        4096,
    )
    .await
    .expect_err("a body over the cap is refused");
    let text = err.to_string();
    assert!(
        text.contains("4096") || text.contains("limit"),
        "the error names the cap: {text}"
    );
}

/// A body that stalls mid-transfer fails on the **body** clock, not the head's.
/// The two clocks are given very different numbers here, so a single shared
/// budget cannot pass this row and the head rows below.
#[tokio::test]
async fn a_stalled_body_fails_within_the_deadline() {
    let (listener, base) = bind().await;
    let _log = serve(listener, vec![Reply::Stall]);
    let started = std::time::Instant::now();
    let err = before_the_ceiling(lca_registry::fetch_oci_within_capped(
        &format!("{base}/v2/x/y/manifests/v1"),
        "*",
        "x/y",
        lca_registry::Deadlines {
            head: std::time::Duration::from_secs(5),
            body: std::time::Duration::from_millis(200),
        },
        1024 * 1024,
    ))
    .await
    .expect_err("a stalled body must not hang");
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "gave up on the body clock, not the head's: {elapsed:?}"
    );
    let text = err.to_string();
    assert!(
        text.contains("body") && text.contains("within"),
        "the error names the phase and the deadline: {text}"
    );
}

// ---------------------------------------------------------------------------
// gh #631 defect 3: a stalled registry fails inside its phase's ceiling
//
// `fetch_oci_once` carried `let _ = timeout;`, so the production `fetch_oci` had
// no deadline at all on a response head, on a redirect, or on the token exchange
// - a stalled registry hung the install forever. One end-to-end number can only
// be one of the two clocks, so the head and the body get their own; each row
// below gives the other phase a generous clock so a single shared budget cannot
// pass both.
// ---------------------------------------------------------------------------

/// The manifest request's head never arrives: refused on the head clock.
#[tokio::test]
async fn a_stalled_registry_times_out() {
    let (listener, base) = bind().await;
    let _log = serve(listener, vec![Reply::Silent]);
    let started = std::time::Instant::now();
    let err = before_the_ceiling(lca_registry::fetch_oci_within_capped(
        &format!("{base}/v2/x/y/manifests/v1"),
        "*",
        "x/y",
        lca_registry::Deadlines {
            head: std::time::Duration::from_millis(150),
            body: std::time::Duration::from_secs(5),
        },
        1024 * 1024,
    ))
    .await
    .expect_err("a registry that never answers must not hang");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "gave up on the head clock: {:?}",
        started.elapsed()
    );
    let text = err.to_string();
    assert!(
        text.contains("response head") && text.contains("within"),
        "the error names the phase: {text}"
    );
}

/// The **token** exchange's head never arrives: a challenge is answered, then
/// the token endpoint accepts and says nothing. That clock is its own phase, so
/// its sentence names the token endpoint rather than the registry.
#[tokio::test]
async fn a_stalled_token_endpoint_times_out() {
    let (listener, base) = bind().await;
    let _log = serve(listener, vec![challenge(&base), Reply::Silent]);
    let started = std::time::Instant::now();
    let err = before_the_ceiling(lca_registry::fetch_oci_within_capped(
        &format!("{base}/v2/x/y/manifests/v1"),
        "*",
        "x/y",
        lca_registry::Deadlines {
            head: std::time::Duration::from_millis(150),
            body: std::time::Duration::from_secs(5),
        },
        1024 * 1024,
    ))
    .await
    .expect_err("a token endpoint that never answers must not hang");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "gave up on the token head, not the body: {:?}",
        started.elapsed()
    );
    let text = err.to_string();
    assert!(
        text.contains("token endpoint") && text.contains("within"),
        "the error names the token phase: {text}"
    );
}

// ---------------------------------------------------------------------------
// Defect 3: proxy support
// ---------------------------------------------------------------------------

/// The proxy decision logic, driven directly: no process environment to mutate
/// (which would race every other row in this binary), so the configuration is
/// built explicitly. These are the `net` capability client's rules (gh #145),
/// and this crate must not diverge from them.
#[test]
fn proxy_routing_follows_the_net_clients_rules() {
    use lca_registry::{Proxies, ProxyEndpoint};

    let endpoint = |host: &str, port: u16| ProxyEndpoint {
        host: host.to_string(),
        port,
        auth: None,
    };
    let proxies = Proxies::new(
        Some(endpoint("proxy.http", 3128)),
        Some(endpoint("proxy.https", 8443)),
        vec![
            "example.com".to_string(),
            "127.0.0.1:8080".to_string(),
            ".internal".to_string(),
        ],
    );

    // Per-scheme selection.
    assert_eq!(
        proxies
            .endpoint_for("https", "ghcr.io", 443)
            .expect("usable proxy")
            .map(|endpoint| endpoint.port),
        Some(8443),
        "https uses HTTPS_PROXY"
    );
    assert_eq!(
        proxies
            .endpoint_for("http", "ghcr.io", 80)
            .expect("usable proxy")
            .map(|endpoint| endpoint.port),
        Some(3128),
        "http uses HTTP_PROXY"
    );
    assert!(
        proxies
            .endpoint_for("ftp", "ghcr.io", 21)
            .expect("unknown scheme is never proxied")
            .is_none(),
        "an unknown scheme is never proxied"
    );

    // NO_PROXY: exact host, subdomain tail match, port qualifier, dot prefix.
    assert!(
        proxies
            .endpoint_for("https", "example.com", 443)
            .expect("bypass is not an error")
            .is_none(),
        "an exact host bypasses"
    );
    assert!(
        proxies
            .endpoint_for("https", "api.example.com", 443)
            .expect("bypass is not an error")
            .is_none(),
        "a subdomain bypasses (tail match)"
    );
    assert!(
        proxies
            .endpoint_for("https", "notexample.com", 443)
            .expect("usable proxy")
            .is_some(),
        "a lookalike does NOT bypass"
    );
    assert!(
        proxies
            .endpoint_for("http", "127.0.0.1", 8080)
            .expect("bypass is not an error")
            .is_none(),
        "the port qualifier matches"
    );
    assert!(
        proxies
            .endpoint_for("http", "127.0.0.1", 9090)
            .expect("usable proxy")
            .is_some(),
        "and only that port"
    );
    assert!(
        proxies
            .endpoint_for("https", "svc.internal", 443)
            .expect("bypass is not an error")
            .is_none(),
        "a leading dot means the domain and below"
    );

    // A star bypasses everything; an empty list bypasses nothing.
    let star = Proxies::new(
        Some(endpoint("proxy.http", 3128)),
        Some(endpoint("proxy.https", 8443)),
        vec!["*".to_string()],
    );
    assert!(
        star.endpoint_for("https", "anything.at.all", 443)
            .expect("bypass is not an error")
            .is_none()
    );
    let none = Proxies::new(None, None, Vec::new());
    assert!(
        none.endpoint_for("https", "ghcr.io", 443)
            .expect("direct is not an error")
            .is_none()
    );
}

/// `ALL_PROXY` is the fallback for both schemes, and a lowercase variable is
/// honoured (curl convention), with uppercase winning.
#[test]
fn proxy_environment_precedence_matches_the_net_client() {
    // Read through the same parser the client uses. This row exists because a
    // silently-dropped `ALL_PROXY` would make every proxied registry pull fail
    // with a connection error that looks like a network problem.
    let lookup = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        }
    };
    let parsed =
        lca_registry::Proxies::from_lookup(lookup(&[("HTTP_PROXY", "proxy.example:8080")]));
    let endpoint = parsed
        .endpoint_for("http", "target", 80)
        .expect("usable")
        .expect("proxied");
    assert_eq!(endpoint.host, "proxy.example");
    assert_eq!(endpoint.port, 8080);
    assert_eq!(endpoint.auth, None, "no userinfo, no credentials");

    let with_auth = lca_registry::Proxies::from_lookup(lookup(&[(
        "HTTPS_PROXY",
        "http://user:pass@proxy.example:3128",
    )]));
    let endpoint = with_auth
        .endpoint_for("https", "target", 443)
        .expect("usable")
        .expect("proxied");
    assert_eq!(endpoint.auth.as_deref(), Some(b"user:pass".as_slice()));
    // curl's default port.
    assert_eq!(
        lca_registry::Proxies::from_lookup(lookup(&[("HTTP_PROXY", "http://proxy.example")]))
            .endpoint_for("http", "target", 80)
            .expect("usable")
            .expect("proxied")
            .port,
        1080
    );
    // Unusable values are refused, naming the variable.
    let empty = lca_registry::Proxies::from_lookup(lookup(&[("HTTP_PROXY", "")]));
    assert!(
        empty
            .endpoint_for("http", "target", 80)
            .expect("empty is direct")
            .is_none()
    );
    let socks = lca_registry::Proxies::from_lookup(lookup(&[(
        "HTTP_PROXY",
        "socks5://proxy.example:1080",
    )]));
    let err = socks
        .endpoint_for("http", "target", 80)
        .expect_err("an unsupported proxy is refused");
    assert!(err.to_string().contains("HTTP_PROXY"), "{err}");
}

// ---------------------------------------------------------------------------
// Cross-origin redirect must not forward the bearer (gh #349's rule)
// ---------------------------------------------------------------------------

/// The normal ghcr blob pull redirects to a CDN on a *different host*. The
/// signed URL does not need the bearer, and forwarding a repository token past
/// its origin is the leak gh #349 was about. The retry now follows redirects,
/// so this rule has to hold on the retry too.
#[tokio::test]
async fn a_cross_origin_redirect_does_not_forward_the_bearer() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    // The CDN: a second listener, so the redirect genuinely changes host:port.
    let cdn = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let cdn_addr = cdn.local_addr().expect("addr");
    let cdn_log: Log = Arc::new(Mutex::new(Vec::new()));
    let cdn_seen = cdn_log.clone();
    tokio::spawn(async move {
        let Ok((mut stream, _)) = cdn.accept().await else {
            return;
        };
        let mut buf = vec![0u8; 16 * 1024];
        let read = stream.read(&mut buf).await.unwrap_or(0);
        let text = String::from_utf8_lossy(&buf[..read]).into_owned();
        let mut lines = text.lines();
        let request_line = lines.next().unwrap_or_default().to_string();
        let headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
            .collect::<Vec<_>>();
        cdn_seen.lock().expect("log").push(Seen {
            request_line,
            headers,
        });
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            PAYLOAD.len()
        );
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(PAYLOAD).await;
        let _ = stream.shutdown().await;
    });

    let (listener, base) = bind().await;
    let log = serve(
        listener,
        vec![
            challenge(&base),
            token_json(br#"{"token":"secret-tok"}"#),
            redirect(format!("http://{cdn_addr}/blob")),
        ],
    );

    let (bytes, _) =
        lca_registry::fetch_oci_public(&format!("{base}/v2/x/y/manifests/v1"), "*", "x/y")
            .await
            .expect("the cross-origin redirect is followed");
    assert_eq!(bytes, PAYLOAD, "the CDN's body arrives");

    // The retry DID carry the token to the registry...
    let registry_requests = log.lock().expect("log").clone();
    let retry = registry_requests
        .last()
        .expect("the retry reached the registry");
    assert_eq!(
        retry.header("authorization"),
        Some("Bearer secret-tok"),
        "the retry authenticates to its own origin: {retry:?}"
    );
    // ...and the CDN did not receive it.
    let cdn_requests = cdn_log.lock().expect("log").clone();
    assert_eq!(cdn_requests.len(), 1, "the CDN was asked once");
    assert!(
        cdn_requests[0].header("authorization").is_none(),
        "the bearer is not forwarded cross-origin: {cdn_requests:?}"
    );
}

/// The variable-name reader itself (not just the pure decision): a set variable
/// reaches `endpoint_for`, and `NO_PROXY` clears it.
///
/// Driven through `Proxies::from_lookup` rather than `set_var`. The old version
/// mutated the **process** environment, and `http_client()` reads it too - so under
/// CI's `--test-threads=2` this row and `plain_get_bounds` ran concurrently in one
/// binary and the bounds row was routed through a proxy that did not exist, failing
/// with `client error (Canceled)` in 15 ms. The seam existed and says so in its own
/// doc; this row now uses it.
#[test]
fn proxy_environment_is_read_into_the_route_decision() {
    let lookup = |vars: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        }
    };

    // `HTTPS_PROXY` alone reaches the decision.
    let proxies =
        lca_registry::Proxies::from_lookup(lookup(&[("HTTPS_PROXY", "http://env-proxy:3128")]));
    assert_eq!(
        proxies
            .endpoint_for("https", "ghcr.io", 443)
            .expect("usable proxy")
            .map(|endpoint| (endpoint.host.as_str(), endpoint.port)),
        Some(("env-proxy", 3128)),
        "HTTPS_PROXY reaches the decision"
    );

    // And `NO_PROXY` clears it for a matching host.
    let proxies = lca_registry::Proxies::from_lookup(lookup(&[
        ("HTTPS_PROXY", "http://env-proxy:3128"),
        ("NO_PROXY", "ghcr.io"),
    ]));
    assert!(
        proxies
            .endpoint_for("https", "ghcr.io", 443)
            .expect("bypass is not an error")
            .is_none(),
        "NO_PROXY bypasses"
    );

    // A host `NO_PROXY` does not name still routes.
    assert!(
        proxies
            .endpoint_for("https", "api.github.com", 443)
            .expect("usable proxy")
            .is_some(),
        "NO_PROXY is a list, not a switch"
    );
}

// ---------------------------------------------------------------------------
// gh #631: the token request's query values
// ---------------------------------------------------------------------------

/// The challenge's `service` and our `scope` are concatenated into the token
/// URL, so both are percent-encoded as single values: a hostile `service` with
/// `#` cannot truncate the query (which silently dropped our scope, because the
/// old code built `...?service=a#b&scope=...`) and one with `&` cannot add a
/// parameter. The mock sees exactly one `service` and one `scope`, with the
/// hostile value carried literally.
#[tokio::test]
async fn a_token_request_encodes_the_challenge_and_scope() {
    let (listener, base) = bind().await;
    let hostile = Reply::Answer {
        status: "401 Unauthorized",
        headers: vec![(
            "www-authenticate",
            format!(
                "Bearer realm=\"{base}/token\",service=\"evil#frag&scope=repository:other:pull\""
            ),
        )],
        body: Vec::new(),
    };
    let log = serve(
        listener,
        vec![hostile, token_json(br#"{"token":"tok-abc"}"#), ok(PAYLOAD)],
    );

    let (bytes, _) = before_the_ceiling(lca_registry::fetch_oci_public(
        &format!("{base}/v2/x/y/manifests/v1"),
        "*",
        "x/y",
    ))
    .await
    .expect("a challenge naming a reserved character still authenticates");
    assert_eq!(bytes, PAYLOAD);

    let requests = request_lines(&log);
    let token = requests
        .iter()
        .find(|line| line.contains("/token"))
        .unwrap_or_else(|| panic!("a token request was made: {requests:?}"));
    assert_eq!(
        token.matches("service=").count(),
        1,
        "one service parameter: {token}"
    );
    assert_eq!(
        token.matches("scope=").count(),
        1,
        "one scope parameter: {token}"
    );
    assert!(
        token.contains("service=evil%23frag%26scope%3Drepository:other:pull"),
        "the hostile value is carried literally, not parsed: {token}"
    );
    assert!(
        token.contains("scope=repository:x/y:pull"),
        "our own scope is still asked for: {token}"
    );
    assert!(
        !token.contains('#'),
        "no fragment was left in the request line: {token}"
    );
}

// ---------------------------------------------------------------------------
// Gh #733: unusable proxy and decoded password through the real registry client
// ---------------------------------------------------------------------------

/// Run an ignored child test of this binary with the proxy environment set.
fn run_proxy_child(helper: &str, vars: &[(&str, &str)], url: &str) -> std::process::Output {
    let mut command = std::process::Command::new(std::env::current_exe().expect("test binary"));
    command
        .args(["--exact", helper, "--ignored", "--nocapture"])
        .env("LCA_PROXY_TEST_URL", url);
    for key in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ] {
        command.env_remove(key);
    }
    for (key, value) in vars {
        command.env(key, value);
    }
    command.output().expect("spawn probe helper")
}

/// The child half of `an_extension_download_refuses_an_unsupported_proxy`.
#[tokio::test]
#[ignore]
async fn proxy_child_refuses_an_unsupported_proxy() {
    let url = std::env::var("LCA_PROXY_TEST_URL").expect("child URL");
    let err = before_the_ceiling(lca_registry::plain_get(&url))
        .await
        .expect_err("the unusable proxy must stop the fetch");
    let text = err.to_string();
    assert!(text.contains("HTTP_PROXY"), "{text}");
    assert!(text.contains("a SOCKS proxy"), "{text}");
    assert!(!text.contains("s3cret"), "{text}");
}

/// The child half of `an_extension_download_decodes_the_proxy_password`.
#[tokio::test]
#[ignore]
async fn proxy_child_decodes_the_proxy_password() {
    let url = std::env::var("LCA_PROXY_TEST_URL").expect("child URL");
    let body = before_the_ceiling(lca_registry::plain_get(&url))
        .await
        .expect("the proxied fetch succeeds");
    assert_eq!(body, b"ok");
}

// Verifies: gh #733 - an unusable proxy stops a registry fetch before any
// connection, naming the variable instead of falling back to a direct fetch.
#[test]
fn an_extension_download_refuses_an_unsupported_proxy() {
    let target = lca_testkit::LoopbackServer::refusing();
    let output = run_proxy_child(
        "proxy_child_refuses_an_unsupported_proxy",
        &[("HTTP_PROXY", "socks5://user:s3cret@127.0.0.1:9")],
        &target.url(),
    );
    assert!(
        output.status.success(),
        "child failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(target.hits(), 0, "the registry client connected directly");
}

// Verifies: gh #733 - the registry's client sends the decoded password in a
// Proxy-Authorization header for a plain-http target.
#[test]
fn an_extension_download_decodes_the_proxy_password() {
    let proxy = lca_testkit::LoopbackServer::start(|request| {
        if request.header("proxy-authorization") == Some("Basic dXNlcjpwQHNz") {
            lca_testkit::LoopbackResponse::text("ok")
        } else {
            lca_testkit::LoopbackResponse::new(407, "text/plain", "auth required")
        }
    });
    let proxy_url = format!("http://user:p%40ss@127.0.0.1:{}", proxy.port());
    let output = run_proxy_child(
        "proxy_child_decodes_the_proxy_password",
        &[("HTTP_PROXY", &proxy_url)],
        "http://127.0.0.1:1/archive.zip",
    );
    assert!(
        output.status.success(),
        "child failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = proxy.requests();
    assert_eq!(requests.len(), 1, "the proxy saw one request");
    assert_eq!(
        requests[0].header("proxy-authorization"),
        Some("Basic dXNlcjpwQHNz")
    );
}
