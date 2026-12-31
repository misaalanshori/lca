//! The Embedding SDK's contract (SRDD: "creates a session, subscribes
//! to events, and sends input").

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::Arc;
use std::time::Duration;

use lca_protocol::{Record, Usage};
use lca_sdk::{Session, TurnEvent};
use lca_testkit::FakeProvider;

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(project_of(&dir)).expect("mkdir");
    dir
}

fn project_of(root: &std::path::Path) -> std::path::PathBuf {
    root.join("project")
}

fn fake() -> Arc<FakeProvider> {
    Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.text("hel").text("lo").usage(Usage {
                    input: 11,
                    output: 2,
                    ..Usage::default()
                })
            })
            .turn(|t| {
                t.text("again").usage(Usage {
                    input: 9,
                    output: 1,
                    ..Usage::default()
                })
            })
            .build(),
    )
}

// Verifies: FR-CORE-4 (partial content reaches the subscriber as it
// arrives - the embedding event stream: deltas before the turn's end,
// usage included, exactly the interface section's promise that a host
// subscribes to events).
#[tokio::test]
async fn a_host_creates_a_session_subscribes_and_sends_input() {
    let root = scratch("sdk-stream");
    let session = Session::create(project_of(&root), root.join("data"), fake(), "faux-1")
        .expect("session starts");
    let mut events = session.subscribe();

    session.send("first").await;

    let mut deltas = 0usize;
    let mut saw_usage = false;
    let mut ended = false;
    let mut order = Vec::new();
    for _ in 0..64 {
        match events.try_recv() {
            Ok(TurnEvent::TextDelta(_)) => {
                deltas += 1;
                order.push("delta");
            }
            Ok(TurnEvent::Usage(_)) => {
                saw_usage = true;
                order.push("usage");
            }
            Ok(TurnEvent::TurnEnded { .. }) => {
                ended = true;
                order.push("end");
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    assert!(deltas >= 2, "both scripted deltas streamed: {deltas}");
    assert!(saw_usage, "the turn's usage arrived");
    assert!(ended, "the turn's end arrived");
    let end = order.iter().position(|step| *step == "end").expect("end");
    assert!(
        order[..end].contains(&"delta"),
        "deltas arrived before the end, not batched after it: {order:?}"
    );
}

// Verifies: FR-SESS-1 (each input appends to the same on-disk log:
// the second turn's pair lands after the first, nothing rewritten -
// append-only at the embedding surface).
#[tokio::test]
async fn inputs_accumulate_in_one_append_only_log() {
    let root = scratch("sdk-log");
    let session = Session::create(project_of(&root), root.join("data"), fake(), "faux-1")
        .expect("session starts");

    session.send("first").await;
    session.send("second").await;

    let store = lca_session::SessionStore::new(root.join("data"));
    let stored = store
        .session(&project_of(&root), session.id())
        .expect("reattach");
    let records = store.read(&stored).expect("read").records;
    let shape: Vec<&str> = records
        .iter()
        .map(|record| match record {
            Record::SessionStart { .. } => "start",
            Record::User { .. } => "user",
            Record::Assistant { .. } => "assistant",
            other => other.type_tag(),
        })
        .collect();
    assert_eq!(
        shape,
        ["start", "user", "assistant", "user", "assistant"],
        "both turns appended in order"
    );
}

// ---------------------------------------------------------------------------
// Gh #309 / #310: session-scoped state must survive across turns.
// ---------------------------------------------------------------------------

/// A provider that runs the `shell` tool once, then answers. `env` prints the
/// child's environment without a shell expansion, so the analyzer does not
/// classify the command as sensitive (a `$VAR` trips that heuristic).
fn shell_env_provider() -> Arc<FakeProvider> {
    Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.tool_call("shell", r#"{"command":"env"}"#).usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .turn(|t| {
                t.text("done").usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .build(),
    )
}

/// Every tool result's content in the session's log.
fn tool_results(root: &std::path::Path, session: &Session) -> Vec<String> {
    let store = lca_session::SessionStore::new(root.join("data"));
    let stored = store
        .session(&project_of(root), session.id())
        .expect("reattach");
    store
        .read(&stored)
        .expect("read")
        .records
        .iter()
        .filter_map(|record| match record {
            Record::ToolResult { content, .. } => content.clone(),
            _ => None,
        })
        .collect()
}

// Verifies: gh #309 acceptance - `LCA_DATA_DIR` in a shell child is the
// `data_dir` passed to `Session::create`. `AgentConfig::default()` leaves
// `data_dir` empty, so before the fix a shell child saw `LCA_DATA_DIR=""`:
// every command that reads the agent's data home (session lookups, credential
// paths, the documented `LCA_*` row in `docs/configuration.md`) got nothing.
#[tokio::test]
async fn a_shell_child_sees_the_configured_data_dir() {
    let root = scratch("sdk-datadir");
    let data = root.join("data");
    // Deny-by-default is load-bearing (NFR-13), so the shell call needs an
    // explicit approval here - the row is about the environment the child
    // sees, not about the permission path.
    let session = Session::create(
        project_of(&root),
        data.clone(),
        shell_env_provider(),
        "faux-1",
    )
    .expect("session starts")
    .with_permission_prompt(|_| lca_permissions::Decision::Always);
    session.send("run it").await;

    let results = tool_results(&root, &session);
    let expected = format!("LCA_DATA_DIR={}", data.display());
    assert!(
        results.iter().any(|content| content.contains(&expected)),
        "the shell child's LCA_DATA_DIR is the session's data dir ({expected}); got: {results:?}"
    );
    assert!(
        !results
            .iter()
            .any(|content| content.contains("LCA_DATA_DIR=\n")),
        "and it is not empty: {results:?}"
    );
}

// Verifies: gh #310 acceptance - the `ReadTracker` survives a turn boundary, so
// `edit_requires_read` means what it says across a conversation. Before the fix
// `ToolExecutor` was rebuilt per `send`, so a file read on turn 1 looked unread
// on turn 2 and the edit was refused with "read it first".
#[tokio::test]
async fn a_read_on_one_turn_permits_an_edit_on_the_next() {
    let root = scratch("sdk-readtracker");
    let file = project_of(&root).join("note.txt");
    std::fs::write(&file, "one\n").expect("seed");

    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.tool_call("read", r#"{"path":"note.txt"}"#).usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .turn(|t| {
                t.tool_call(
                    "edit",
                    r#"{"path":"note.txt","edits":[{"oldText":"one","newText":"two"}]}"#,
                )
                .usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .turn(|t| {
                t.text("done").usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .build(),
    );
    let session = Session::create(project_of(&root), root.join("data"), provider, "faux-1")
        .expect("session starts")
        .with_agent_config(|config| config.edit_requires_read = true)
        .with_permission_prompt(|_| lca_permissions::Decision::Always);

    session.send("read it").await;
    session.send("edit it").await;

    let text = std::fs::read_to_string(&file).expect("read the file back");
    assert_eq!(
        text, "two\n",
        "the edit applied, so the read tracker persisted across turns"
    );
}

// Verifies: gh #309 acceptance - `Session::resume` reopens an existing session
// by id and appends to its log. Before the fix `create` was the only
// constructor and it always started a new session, though `id()` documents
// itself as "resume tools take it".
#[tokio::test]
async fn resume_reopens_a_session_and_appends() {
    let root = scratch("sdk-resume");
    let data = root.join("data");
    let first =
        Session::create(project_of(&root), data.clone(), fake(), "faux-1").expect("session starts");
    let id = first.id().to_string();
    first.send("first").await;
    drop(first);

    let resumed =
        Session::resume(project_of(&root), data.clone(), &id, fake(), "faux-1").expect("resume");
    assert_eq!(resumed.id(), id, "the same session");
    resumed.send("second").await;

    let store = lca_session::SessionStore::new(data);
    let stored = store.session(&project_of(&root), &id).expect("reattach");
    let records = store.read(&stored).expect("read").records;
    let users: Vec<&str> = records
        .iter()
        .filter_map(|record| match record {
            Record::User { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        users,
        ["first", "second"],
        "both turns are in the one log, in order"
    );
}

// Verifies: gh #309 acceptance - `resume` refuses an unknown id rather than
// silently starting a fresh session under that name.
#[tokio::test]
async fn resume_refuses_an_unknown_id() {
    let root = scratch("sdk-resume-missing");
    let err = Session::resume(
        project_of(&root),
        root.join("data"),
        "no-such-session",
        fake(),
        "faux-1",
    )
    .expect_err("an unknown id is refused");
    assert!(
        err.to_string().contains("session"),
        "the failure names what went wrong: {err}"
    );
}

// Verifies: gh #310 acceptance - `with_extensions` reaches the agent's config.
// A per-turn `AgentConfig::default()` dropped it, so an embedded extension
// could attach and never run.
#[tokio::test]
async fn with_extensions_reaches_the_agent_config() {
    let root = scratch("sdk-extensions");
    let registry = Arc::new(lca_core::ExtensionRegistry::default());
    let session = Session::create(project_of(&root), root.join("data"), fake(), "faux-1")
        .expect("session starts")
        .with_extensions(registry.clone());
    let attached = session.shares_extensions(&registry);
    assert!(attached, "the attached registry is the config's registry");
    // And a turn still runs cleanly with it attached.
    let outcome = session.send("hello").await;
    assert_eq!(outcome.stop_reason, lca_protocol::StopReason::Stop);
}

// Verifies: gh #309 acceptance - `Session::cancel` stops the turn that is
// running. Before the fix the `CancelFlag` was a local of `send`, so an
// embedder could watch a turn start and had no way to stop it; the only
// alternative was dropping the session.
//
// The turn future is not `Send` (the tool executor holds non-`Send` state),
// so this drives both sides on one task with `join!`: a timer cancels while
// `send` is parked. That is the same race the issue describes, expressed in
// the shape the SDK can actually offer today.
#[tokio::test]
async fn cancel_stops_an_in_flight_turn() {
    let root = scratch("sdk-cancel");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.pause(1_500).text("never arrives").usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .build(),
    );
    let session = Session::create(project_of(&root), root.join("data"), provider, "faux-1")
        .expect("session starts");
    let canceller = async {
        tokio::time::sleep(Duration::from_millis(120)).await;
        session.cancel();
    };
    let (outcome, ()) = tokio::join!(session.send("long turn"), canceller);
    assert_eq!(
        outcome.stop_reason,
        lca_protocol::StopReason::Cancelled,
        "the turn reports cancellation: {outcome:?}"
    );
}

// Verifies: gh #309 acceptance - `send_with_cancel` lets the caller own the
// flag. Same behavior, the other API: a host that keeps its own `CancelFlag`
// (to share one stop button across sessions) cancels through it.
#[tokio::test]
async fn send_with_cancel_uses_the_callers_flag() {
    let root = scratch("sdk-send-with-cancel");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.pause(1_500).text("never arrives").usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .build(),
    );
    let session = Session::create(project_of(&root), root.join("data"), provider, "faux-1")
        .expect("session starts");
    let flag = lca_tools::CancelFlag::new();
    let canceller = {
        let flag = flag.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            flag.cancel();
        }
    };
    let (outcome, ()) = tokio::join!(session.send_with_cancel("long turn", &flag), canceller);
    assert_eq!(
        outcome.stop_reason,
        lca_protocol::StopReason::Cancelled,
        "the caller's flag stopped the turn: {outcome:?}"
    );
    // And the session's own flag is untouched: `send` re-arms it per turn, so
    // an external cancel never leaks into the next `send`.
    let next = session.send("a fresh turn").await;
    assert_ne!(
        next.stop_reason,
        lca_protocol::StopReason::Cancelled,
        "the next turn is not pre-cancelled: {next:?}"
    );
}

// Verifies: gh #309 + gh #622 - **the idle-cancel rule, restated.** A cancel with
// no turn inside the gate is *staged*, not discarded: the next `send` starts
// already cancelled and ends at its first check, without reaching the provider.
//
// This row used to assert the opposite ("an idle cancel does not stick"). The
// behaviour changed on purpose (gh #622): a host that cancels a `send` it just
// started on its own runtime was losing the cancel, because `send` installed a
// fresh flag on entry. Staging is the only answer that survives that window, and
// the cost is named: a `cancel()` with nothing running applies to the next turn,
// so a host that wants to cancel nothing should not call it.
#[tokio::test]
async fn an_idle_cancel_stages_onto_the_next_turn() {
    let root = scratch("sdk-cancel-idle");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| t.text("never arrives").usage(Usage::default()))
            .build(),
    );
    let session = Session::create(
        project_of(&root),
        root.join("data"),
        provider.clone(),
        "faux-1",
    )
    .expect("session starts");
    session.cancel();
    let outcome = session.send("hello").await;
    assert_eq!(
        outcome.stop_reason,
        lca_protocol::StopReason::Cancelled,
        "the staged cancel names the next turn: {outcome:?}"
    );
    assert_eq!(
        provider.call_count(),
        0,
        "and the turn ended before the provider was called - nothing ran"
    );

    // The stage is spent: the turn after it is ordinary.
    let next = session.send("a fresh turn").await;
    assert_ne!(
        next.stop_reason,
        lca_protocol::StopReason::Cancelled,
        "one staged cancel, one turn: {next:?}"
    );
}

// Verifies: gh #622 - **the cancel reaches a turn already inside a tool call.**
// The flag is threaded into every tool, so a `shell` that is still running is
// stopped when the session is cancelled, and the turn ends without waiting for it.
#[tokio::test]
async fn cancel_reaches_a_turn_inside_a_tool_call() {
    let root = scratch("sdk-cancel-in-tool");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.tool_call("shell", r#"{"command":"sleep 5"}"#)
                    .usage(Usage::default())
            })
            .build(),
    );
    let session = Session::create(project_of(&root), root.join("data"), provider, "faux-1")
        .expect("session starts")
        .with_permission_prompt(|_| lca_permissions::Decision::Always);
    let started = std::time::Instant::now();
    let canceller = async {
        // Long enough for the shell to be spawned, short enough that the `sleep 5`
        // is still running when the cancel lands.
        tokio::time::sleep(Duration::from_millis(400)).await;
        session.cancel();
    };
    let (outcome, ()) = tokio::join!(session.send("run it"), canceller);
    assert_eq!(
        outcome.stop_reason,
        lca_protocol::StopReason::Cancelled,
        "the turn reports cancellation: {outcome:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the cancel stopped the tool, it did not wait the sleep out: {:?}",
        started.elapsed()
    );
}

// Verifies: gh #622 - **`send_with_cancel`'s flag is the one `cancel()` reaches.**
// The shipped `run` cloned the caller's flag into the turn but never stored it, so
// `session.cancel()` cancelled a dead flag and the turn ran on unstoppable.
#[tokio::test]
async fn cancel_reaches_a_turn_started_with_the_callers_flag() {
    let root = scratch("sdk-cancel-external");
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.pause(1_500).text("never arrives").usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .build(),
    );
    let session = Session::create(project_of(&root), root.join("data"), provider, "faux-1")
        .expect("session starts");
    let flag = lca_tools::CancelFlag::new();
    let canceller = async {
        tokio::time::sleep(Duration::from_millis(120)).await;
        // The **session's** cancel, not the caller's own flag.
        session.cancel();
    };
    let (outcome, ()) = tokio::join!(session.send_with_cancel("long turn", &flag), canceller);
    assert_eq!(
        outcome.stop_reason,
        lca_protocol::StopReason::Cancelled,
        "the session's cancel reached the caller-owned turn: {outcome:?}"
    );
}

// Verifies: gh #563 - `cancel()` stops the turn that is *running*, never the
// queued one, even when a second `send` is already parked on the turn gate.
//
// The defect: `send` re-armed the session flag **before** `run` acquired the
// gate, so a second `send` polled while a turn was in flight replaced the
// running turn's flag. `cancel()` then cancelled the queued call's flag: the
// running turn could not be stopped through `Session::cancel` at all, and the
// queued one failed immediately as pre-cancelled once the gate freed. The
// doc on `cancel` promises the opposite.
//
// Determinism, because this is a race and a row that cannot fail is worse than
// none: the turn future is `!Send` (the tool executor holds non-`Send` state)
// so `tokio::spawn` cannot be used, and the row drives all three participants
// on one task in a single `join!`. `join!` polls every branch in order before
// any timer can fire, so `second`'s first poll - the poll that re-arms the flag
// on the defect side - has certainly happened by the time the timer cancels.
// No scheduler luck involved.
#[tokio::test]
async fn a_queued_send_does_not_steal_the_running_turns_cancel_flag() {
    let root = scratch("sdk-queued-cancel");
    let provider = Arc::new(
        FakeProvider::builder()
            // The running turn: long enough that the cancel lands inside it.
            .turn(|t| {
                t.pause(1_500).text("first answer").usage(Usage {
                    input: 5,
                    output: 2,
                    ..Usage::default()
                })
            })
            // The queued turn: no pause, so its own outcome is unambiguous.
            .turn(|t| {
                t.text("second answer").usage(Usage {
                    input: 4,
                    output: 2,
                    ..Usage::default()
                })
            })
            .build(),
    );
    let session = Session::create(project_of(&root), root.join("data"), provider, "faux-1")
        .expect("session starts");

    let first = session.send("first");
    // Polled from the first tick, so its flag re-arm (the defect) happens
    // before the cancel below.
    let second = session.send("second");
    let canceller = async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        session.cancel();
    };
    let (first_outcome, second_outcome, ()) = tokio::join!(first, second, canceller);

    assert_eq!(
        first_outcome.stop_reason,
        lca_protocol::StopReason::Cancelled,
        "the cancel stops the turn that is running: {first_outcome:?}"
    );
    assert_ne!(
        second_outcome.stop_reason,
        lca_protocol::StopReason::Cancelled,
        "the queued turn is not pre-cancelled by someone else's cancel: {second_outcome:?}"
    );
    assert_eq!(
        second_outcome.status,
        lca_core::TurnStatus::Ok,
        "the queued turn runs to completion once the gate frees: {second_outcome:?}"
    );
}

// Verifies: gh #628 - two SDK sessions in one process do **not** share a
// freshness record: each session's executor owns one, and `Session::freshness`
// is the handle an embedder hands its extension host.
#[tokio::test]
async fn two_sessions_have_their_own_freshness_records() {
    let root = scratch("sdk-freshness");
    let one = Session::create(project_of(&root), root.join("data-a"), fake(), "faux-1").unwrap();
    let two = Session::create(project_of(&root), root.join("data-b"), fake(), "faux-1").unwrap();
    let first = one.freshness().await;
    let second = two.freshness().await;
    assert!(
        !std::sync::Arc::ptr_eq(&first, &second),
        "each session's tracker is its own"
    );
    // And an observation in one is invisible in the other.
    let path = project_of(&root).join("a.txt");
    std::fs::write(&path, "alpha\n").unwrap();
    first.observe(&path, b"alpha\n");
    assert!(first.is_fresh(&path, b"alpha\n"));
    assert!(
        !second.is_fresh(&path, b"alpha\n"),
        "the other session has read nothing"
    );
}

// Verifies: gh #716 - the session uses the host's grant store, so session trust
// in it lets a workspace write through without asking.
#[tokio::test]
async fn a_session_uses_the_store_the_host_passed() {
    let root = scratch("sdk-host-grants");
    let project = project_of(&root);
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.tool_call(
                    "write",
                    r#"{"path":"note.txt","content":"from the host store"}"#,
                )
                .usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .turn(|t| {
                t.text("done").usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .build(),
    );
    let mut store =
        lca_permissions::GrantStore::open(&root.join("data/host-grants.json")).expect("host store");
    store.trust_for_session(&project);
    let grants = Arc::new(std::sync::Mutex::new(store));
    let session = Session::create(project.clone(), root.join("data"), provider, "faux-1")
        .expect("session starts")
        .with_grants(grants);
    session.send("write it").await;
    let written = std::fs::read_to_string(project.join("note.txt")).unwrap_or_default();
    assert_eq!(
        written, "from the host store",
        "the turn asked the host's own store for the workspace trust"
    );
}

// Gh #688: `Session::cancel` used to run the turn's cancellation listeners
// while holding the state mutex. A listener that called back into the session
// deadlocked natively and panicked on wasm's recursive std lock. The row runs
// on a helper thread with a five-second limit because the old code would hang.
struct ReentrantCancel {
    session: std::sync::Mutex<Option<std::sync::Weak<Session>>>,
}

impl lca_ext_abi::ExtensionDispatch for ReentrantCancel {
    fn name(&self) -> &str {
        "reentrant-cancel"
    }
    fn delivery(&self) -> lca_ext_abi::DeliveryMode {
        lca_ext_abi::DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<lca_ext_abi::World> {
        vec![lca_ext_abi::World::Hooks]
    }
    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, lca_protocol::DispatchError> {
        Ok(Vec::new())
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a lca_protocol::ToolCall,
    ) -> lca_ext_abi::DispatchFuture<
        'a,
        Result<lca_protocol::ToolResult, lca_protocol::DispatchError>,
    > {
        Box::pin(std::future::ready(Err(
            lca_protocol::DispatchError::MissingWorld {
                extension: "reentrant-cancel".to_string(),
                world: "tool",
            },
        )))
    }
    fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, lca_protocol::DispatchError> {
        Ok(Vec::new())
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<lca_protocol::CommandEffect>, lca_protocol::DispatchError> {
        Ok(Vec::new())
    }
    fn interrupt(&self) {
        if let Some(session) = self
            .session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
        {
            session.cancel();
        }
    }
}

// Verifies: gh #688 - a cancellation listener may call `Session::cancel`
// again without deadlocking (native) or panicking (wasm).
#[test]
fn a_cancel_listener_may_cancel_the_session_again() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime.block_on(async {
            let root = scratch("sdk-reentrant-cancel");
            let provider = Arc::new(
                FakeProvider::builder()
                    .turn(|t| {
                        t.pause(500).text("never").usage(Usage {
                            input: 5,
                            output: 1,
                            ..Usage::default()
                        })
                    })
                    .build(),
            );
            let extension = Arc::new(ReentrantCancel {
                session: std::sync::Mutex::new(None),
            });
            let mut registry = lca_core::ExtensionRegistry::new();
            registry.register(extension.clone());
            let session = Arc::new(
                Session::create(project_of(&root), root.join("data"), provider, "faux-1")
                    .expect("session starts")
                    .with_extensions(Arc::new(registry)),
            );
            *extension
                .session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::downgrade(&session));
            let canceller = {
                let session = session.clone();
                async move {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    session.cancel();
                }
            };
            let (outcome, ()) = tokio::join!(session.send("hi"), canceller);
            outcome
        });
        let _ = tx.send(outcome.stop_reason);
    });
    let reason = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("cancel must not deadlock on the state lock");
    assert_eq!(reason, lca_protocol::StopReason::Cancelled);
}

// Verifies: gh #688 - a PowerShell backend's analyzer reading reaches the
// final grant store whichever order `with_grants` and `with_tool_ops` run in,
// so the curly-quote command is asked about exactly once (denied).
async fn powershell_reading_reaches_the_final_store(name: &str, ops_first: bool) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = scratch(name);
    let project = project_of(&root);
    let provider = Arc::new(
        FakeProvider::builder()
            .turn(|t| {
                t.tool_call(
                    "shell",
                    r#"{"command":"echo \"a“; Remove-Item -Recurse sub; echo ”b\""}"#,
                )
                .usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .turn(|t| {
                t.text("done").usage(Usage {
                    input: 5,
                    output: 1,
                    ..Usage::default()
                })
            })
            .build(),
    );
    let mut store =
        lca_permissions::GrantStore::open(&root.join("data/host-grants.json")).expect("store");
    store.trust_for_session(&project);
    let grants = Arc::new(std::sync::Mutex::new(store));
    let ops: Arc<dyn lca_tools::ToolOps> = Arc::new(lca_tools::NativeOps::new(lca_tools::Shell {
        program: "sh".to_string(),
        kind: lca_tools::ShellKind::Pwsh,
        explicit: true,
        transport: lca_tools::Transport::Argv,
        command_prefix: None,
    }));
    let session = Session::create(project.clone(), root.join("data"), provider, "faux-1")
        .expect("session starts");
    let session = if ops_first {
        session.with_tool_ops(ops).with_grants(grants)
    } else {
        session.with_grants(grants).with_tool_ops(ops)
    };
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = asked.clone();
    let session = session.with_permission_prompt(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        lca_permissions::Decision::Denied
    });
    session.send("run it").await;
    assert_eq!(
        asked.load(Ordering::SeqCst),
        1,
        "the PowerShell reading asks once about the curly-quote command"
    );
}

#[tokio::test]
async fn a_powershell_reading_reaches_the_store_with_grants_then_ops() {
    powershell_reading_reaches_the_final_store("sdk-pwsh-reading-1", false).await;
}

#[tokio::test]
async fn a_powershell_reading_reaches_the_store_with_ops_then_grants() {
    powershell_reading_reaches_the_final_store("sdk-pwsh-reading-2", true).await;
}
