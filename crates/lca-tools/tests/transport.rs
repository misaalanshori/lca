//! Gh #686: the outbound transport seam and the engine rules that sit above it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_permissions::{
    Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots, parse_local_pattern,
    parse_net_pattern,
};
use lca_protocol::CapabilityError;
use lca_tools::transport::{
    AddressPolicy, BodySource, HttpTransport, OutboundRequest, OutboundResponse, TransportError,
    TransportFuture,
};
use lca_tools::{Capabilities, CapabilityGrants};

struct Recording {
    answer: Decision,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Recording {
    fn always() -> (Recording, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        (
            Recording {
                answer: Decision::Always,
                asked: asked.clone(),
            },
            asked,
        )
    }
}

impl PermissionPrompt for Recording {
    fn ask(&mut self, action: &lca_permissions::Action) -> Decision {
        self.asked
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(action.display());
        self.answer
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn engine_with(
    name: &str,
    grants: CapabilityGrants,
    fake: Arc<Fake>,
    prompt: Arc<Mutex<dyn PermissionPrompt>>,
) -> Capabilities {
    let root = lca_testkit::scratch_path(&format!("lca-transport-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    let mut caps = Capabilities::new(
        "probe",
        grants,
        ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt,
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("workspace"),
        None,
    );
    caps.set_transport(fake);
    caps
}

fn engine(name: &str, grants: CapabilityGrants, fake: Arc<Fake>) -> Capabilities {
    let (prompt, _asked) = Recording::always();
    engine_with(name, grants, fake, Arc::new(Mutex::new(prompt)))
}

fn net_grants(hosts: &[&str]) -> CapabilityGrants {
    CapabilityGrants {
        net_declared: true,
        net: hosts
            .iter()
            .map(|host| parse_net_pattern(host).expect("pattern"))
            .collect(),
        ..CapabilityGrants::default()
    }
}

fn local_grants(patterns: &[&str]) -> CapabilityGrants {
    CapabilityGrants {
        net_local: patterns
            .iter()
            .map(|pattern| parse_local_pattern(pattern).expect("local pattern"))
            .collect(),
        ..CapabilityGrants::default()
    }
}

fn declared_only() -> CapabilityGrants {
    CapabilityGrants {
        net_declared: true,
        ..CapabilityGrants::default()
    }
}

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    url: String,
    headers: http::HeaderMap,
    body: Vec<u8>,
    checked_addresses: Vec<std::net::IpAddr>,
}

enum Step {
    Data(Vec<u8>),
    Wait(Arc<tokio::sync::Notify>),
    Error(String),
    End,
}

struct BodyState {
    steps: VecDeque<Step>,
}

struct FakeBody {
    state: Arc<Mutex<BodyState>>,
}

impl BodySource for FakeBody {
    fn next_chunk(&mut self, _max: usize) -> TransportFuture<'_, Option<Vec<u8>>> {
        let state = self.state.clone();
        Box::pin(async move {
            loop {
                let waiting = {
                    let guard = state.lock().unwrap_or_else(|err| err.into_inner());
                    match guard.steps.front() {
                        Some(Step::Wait(notify)) => Some(notify.clone()),
                        Some(_) => None,
                        None => return Ok(None),
                    }
                };
                if let Some(notify) = waiting {
                    notify.notified().await;
                    state
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .steps
                        .pop_front();
                    continue;
                }
                let step = state
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .steps
                    .pop_front();
                match step {
                    Some(Step::Data(data)) => return Ok(Some(data)),
                    Some(Step::Error(message)) => return Err(TransportError::Body(message)),
                    Some(Step::Wait(_)) => continue,
                    Some(Step::End) | None => return Ok(None),
                }
            }
        })
    }
}

struct Plan {
    status: u16,
    headers: http::HeaderMap,
    steps: VecDeque<Step>,
}

struct FakeState {
    policy: AddressPolicy,
    preflight: Option<String>,
    plans: VecDeque<Plan>,
    starts: Vec<Seen>,
}

struct Fake {
    state: Mutex<FakeState>,
}

impl Fake {
    fn new(policy: AddressPolicy) -> Arc<Fake> {
        Arc::new(Fake {
            state: Mutex::new(FakeState {
                policy,
                preflight: None,
                plans: VecDeque::new(),
                starts: Vec::new(),
            }),
        })
    }

    fn refuse_preflight(self: &Arc<Self>, message: &str) -> Arc<Self> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .preflight = Some(message.to_string());
        self.clone()
    }

    fn push_response(self: &Arc<Self>, status: u16, steps: Vec<Step>) -> Arc<Self> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .plans
            .push_back(Plan {
                status,
                headers: http::HeaderMap::new(),
                steps: steps.into(),
            });
        self.clone()
    }

    fn starts(&self) -> Vec<Seen> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .starts
            .clone()
    }
}

impl HttpTransport for Fake {
    fn start(&self, request: OutboundRequest) -> TransportFuture<'_, OutboundResponse> {
        let seen = Seen {
            method: request.method.to_string(),
            url: request.url.to_string(),
            headers: request.headers.clone(),
            body: request.body.clone(),
            checked_addresses: request.checked_addresses.clone(),
        };
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state.starts.push(seen);
        let plan = state.plans.pop_front().unwrap_or(Plan {
            status: 200,
            headers: http::HeaderMap::new(),
            steps: VecDeque::from([Step::End]),
        });
        let body = Box::new(FakeBody {
            state: Arc::new(Mutex::new(BodyState { steps: plan.steps })),
        });
        Box::pin(async move {
            Ok(OutboundResponse {
                status: plan.status,
                headers: plan.headers,
                body,
            })
        })
    }

    fn address_policy(&self) -> AddressPolicy {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .policy
    }

    fn preflight(&self, _url: &http::Uri) -> Result<(), String> {
        match &self
            .state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .preflight
        {
            Some(message) => Err(message.clone()),
            None => Ok(()),
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

// Verifies: gh #686 - one cancel wakes every wait on the engine, not just the
// first one a `notify_one` happened to reach.
#[test]
fn one_cancel_ends_every_wait_on_the_engine() {
    let fake = Fake::new(AddressPolicy::Pinned);
    let caps = Arc::new(engine("cancel-fanout", declared_only(), fake));
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let mut handles = Vec::new();
    for _ in 0..2 {
        let caps = caps.clone();
        let started_tx = started_tx.clone();
        let done_tx = done_tx.clone();
        handles.push(std::thread::spawn(move || {
            started_tx.send(()).expect("started");
            let outcome = caps.drive_cancellable_probe(std::future::pending::<()>());
            done_tx.send(outcome.is_err()).expect("done");
        }));
    }
    for _ in 0..2 {
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("both waits started");
    }
    std::thread::sleep(Duration::from_millis(50));
    caps.cancel();
    for i in 0..2 {
        let cancelled = done_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| panic!("wait {i} was not woken by the cancel"));
        assert!(cancelled, "wait {i} returned the cancellation error");
    }
    for handle in handles {
        handle.join().expect("waiter joins");
    }
}

// Verifies: gh #686 - a denied host never reaches `HttpTransport::start`, in
// either the blocking or the awaited form.
#[test]
fn a_denied_host_never_reaches_the_transport() {
    let fake = Fake::new(AddressPolicy::Pinned);
    let caps = engine(
        "denied-never-starts",
        net_grants(&["allowed.example"]),
        fake.clone(),
    );
    let err = caps
        .net_request("GET", "https://denied.example/", &[], None)
        .expect_err("denied host is refused");
    assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");
    assert_eq!(fake.starts().len(), 0, "blocking form never reached start");
    runtime().block_on(async {
        let err = caps
            .net_request_async(None, None, "GET", "https://denied.example/", &[], None)
            .await
            .expect_err("denied host is refused in the awaited form");
        assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");
    });
    assert_eq!(fake.starts().len(), 0, "awaited form never reached start");
}

// Verifies: gh #686 - the blocking and awaited forms give the same error and
// the same denial record for each decision branch.
#[test]
fn the_awaited_and_the_blocking_request_refuse_alike() {
    let cases = [
        ("https://other.example/", net_grants(&["allowed.example"])),
        ("http://allowed.example/", net_grants(&["allowed.example"])),
        (
            "https://allowed.example:8443/",
            net_grants(&["allowed.example"]),
        ),
        ("https://localhost/", net_grants(&["localhost"])),
        ("https://unlisted.example/", declared_only()),
        ("nonsense", declared_only()),
    ];
    for (index, (url, grants)) in cases.into_iter().enumerate() {
        let blocking_fake = Fake::new(AddressPolicy::Pinned);
        let blocking = engine(
            &format!("alike-block-{index}"),
            grants.clone(),
            blocking_fake,
        );
        let awaited_fake = Fake::new(AddressPolicy::Pinned);
        let awaited = engine(&format!("alike-await-{index}"), grants, awaited_fake);
        let blocking_err = blocking
            .net_request("GET", url, &[], None)
            .expect_err("refused")
            .to_string();
        let awaited_err = runtime()
            .block_on(awaited.net_request_async(None, None, "GET", url, &[], None))
            .expect_err("refused")
            .to_string();
        assert_eq!(awaited_err, blocking_err, "same error for {url}");
        assert_eq!(
            awaited.denials(),
            blocking.denials(),
            "same denial record for {url}"
        );
    }
}

// Verifies: gh #686 - the awaited form never opens a consent prompt.
#[test]
fn an_awaited_request_never_opens_a_prompt() {
    let fake = Fake::new(AddressPolicy::Pinned);
    let (prompt, asked) = Recording::always();
    let caps = engine_with(
        "await-no-ask",
        declared_only(),
        fake.clone(),
        Arc::new(Mutex::new(prompt)),
    );
    let err = runtime()
        .block_on(caps.net_request_async(
            None,
            None,
            "GET",
            "https://ungranted.example/",
            &[],
            None,
        ))
        .expect_err("ungranted host is refused");
    assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");
    assert!(
        asked
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .is_empty(),
        "no prompt opened"
    );
    assert_eq!(fake.starts().len(), 0);
}

// Verifies: gh #686 - an approved pattern admits one awaited request and not
// the next, with no prompt either time.
#[test]
fn an_approved_pattern_admits_one_awaited_request_and_not_the_next() {
    let fake = Fake::new(AddressPolicy::HostnameOnly);
    let (prompt, asked) = Recording::always();
    let caps = engine_with(
        "approved-once",
        declared_only(),
        fake.clone(),
        Arc::new(Mutex::new(prompt)),
    );
    let pattern = parse_net_pattern("approved.example").expect("pattern");
    runtime().block_on(async {
        let first = caps
            .net_request_async(
                None,
                Some(&pattern),
                "GET",
                "https://approved.example/",
                &[],
                None,
            )
            .await
            .expect("approved pattern admits this request");
        assert_eq!(caps.net_response_status(first).expect("status"), 200);
        caps.net_close_response(first).expect("close");
        let second = caps
            .net_request_async(None, None, "GET", "https://approved.example/", &[], None)
            .await
            .expect_err("the approval did not persist to the next request");
        assert!(
            matches!(second, CapabilityError::Permission(_)),
            "{second:?}"
        );
    });
    assert_eq!(fake.starts().len(), 1, "only the approved request went out");
    assert!(
        asked
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .is_empty(),
        "the awaited form never asks"
    );
}

// Verifies: gh #686 - a transport that cannot send is refused by preflight
// before anyone is asked, and the refusal is not recorded.
#[test]
fn a_transport_that_cannot_send_is_refused_before_anyone_is_asked() {
    let fake = Fake::new(AddressPolicy::Pinned).refuse_preflight("HTTP_PROXY names a SOCKS proxy");
    let (prompt, asked) = Recording::always();
    let caps = engine_with(
        "preflight-first",
        declared_only(),
        fake.clone(),
        Arc::new(Mutex::new(prompt)),
    );
    let err = caps
        .net_request_asking("GET", "https://anything.example/", &[], None)
        .expect_err("preflight refuses");
    assert!(matches!(err, CapabilityError::Invalid(_)), "{err:?}");
    assert!(err.to_string().contains("HTTP_PROXY"), "{err}");
    assert!(
        asked
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .is_empty(),
        "nobody was asked"
    );
    assert_eq!(caps.denial_count(), 0, "preflight refusal is not recorded");
    assert_eq!(fake.starts().len(), 0);
}

// Verifies: gh #686 - a body streams chunk by chunk to its end, and the
// transport receives the parsed URL and exact header bytes.
#[test]
fn a_body_streams_chunk_by_chunk_to_its_end() {
    let fake = Fake::new(AddressPolicy::Pinned).push_response(
        200,
        vec![
            Step::Data(b"first".to_vec()),
            Step::Data(b"second".to_vec()),
            Step::End,
        ],
    );
    let caps = engine("body-chunks", local_grants(&["127.0.0.1"]), fake.clone());
    let handle = caps
        .net_request(
            "POST",
            "http://127.0.0.1:8080/path?q=1",
            &[("X-One", "a"), ("X-One", "b"), ("X-Bytes", "\u{00e9}")],
            Some(b"payload"),
        )
        .expect("request");
    let seen = fake.starts().pop().expect("transport start seen");
    assert_eq!(seen.method, "POST");
    assert_eq!(seen.url, "http://127.0.0.1:8080/path?q=1");
    assert_eq!(seen.body, b"payload");
    assert_eq!(
        seen.headers
            .get_all("x-one")
            .iter()
            .map(|value| value.as_bytes())
            .collect::<Vec<_>>(),
        vec![b"a".as_slice(), b"b".as_slice()],
        "duplicate headers arrive exactly"
    );
    assert_eq!(
        seen.headers.get("x-bytes").map(|value| value.as_bytes()),
        Some("\u{00e9}".as_bytes()),
        "non-ASCII header bytes are exact"
    );
    assert!(
        seen.headers.get("user-agent").is_some(),
        "the gate's default user agent rides the request"
    );
    assert_eq!(
        caps.net_read_body(handle, 64).expect("first"),
        Some(b"first".to_vec())
    );
    assert_eq!(
        caps.net_read_body(handle, 64).expect("second"),
        Some(b"second".to_vec())
    );
    assert_eq!(caps.net_read_body(handle, 64).expect("end"), None);
    assert_eq!(caps.net_read_body(handle, 64).expect("still end"), None);
}

// Verifies: gh #686 - a stream failure after the head is kept for the next
// read instead of being lost or leaving the handle busy.
#[test]
fn a_failure_after_the_head_is_kept_for_the_next_read() {
    let fake = Fake::new(AddressPolicy::Pinned).push_response(
        200,
        vec![
            Step::Data(b"ok".to_vec()),
            Step::Error("broken pipe".to_string()),
        ],
    );
    let caps = engine("body-failure", local_grants(&["127.0.0.1"]), fake);
    let handle = caps
        .net_request("GET", "http://127.0.0.1:8080/", &[], None)
        .expect("head arrives");
    assert_eq!(
        caps.net_read_body(handle, 64).expect("first"),
        Some(b"ok".to_vec())
    );
    let first_err = caps
        .net_read_body(handle, 64)
        .expect_err("the stream breaks")
        .to_string();
    assert!(first_err.contains("broken pipe"), "{first_err}");
    let again = caps
        .net_read_body(handle, 64)
        .expect_err("the failure stays recorded")
        .to_string();
    assert_eq!(again, first_err);
}

// Verifies: gh #686 - dropping an awaited read leaves the body readable, and
// the next read continues with no lost bytes.
#[test]
fn a_dropped_awaited_read_leaves_the_body_readable() {
    let notify = Arc::new(tokio::sync::Notify::new());
    let fake = Fake::new(AddressPolicy::Pinned).push_response(
        200,
        vec![
            Step::Data(b"one".to_vec()),
            Step::Wait(notify.clone()),
            Step::Data(b"two".to_vec()),
            Step::End,
        ],
    );
    let caps = engine("dropped-read", local_grants(&["127.0.0.1"]), fake);
    runtime().block_on(async {
        let handle = caps
            .net_request_async(None, None, "GET", "http://127.0.0.1:8080/", &[], None)
            .await
            .expect("request");
        assert_eq!(
            caps.net_read_body_async(handle, 64).await.expect("first"),
            Some(b"one".to_vec())
        );
        {
            let mut read = Box::pin(caps.net_read_body_async(handle, 64));
            let timed_out = tokio::time::timeout(Duration::from_millis(50), &mut read).await;
            assert!(timed_out.is_err(), "the second chunk is still gated");
        }
        notify.notify_one();
        assert_eq!(
            caps.net_read_body_async(handle, 64)
                .await
                .expect("after the dropped read"),
            Some(b"two".to_vec())
        );
        assert_eq!(
            caps.net_read_body_async(handle, 64).await.expect("end"),
            None
        );
        caps.net_close_response(handle).expect("close");
    });
}

// Verifies: gh #686 - two awaited streams read concurrently without stalling
// each other: the second stream's data returns while the first waits.
#[test]
fn two_awaited_streams_read_concurrently_without_stalling() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let fake = Fake::new(AddressPolicy::Pinned)
        .push_response(
            200,
            vec![
                Step::Wait(gate.clone()),
                Step::Data(b"slow".to_vec()),
                Step::End,
            ],
        )
        .push_response(200, vec![Step::Data(b"fast".to_vec()), Step::End]);
    let caps = Arc::new(engine(
        "concurrent-streams",
        local_grants(&["127.0.0.1"]),
        fake,
    ));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let slow = caps
            .net_request_async(None, None, "GET", "http://127.0.0.1:8080/slow", &[], None)
            .await
            .expect("slow head");
        let fast = caps
            .net_request_async(None, None, "GET", "http://127.0.0.1:8080/fast", &[], None)
            .await
            .expect("fast head");
        let slow_caps = caps.clone();
        let slow_task = tokio::spawn(async move { slow_caps.net_read_body_async(slow, 64).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let fast_chunk =
            tokio::time::timeout(Duration::from_secs(2), caps.net_read_body_async(fast, 64))
                .await
                .expect("the fast stream does not wait for the slow one")
                .expect("fast read");
        assert_eq!(fast_chunk, Some(b"fast".to_vec()));
        gate.notify_one();
        let slow_chunk = tokio::time::timeout(Duration::from_secs(2), slow_task)
            .await
            .expect("the slow stream finishes once released")
            .expect("task joins")
            .expect("slow read");
        assert_eq!(slow_chunk, Some(b"slow".to_vec()));
    });
}

// Verifies: gh #686 - a hostname-only transport refuses local names, local
// address literals and numeric host labels from the spelling alone.
#[test]
fn a_hostname_only_transport_refuses_local_names_and_numeric_hosts() {
    let fake = Fake::new(AddressPolicy::HostnameOnly).push_response(200, vec![Step::End]);
    let caps = engine(
        "hostname-only-refusals",
        net_grants(&[
            "localhost",
            "printer.local",
            "0x7f.1",
            "0.0x",
            "127.1",
            "127.0.0.1",
            "public.example",
        ]),
        fake.clone(),
    );
    for (url, needle) in [
        ("https://localhost/", "names a local host"),
        ("https://printer.local/", "names a local host"),
        ("https://0x7f.1/", "is a number"),
        ("https://0.0x/", "is a number"),
        ("https://127.1/", "is a number"),
        ("https://127.0.0.1/", "is a local address"),
    ] {
        let err = caps
            .net_request("GET", url, &[], None)
            .expect_err("name-only check refuses");
        assert!(
            matches!(err, CapabilityError::Permission(_)),
            "{url}: {err:?}"
        );
        assert!(err.to_string().contains(needle), "{url}: {err}");
    }
    assert_eq!(fake.starts().len(), 0, "no refused host reached start");
    let handle = caps
        .net_request("GET", "https://public.example/", &[], None)
        .expect("a public name is allowed without a lookup");
    caps.net_close_response(handle).expect("close");
    assert_eq!(fake.starts().len(), 1);
}

// Verifies: gh #686 - a hostname-only transport never resolves a name; the
// public name reaches the fake with nothing to pin.
#[test]
fn a_hostname_only_transport_never_resolves_a_name() {
    let fake = Fake::new(AddressPolicy::HostnameOnly).push_response(200, vec![Step::End]);
    let caps = engine(
        "hostname-only-no-resolve",
        net_grants(&["example.invalid"]),
        fake.clone(),
    );
    let resolved = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let resolved_for_resolver = resolved.clone();
    caps.set_test_resolver(move |_host, _port| {
        resolved_for_resolver.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err("the resolver must not be called".to_string())
    });
    let handle = caps
        .net_request("GET", "https://example.invalid/", &[], None)
        .expect("name-only check allows a public name");
    caps.net_close_response(handle).expect("close");
    assert_eq!(
        resolved.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the name-only path never called the resolver"
    );
    let seen = fake.starts().pop().expect("start seen");
    assert!(
        seen.checked_addresses.is_empty(),
        "nothing was checked to pin"
    );
}

// Verifies: gh #686 - a net-local range grant cannot match a name without a
// lookup, and the refusal names the fix.
#[test]
fn a_local_range_grant_cannot_match_a_name_without_a_lookup() {
    let fake = Fake::new(AddressPolicy::HostnameOnly);
    let caps = engine(
        "local-range-no-lookup",
        local_grants(&["127.0.0.0/8"]),
        fake.clone(),
    );
    let err = caps
        .net_request("GET", "http://foo.example.test/", &[], None)
        .expect_err("a range needs a lookup");
    assert!(matches!(err, CapabilityError::Permission(_)), "{err:?}");
    let text = err.to_string();
    assert!(
        text.contains("this build cannot check which address `foo.example.test` has")
            && text.contains("grant the name itself under net-local"),
        "{text}"
    );
    assert_eq!(caps.denials()[0].capability, "net-local");
    assert_eq!(fake.starts().len(), 0);

    // A net-local *name* grant still works without any lookup.
    let fake = Fake::new(AddressPolicy::HostnameOnly).push_response(200, vec![Step::End]);
    let caps = engine(
        "local-name-no-lookup",
        local_grants(&["localhost"]),
        fake.clone(),
    );
    let handle = caps
        .net_request("GET", "http://localhost:8080/", &[], None)
        .expect("named local grant works");
    caps.net_close_response(handle).expect("close");
    assert_eq!(fake.starts().len(), 1);
}

// Verifies: gh #686 - a request with more header names than an `http::HeaderMap`
// can hold is an `Invalid` refusal, not a panic that aborts the session.
#[test]
fn too_many_headers_are_an_error_and_not_a_panic() {
    let fake = Fake::new(AddressPolicy::HostnameOnly);
    let caps = engine(
        "too-many-headers",
        net_grants(&["allowed.example"]),
        fake.clone(),
    );
    let owned: Vec<(String, String)> = (0..24_577)
        .map(|n| (format!("x-{n}"), "v".into()))
        .collect();
    let headers: Vec<(&str, &str)> = owned
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let err = caps
        .net_request("GET", "https://allowed.example/", &headers, None)
        .expect_err("refused");
    assert!(matches!(err, CapabilityError::Invalid(_)), "{err:?}");
    assert_eq!(fake.starts().len(), 0);
}
