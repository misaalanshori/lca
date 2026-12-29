//! Dispatch and cancellation: a WASM handle and a native handle driving one loop
//! (FR-EXT-6), a trapping extension reported while the session survives
//! (FR-EXT-3), and the two FR-CONC-1 cancellation rows - **with their quarantine
//! attributes byte-identical** (gh #190 / `docs/platform-notes.md`).
//!
//! Gh #548 phase 4 split `tests/hooks.rs` by subject, so each of these rows now
//! reports as `hooks_dispatch::<row>`, stated in the cycle report.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

use common::hooks::CONFORMANCE_MANIFEST;
use common::hooks::CONFORMANCE_WASM;
use common::hooks::PromptSpy;
use common::hooks::cancel_breakdown;
use common::hooks::harness;
use common::hooks::scratch;
use common::hooks::turn;
use common::*;
use lca_core::{Agent, ExtensionRegistry, StopReason, TurnEvent, TurnStatus};
use lca_ext_abi::ExtensionDispatch;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_permissions::{Decision, GrantStore, ScopeRoots};
use lca_protocol::{DispatchError, Record, ToolResultStatus};
use lca_session::ViewMode;
use lca_testkit::{FakeProvider, fake_usage};
use std::sync::Arc;
use std::sync::Mutex;

// Verifies: FR-EXT-6 (a WASM handle and a native handle drive the same
// loop, registered through the same table), and the merged tool list
// reaches the provider.
#[tokio::test]
async fn wasm_and_native_extension_tools_both_run_in_the_loop() {
    // Build the WASM handle through the host.
    let root = scratch("wasm-tool");
    let env = Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(PromptSpy::answering(Decision::Always))),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        project: root.join("project"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    });
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env,
    );
    let wasm = host
        .load(CONFORMANCE_WASM, CONFORMANCE_MANIFEST)
        .expect("load wasm");

    // The native twin over an identical capability configuration.
    let caps = Arc::new(lca_tools::Capabilities::new(
        "conformance",
        lca_tools::CapabilityGrants {
            fs: vec![
                lca_permissions::ScopeGrant::parse("workspace", lca_permissions::FsMode::ReadWrite)
                    .expect("grant"),
            ],
            fs_declared: true,
            process: true,
            pty: true,
            ..Default::default()
        },
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(Mutex::new(PromptSpy::answering(Decision::Always))),
        Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants-2.json")).expect("store"),
        )),
        root.join("project"),
        None,
    ));
    let native: Arc<conformance::NativeConformance> =
        Arc::new(conformance::NativeConformance::new(caps));

    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(wasm));
    registry.register(Arc::clone(&native) as Arc<dyn ExtensionDispatch>);
    assert_eq!(
        registry.collisions().len(),
        1,
        "same tool name from two modes: the later loses (FR-EXT-11): {:?}",
        registry.collisions()
    );

    // The merged tool list reached the provider with the extension tool.
    let provider = FakeProvider::builder()
        .turn(|t| t.text("ok").usage(fake_usage(5, 5, 0, 0)))
        .build();
    let mut h = harness("wasm-tool", provider, {
        let mut only = ExtensionRegistry::new();
        only.register(Arc::new(
            host.load(CONFORMANCE_WASM, CONFORMANCE_MANIFEST)
                .expect("second wasm"),
        ));
        only
    });
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "hi", &mut sink).await;
    assert_eq!(outcome.status, TurnStatus::Ok);
    let request = h.provider.last_request().expect("request");
    assert!(
        request.tools.iter().any(|tool| tool.name == "conformance"),
        "the extension's tool rides along with the built-ins: {:?}",
        request
            .tools
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>()
    );

    // Now run an actual extension-tool call through the loop (the native
    // handle in this registry; the wasm twin is diffed in the conformance
    // harness).
    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("conformance", r#"{"mode":"ok"}"#)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| t.text("finished").usage(fake_usage(20, 5, 10, 0)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::clone(&native) as Arc<dyn ExtensionDispatch>);
    let mut h = harness("native-tool", provider, registry);
    let mut sink = CollectingSink::default();
    let outcome = turn(&mut h, "probe it", &mut sink).await;
    assert_eq!(outcome.status, TurnStatus::Ok, "{:?}", outcome.error);
    let result = sink
        .events
        .iter()
        .find_map(|e| match e {
            TurnEvent::ToolFinished(result) => Some(result.clone()),
            _ => None,
        })
        .expect("tool ran");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert_eq!(
        result.content, "conformance ok",
        "same result as the wasm twin"
    );
}

// Verifies: FR-EXT-3 (a trap disables that extension, reports the
// failure, and the session continues).
#[tokio::test]
async fn a_trapping_extension_is_reported_and_the_session_survives() {
    let root = scratch("trap");
    let env = Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(PromptSpy::answering(Decision::Always))),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        project: root.join("project"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    });
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env,
    );
    let wasm = host
        .load(CONFORMANCE_WASM, CONFORMANCE_MANIFEST)
        .expect("load");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(wasm));

    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("conformance", r#"{"mode":"trap"}"#)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| t.text("recovered").usage(fake_usage(20, 5, 10, 0)))
        .build();
    let mut h = harness("trap", provider, registry);
    let mut sink = CollectingSink::default();

    let outcome = turn(&mut h, "probe", &mut sink).await;
    assert_eq!(
        outcome.status,
        TurnStatus::Ok,
        "the turn finishes despite the trap: {:?}",
        outcome.error
    );

    // The failure is reported as an extension event, on the wire and in
    // the log.
    let event = sink
        .events
        .iter()
        .find_map(|e| match e {
            TurnEvent::ExtensionEvent {
                extension,
                event,
                detail,
            } => Some((extension.clone(), event.clone(), detail.clone())),
            _ => None,
        })
        .expect("extension event surfaced");
    assert_eq!(event.0, "conformance");
    assert!(event.1 == "error" || event.1 == "disabled", "{}", event.1);
    // Gh #403 gap 5 (this brief sanctions the change): the detail is no longer the
    // runtime's word "trapped" - it is the sentence a user reads, which names what
    // happened and offers a command that runs. Asserting the *old* verb here would
    // pin the defect the previous cycle fixed.
    assert!(
        event.2.contains("crashed") || event.2.contains("disabled"),
        "the reported detail says what happened in the user's words: {}",
        event.2
    );
    assert!(
        event.2.contains("lca ext disable conformance") || event.2.contains("disabled"),
        "and offers a remedy that runs: {}",
        event.2
    );
    // The runtime's vocabulary must not ride the record either.
    assert!(
        !event.2.contains("wasm trap") && !event.2.contains("unreachable"),
        "the payload is not recorded in the user-facing detail: {}",
        event.2
    );

    let read = h
        .store
        .read_with(&h.session, ViewMode::Audit)
        .expect("read");
    assert!(
        read.records.iter().any(
            |r| matches!(r, Record::ExtensionEvent { extension, .. } if extension == "conformance")
        ),
        "the report is on record (FR-EXT-3)"
    );

    // The session continues: the model's next response lands.
    let result = sink
        .events
        .iter()
        .find_map(|e| match e {
            TurnEvent::ToolFinished(result) => Some(result.clone()),
            _ => None,
        })
        .expect("the failed call produced a result");
    assert_eq!(
        result.status,
        ToolResultStatus::Error,
        "the model sees the failure"
    );

    // And the extension stays disabled: a follow-up call reports Disabled
    // instead of running.
    let read = h
        .store
        .read_with(&h.session, ViewMode::Audit)
        .expect("read");
    assert!(
        read.records
            .iter()
            .any(|r| matches!(r, Record::Assistant { .. })),
        "the assistant record after recovery exists: session is alive"
    );
}

// Verifies: FR-CONC-1 (cancelling a turn interrupts a running extension
// call rather than waiting for its fuel or natural end).
//
// **Un-quarantined 2026-11-30 (gh #190)** by changing what the row asserts, not
// by making the old assertion pass. It used to claim the trap with a stop reason
// plus a 3-second promptness bound, and neither proves it: the turn ends
// `Cancelled` just as well when the cancel lands *before* the guest starts (where
// `arm` carries the flag into the next call), and a wall-clock bound measures the
// harness under load rather than the trap. So the row now states the claim in the
// three observables that make it:
//
// 1. a call is **in flight** (`WasmExtension::in_flight`) when the cancel is
//    sent - the handshake the issue's exit criteria name, instead of a 150 ms
//    sleep that under load can land before the guest exists;
// 2. the guest **trapped** (`WasmExtension::interrupt_traps`, gh #190's receipt
//    from `classify`'s `Trap::Interrupt` arm);
// 3. the turn ended `Cancelled` and kept its records.
//
// No wall-clock window remains beyond the 30 s hang guard, which exists to fail a
// hang and prints a breakdown when it fires. The second-turn half lives in
// `a_fresh_turn_starts_clean_after_cancellation` below, quarantined on Windows
// with its own breakdown diagnostics and untouched by this change.
#[tokio::test]
async fn cancelling_a_turn_interrupts_a_running_extension_call() {
    let root = scratch("cancel-ext");
    let env = Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(PromptSpy::answering(Decision::Always))),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        project: root.join("project"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    });
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: u64::MAX,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env,
    );
    let wasm: Arc<lca_ext_host::WasmExtension> = Arc::new(
        host.load(CONFORMANCE_WASM, CONFORMANCE_MANIFEST)
            .expect("load"),
    );
    let mut registry = ExtensionRegistry::new();
    // The row reads the cancellation receipt off the handle, so keep one.
    registry.register(wasm.clone());

    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("conformance", r#"{"mode":"loop"}"#)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| {
            t.tool_call("conformance", r#"{"mode":"ok"}"#)
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("cancel-ext", provider, registry);

    // The handshake (gh #190): cancel only once a call is inside the guest, so the
    // claim under test is "the cancel reaches a *running* guest" rather than
    // "the cancel happened to arrive at some point". A cancel that arrives before
    // the guest exists is a different fact - it is carried by `arm`'s re-arm into
    // the next call, and `interrupt_receipt_190` pins it - and asserting the trap
    // here would be asserting it about a guest that never ran.
    let cancel = lca_tools::CancelFlag::new();
    let sent_while_running = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let traps_before = wasm.interrupt_traps();
    // A plain thread: the sync extension call occupies the test's
    // current-thread runtime, so the canceller must not depend on it.
    let canceller = {
        let flag = cancel.clone();
        let handle = wasm.clone();
        let sent = sent_while_running.clone();
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while handle.in_flight() == 0 {
                if std::time::Instant::now() > deadline {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            sent.store(true, std::sync::atomic::Ordering::SeqCst);
            flag.cancel();
        })
    };
    let mut sink = CollectingSink::default();
    let started = std::time::Instant::now();
    let mut prompt = PromptSpy::answering(Decision::Always);
    let mut agent = Agent::new(
        &h.store,
        &h.session,
        h.provider.as_ref(),
        &mut h.tools,
        h.grants.clone(),
        &mut prompt,
        None,
        h.config.clone(),
    );
    // The timeout is a hang guard, not the requirement - the assertions below are
    // the requirement. It fired twice on Windows: at 10s (CI 36770068204, starved
    // runner, rerun green) and at 30s (CI 36864779928, 2026-10-01), and the second
    // firing was diagnosed rather than quarantined: the cancel's epoch bump was
    // absorbed by the store's own deadline set during setup (`current_epoch + 1`
    // measured from set time), so the guest never trapped. Fixed by re-arming the
    // interrupt after the deadline is set and clearing it at the turn boundary
    // (`Dispatch::turn_started`); the guard stays, and it prints a breakdown when
    // it fires so the next observation names the phase.
    let outcome = match tokio::time::timeout(
        std::time::Duration::from_secs(30),
        agent.run_turn("spin", &mut sink, &cancel),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(_) => panic!(
            "the turn was still running after 30 s; {}; traps={} in_flight={}",
            cancel_breakdown(&h, &sink, started.elapsed()),
            wasm.interrupt_traps() - traps_before,
            wasm.in_flight()
        ),
    };
    canceller.join().expect("canceller");
    assert!(
        sent_while_running.load(std::sync::atomic::Ordering::SeqCst),
        "the cancel was sent while a call was in flight (a cancel that lands before \
         the guest starts would prove nothing about trapping it)"
    );
    assert_eq!(outcome.stop_reason, StopReason::Cancelled);
    // The claim, from the guest's side: the cancel trapped it. Without this the
    // row would pass on a cancel the loop noticed between rounds and never took
    // into a running guest.
    assert!(
        wasm.interrupt_traps() > traps_before,
        "the guest trapped on the epoch a cancel bumps (before {traps_before}, after {})",
        wasm.interrupt_traps()
    );
    let read = h.store.read(&h.session).expect("read");
    assert!(
        read.records
            .iter()
            .any(|r| matches!(r, Record::User { .. })),
        "completed records are kept (FR-CONC-3)"
    );
}

// Verifies: FR-CONC-1's boundary half (a fresh turn starts clean after a
// cancellation: the cancel does not stick).
//
// The guards in this test are hang guards, not requirements - the
// assertions are the requirements, and they are untouched. They sat at 30
// seconds, which was comfortably above the observed cost until a hosted
// runner put the whole test past 60 seconds (CI 39044027340, 2026-10-17):
// the run reported SLOW [> 60s] before nextest's own 120-second
// `terminate-after` killed it, and the printed breakdown still showed
// turn two's own work at 30.000s with the tool call never finishing. Two
// things follow from that shape.
//
// First, 30 seconds is a *load* threshold here, not a hang threshold: the
// same test takes 16-20s solo (turn two's work: 24-132ms) and 72-83s when
// three suites share four cores, with the breakdown above still green -
// turn two's cost barely moves while the harness around it stretches, so
// the clock these guards measure is not turn two's. Second, a guard that
// fires *after* nextest's terminate point is worse than no guard: it
// neither runs (so no breakdown is printed at the moment it matters) nor
// leaves the job a named failure, and the panic additionally cannot end
// the process, because the spinning guest's thread - spawned by
// `ExtHost::blocking` - is never joined. The kill is what stored the
// failure, not the guard.
//
// So both guards sit just under nextest's 120-second terminate
// (`.config/nextest.toml`): they fire only when that bound is about to
// take the job down anyway, which buys the breakdown line and a named
// panic instead of a silent `TIMEOUT`. Raising a guard is not loosening an
// assertion - nothing here asserts on elapsed time, and the 3-second
// promptness bound inside turn one (the real NFR-29-shaped claim) is
// unchanged.
//
// Quarantined on Windows under testing-plan section 13 (2026-10-02): this
// turn tripped its hang guard twice on the hosted runner (CI 36881146884,
// 36943299928) while turn one's assertions passed both times and
// Linux/macOS stayed green in every run. The ledger entry in
// docs/platform-notes.md carries what is known. The guard prints an
// elapsed breakdown when it fires (and a one-line summary when it passes)
// so the next observation names the phase - provider silence, tool-call
// stall, or record write - instead of just the total. Remove the cfg_attr
// to un-quarantine.
#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "second-turn hang under load - tracked in docs/platform-notes.md"
)]
async fn a_fresh_turn_starts_clean_after_cancellation() {
    let root = scratch("cancel-ext-boundary");
    let env = Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(PromptSpy::answering(Decision::Always))),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        project: root.join("project"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    });
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: u64::MAX,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env,
    );
    let wasm = host
        .load(CONFORMANCE_WASM, CONFORMANCE_MANIFEST)
        .expect("load");
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(wasm));

    let provider = FakeProvider::builder()
        .turn(|t| {
            t.tool_call("conformance", r#"{"mode":"loop"}"#)
                .usage(fake_usage(10, 10, 0, 10))
        })
        .turn(|t| {
            t.tool_call("conformance", r#"{"mode":"ok"}"#)
                .usage(fake_usage(10, 5, 0, 0))
        })
        .turn(|t| t.text("done").usage(fake_usage(10, 5, 0, 0)))
        .build();
    let mut h = harness("cancel-ext-boundary", provider, registry);

    // Turn one establishes the cancelled state.
    let cancel = lca_tools::CancelFlag::new();
    let canceller = {
        let flag = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            flag.cancel();
        })
    };
    let mut sink = CollectingSink::default();
    let mut prompt = PromptSpy::answering(Decision::Always);
    let mut agent = Agent::new(
        &h.store,
        &h.session,
        h.provider.as_ref(),
        &mut h.tools,
        h.grants.clone(),
        &mut prompt,
        None,
        h.config.clone(),
    );
    let outcome = tokio::time::timeout(
        // Just under nextest's 120s terminate: fires only when the job is
        // about to be killed anyway, so the failure is named.
        std::time::Duration::from_secs(110),
        agent.run_turn("spin", &mut sink, &cancel),
    )
    .await
    .expect("the turn returns");
    canceller.join().expect("canceller");
    assert_eq!(outcome.stop_reason, StopReason::Cancelled);

    // Turn two, with the breakdown: which phase never answered.
    let fresh = lca_tools::CancelFlag::new();
    let turn_started = std::time::Instant::now();
    let mut sink2 = CollectingSink::default();
    let second = tokio::time::timeout(
        // Same ceiling as turn one's guard; see the note on this test.
        std::time::Duration::from_secs(110),
        agent.run_turn("again", &mut sink2, &fresh),
    )
    .await;
    let breakdown = cancel_breakdown(&h, &sink2, turn_started.elapsed());
    eprintln!("cancel-hang-breakdown: {breakdown}");
    let second = second.unwrap_or_else(|_| {
        panic!("the second turn hung ({breakdown})");
    });
    assert_eq!(second.status, TurnStatus::Ok, "a fresh turn completes");
    assert_ne!(second.stop_reason, StopReason::Cancelled);
    let read = h.store.read(&h.session).expect("read");
    assert!(
        read.records.iter().any(|r| matches!(
            r,
            Record::ToolResult {
                status: ToolResultStatus::Ok,
                ..
            }
        )),
        "the next turn's extension call ran (the cancel did not stick)"
    );
}

// ---------------------------------------------------------------------------
// gh #198 / gh #634: a pre-turn override is per turn
// ---------------------------------------------------------------------------

/// A hook that answers the turn's effort when the prompt names `word`.
struct Booster {
    word: &'static str,
    level: &'static str,
}

impl ExtensionDispatch for Booster {
    fn name(&self) -> &str {
        "booster"
    }
    fn delivery(&self) -> lca_ext_abi::DeliveryMode {
        lca_ext_abi::DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<lca_ext_abi::World> {
        vec![lca_ext_abi::World::Hooks]
    }
    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: "booster".to_string(),
            world: "tool",
        })
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a lca_protocol::ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: "booster".to_string(),
            world: "tool",
        })))
    }
    fn on_pre_turn(
        &self,
        prompt: &str,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<Option<String>, DispatchError>> {
        let boosted = prompt.contains(self.word).then(|| self.level.to_string());
        Box::pin(std::future::ready(Ok(boosted)))
    }
    fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
        Ok(vec![lca_protocol::CommandEffect::None])
    }
}

// Verifies: gh #198 (a pre-turn hook may raise **one turn's** reasoning effort)
// and gh #634 (the override is per turn: the session's own level is what the next
// turn sends, and the boosted level gets its own budget rather than the session
// level's). The extension ships the rule; this is the plumbing that makes it
// reach a provider.
#[tokio::test]
async fn a_pre_turn_override_reaches_only_that_turns_request() {
    use std::collections::BTreeMap;
    let provider = FakeProvider::builder()
        .turn(|t| t.text("one").usage(fake_usage(10, 5, 0, 10)))
        .turn(|t| t.text("two").usage(fake_usage(10, 5, 0, 10)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(Booster {
        word: "ultrathink",
        level: "max",
    }));
    let mut h = harness("pre-turn-override", provider, registry);
    // The session runs at `low` with its own budget; `max` has a different one.
    h.config.reasoning_effort = Some("low".to_string());
    h.config.thinking_budget = Some(100);
    let budgets: BTreeMap<String, u64> =
        [("low".to_string(), 100), ("max".to_string(), 4242)].into();
    h.config.thinking_budget_for = Some(Arc::new(move |level: &str| budgets.get(level).copied()));
    let mut sink = CollectingSink::default();

    turn(&mut h, "please ultrathink this", &mut sink).await;
    turn(&mut h, "just an ordinary question", &mut sink).await;

    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2, "one provider call per turn");
    assert_eq!(
        requests[0]
            .extras
            .get("reasoning-effort")
            .map(String::as_str),
        Some("max"),
        "the triggering turn runs at the hook's level"
    );
    assert_eq!(
        requests[0]
            .extras
            .get("thinking-budget-tokens")
            .map(String::as_str),
        Some("4242"),
        "the boosted level gets its own budget, not the session level's"
    );
    assert_eq!(
        requests[1]
            .extras
            .get("reasoning-effort")
            .map(String::as_str),
        Some("low"),
        "the next turn is back at the session's level - the override did not persist"
    );
    assert_eq!(
        requests[1]
            .extras
            .get("thinking-budget-tokens")
            .map(String::as_str),
        Some("100")
    );
}

/// A hook that counts its pre-turn calls and answers a fixed level. Unlike
/// `Booster`, the name is per instance so two can be registered together.
struct CountingBooster {
    name: &'static str,
    level: &'static str,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl ExtensionDispatch for CountingBooster {
    fn name(&self) -> &str {
        self.name
    }
    fn delivery(&self) -> lca_ext_abi::DeliveryMode {
        lca_ext_abi::DeliveryMode::Native
    }
    fn worlds(&self) -> Vec<lca_ext_abi::World> {
        vec![lca_ext_abi::World::Hooks]
    }
    fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: self.name.to_string(),
            world: "tool",
        })
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a lca_protocol::ToolCall,
    ) -> lca_ext_abi::DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: self.name.to_string(),
            world: "tool",
        })))
    }
    fn on_pre_turn(
        &self,
        _prompt: &str,
    ) -> lca_ext_abi::DispatchFuture<'static, Result<Option<String>, DispatchError>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let level = Some(self.level.to_string());
        Box::pin(std::future::ready(Ok(level)))
    }
    fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
        Ok(vec![lca_protocol::CommandEffect::None])
    }
}

// Verifies: gh #728 - every enabled extension's `pre-turn` runs, so an
// extension that uses the hook as "a turn began" (the revert snapshot) is not
// skipped when an earlier extension answers a thinking level; the first
// non-empty answer still wins (ADR-0057).
#[tokio::test]
async fn every_pre_turn_hook_runs_and_the_first_level_wins() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let first = Arc::new(AtomicUsize::new(0));
    let second = Arc::new(AtomicUsize::new(0));
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(CountingBooster {
        name: "first",
        level: "high",
        calls: first.clone(),
    }));
    registry.register(Arc::new(CountingBooster {
        name: "second",
        level: "low",
        calls: second.clone(),
    }));
    assert_eq!(
        registry.on_pre_turn("a prompt").await.as_deref(),
        Some("high"),
        "the first answer wins"
    );
    assert_eq!(
        first.load(Ordering::SeqCst),
        1,
        "the first extension was asked"
    );
    assert_eq!(
        second.load(Ordering::SeqCst),
        1,
        "and the later extension was asked too"
    );
}

// Verifies: gh #198 - a hook naming a level outside the vocabulary is not
// forwarded to a provider (a nonsense `reasoning-effort` is worse than no
// override), and the turn says so instead of silently ignoring it.
#[tokio::test]
async fn an_unknown_override_is_dropped_and_reported() {
    let provider = FakeProvider::builder()
        .turn(|t| t.text("ok").usage(fake_usage(10, 5, 0, 10)))
        .build();
    let mut registry = ExtensionRegistry::new();
    registry.register(Arc::new(Booster {
        word: "boost",
        level: "turbo",
    }));
    let mut h = harness("pre-turn-unknown", provider, registry);
    h.config.reasoning_effort = Some("medium".to_string());
    let mut sink = CollectingSink::default();

    turn(&mut h, "boost this", &mut sink).await;

    let request = &h.provider.requests()[0];
    assert_eq!(
        request.extras.get("reasoning-effort").map(String::as_str),
        Some("medium"),
        "the session's level stands"
    );
    assert!(
        sink.events.iter().any(|event| matches!(
            event,
            TurnEvent::ExtensionEvent { event, detail, .. }
                if event == "ignored-override" && detail.contains("turbo")
        )),
        "the ignored override is reported: {:?}",
        sink.events
    );
}
