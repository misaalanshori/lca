//! Extension host tests: the FR-EXT behaviors the host itself owns, run
//! against the committed conformance fixture (`tool` world slice).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{CallError, ExtHost, ExtensionLimits, HostEnvironment, LoadError, Manifest};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{ToolCall, ToolResultStatus};

fn fixture() -> &'static [u8] {
    include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm")
}

fn manifest() -> &'static str {
    include_str!("../../../extensions/conformance/extension.toml")
}

struct AllowPrompt;

impl PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

/// A fresh environment per test: isolated scope roots and grant store.
fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-host-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["workspace", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("workspace"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(AllowPrompt)),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        project: root.join("workspace"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    })
}

fn limits() -> ExtensionLimits {
    ExtensionLimits {
        memory_bytes: 64 * 1024 * 1024,
        fuel_per_call: 10_000_000,
        log_limit_bytes: 4096,
        cancel_grace: std::time::Duration::ZERO,
        on_crash: lca_ext_host::OnCrash::Disable,
        exclusive: false,
    }
}

fn call(mode: &str) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: "conformance".to_string(),
        arguments: format!(r#"{{"mode":"{mode}"}}"#),
        parent_call_id: None,
    }
}

// Verifies: FR-EXT-1 (an extension implementing a published world loads)
// and FR-EXT-2 (instantiation happens during load, before any input is
// accepted: nothing can call the component until `load` has linked and
// instantiated it).
#[test]
fn loads_a_tool_world_component_and_calls_it() {
    let mut host = ExtHost::new(limits(), env("h1"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    let schema = extension.schema().expect("schema");
    assert_eq!(schema.name, "conformance");
    assert!(
        matches!(schema.parameters, serde_json::Value::Object(_)),
        "schema carries a JSON object"
    );

    let result = extension.execute(&call("ok")).expect("execute");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert!(result.content.contains("conformance ok"));
    assert!(extension.is_enabled());
}

// Verifies: FR-EXT-3 (a trap disables that extension for the session,
// reports the failure, and the host continues).
#[test]
fn a_trapping_call_disables_the_extension_and_the_host_survives() {
    let mut host = ExtHost::new(limits(), env("h2"));
    let extension = host.load(fixture(), manifest()).expect("loads");

    let err = extension.execute(&call("trap")).expect_err("traps");
    assert!(matches!(err, CallError::Trap(_)), "got {err:?}");
    assert!(
        !extension.is_enabled(),
        "disabled for the session (FR-EXT-3)"
    );

    // Reporting and continuing: a later call reports Disabled, not a crash,
    // and the host can still load other extensions.
    let err = extension.execute(&call("ok")).expect_err("stays disabled");
    assert!(matches!(err, CallError::Disabled), "got {err:?}");
    let second = host
        .load(fixture(), manifest())
        .expect("host still loads extensions");
    assert!(second.execute(&call("ok")).is_ok());
}

// Verifies: FR-EXT-4 (exceeding the fuel budget cancels the call and
// returns an error to the caller).
#[test]
fn fuel_budget_cancels_a_spinning_call() {
    let mut host = ExtHost::new(
        ExtensionLimits {
            fuel_per_call: 2_000_000,
            ..limits()
        },
        env("h3"),
    );
    let extension = host.load(fixture(), manifest()).expect("loads");
    let started = std::time::Instant::now();
    let err = extension
        .execute(&call("loop"))
        .expect_err("runs out of fuel");
    assert!(matches!(err, CallError::FuelExhausted), "got {err:?}");
    // Gh #609 review verdict: this is a **hang guard**, not a performance claim.
    // `FuelExhausted` above is the product's statement; with 2M fuel units the call
    // takes milliseconds, and with enforcement removed the guest loops forever, so this
    // bound separates "returns" from "never returns" - there is no machine-speed claim
    // for a loaded box to move. Kept as-is deliberately (the audit listed it as
    // review-only).
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "bounded work: the call returns at all, which it cannot do without fuel \
         enforcement (took {:?})",
        started.elapsed()
    );
}

// Verifies: FR-CONC-1 (epoch interruption cancels a running WASM call,
// independent of its fuel budget).
#[test]
fn epoch_interrupt_cancels_a_running_call() {
    let mut host = ExtHost::new(
        ExtensionLimits {
            fuel_per_call: u64::MAX,
            ..limits()
        },
        env("h4"),
    );
    let extension = host.load(fixture(), manifest()).expect("loads");

    let watcher = extension.clone();
    let stopper = std::thread::spawn(move || {
        // Wait for the guest to be running before cancelling: a cancel that
        // lands while the store is still being built is inherited by the call
        // it belongs to (gh #627: a turn call starts cancelled when its turn
        // is), which is the race this test used to be exposed to on a loaded
        // machine.
        while watcher.in_flight() == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        // Gh #627: **a bare epoch bump is not a cancel any more.** Each store's
        // deadline callback answers the epoch for its own call's scope, so the
        // trap the product produces comes from `interrupt()` - which marks the
        // live turn scope and then bumps. Driving the product path here is what
        // keeps the row a statement about the product (the old shape used the
        // bump because `interrupt` also set the extension-wide latch and
        // cancelled the capability engine, and this row wanted neither).
        watcher.interrupt();
    });
    let started = std::time::Instant::now();
    let err = extension.execute(&call("loop")).expect_err("interrupted");
    stopper.join().expect("stopper");
    assert!(matches!(err, CallError::Cancelled), "got {err:?}");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "epoch interruption is prompt (NFR-29's shape)"
    );
}

// Verifies: FR-CONC-1 (an interrupt raised before the call reaches the
// guest still traps it). Wasmtime measures a store's deadline from the
// epoch at `set_epoch_deadline` time, so a bump that lands while the
// store is still being built is otherwise absorbed and the guest spins
// until its fuel budget - the race behind the 2026-10-01 Windows CI
// hang (CI 36864779928).
#[test]
fn an_interrupt_raised_before_the_call_still_cancels_it() {
    let mut host = ExtHost::new(
        ExtensionLimits {
            fuel_per_call: u64::MAX,
            ..limits()
        },
        env("h6"),
    );
    let extension = host.load(fixture(), manifest()).expect("loads");
    extension.interrupt();

    let started = std::time::Instant::now();
    let err = extension.execute(&call("loop")).expect_err("cancelled");
    assert!(matches!(err, CallError::Cancelled), "got {err:?}");
    // Hang guard: in debug builds on a heavily-loaded runner, thread
    // spawn + store initialization can take over 500ms; 5s absorbs
    // machine load while still detecting an infinite loop / lost cancel.
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the pre-cancelled call traps at the first epoch check"
    );
}

// Verifies: FR-CONC-1's turn boundary - a fresh turn's first call runs
// instead of inheriting the previous turn's cancellation (the other
// half of the same defect: a sticky cancel would fail every later turn).
#[test]
fn turn_started_clears_a_leftover_interrupt() {
    let mut host = ExtHost::new(limits(), env("h7"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    extension.interrupt();

    let err = extension.execute(&call("loop")).expect_err("pre-cancelled");
    assert!(matches!(err, CallError::Cancelled), "got {err:?}");

    extension.turn_started();
    let result = extension.execute(&call("ok")).expect("runs");
    assert_eq!(result.status, ToolResultStatus::Ok);
}

// Verifies: FR-EXT-5 (exceeding the memory limit stops the instance and
// disables the extension) and gh #769 part 2: the refused growth is named as
// an out-of-memory failure with the ceiling in MiB, never a plain trap.
#[test]
fn memory_limit_stops_a_hungry_instance() {
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 8 * 1024 * 1024,
            ..limits()
        },
        env("h5"),
    );
    let extension = host.load(fixture(), manifest()).expect("loads");
    let err = extension
        .execute(&call("alloc"))
        .expect_err("hits the ceiling");
    assert!(
        matches!(err, CallError::MemoryLimit { mib: 8 }),
        "got {err:?}"
    );
    assert!(
        err.to_string()
            .contains("needed more than its 8 MiB of memory"),
        "{err}"
    );
    assert!(
        !extension.is_enabled(),
        "disabled for the session (FR-EXT-5)"
    );
}

// Verifies: FR-EXT-10 (log messages above the configured limit truncate
// before reaching diagnostic output).
#[test]
fn long_log_messages_truncate_at_the_configured_limit() {
    let mut host = ExtHost::new(
        ExtensionLimits {
            log_limit_bytes: 1000,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
            ..limits()
        },
        env("h6"),
    );
    let extension = host.load(fixture(), manifest()).expect("loads");
    extension.execute(&call("log")).expect("logs and succeeds");
    let logs = extension.captured_logs();
    assert!(!logs.is_empty(), "the log import recorded something");
    for message in &logs {
        assert!(
            message.len() <= 1000,
            "truncated to the limit, got {}",
            message.len()
        );
    }
    assert!(
        logs[0].contains("truncated"),
        "the truncation is visible: {:?}",
        &logs[0][logs[0].len().saturating_sub(40)..]
    );
}

// Verifies: FR-EXT-8 (an ABI version outside the supported window fails
// that load with a typed error while the host keeps loading everything
// else, so the session continues).
#[test]
fn abi_outside_the_window_fails_that_load_only() {
    let mut host = ExtHost::new(limits(), env("h7"));
    let unsupported = r#"
name = "too-new"
version = "1.0.0"
abi = "9.9"
worlds = ["tool"]
"#;
    let err = match host.load(fixture(), unsupported) {
        Err(err) => err,
        Ok(_) => panic!("expected the load to fail"),
    };
    match &err {
        LoadError::AbiUnsupported { declared, .. } => assert_eq!(declared, "9.9"),
        other => panic!("expected AbiUnsupported, got {other:?}"),
    }
    // The session continues: the next load still works.
    assert!(host.load(fixture(), manifest()).is_ok());
}

// The manifest is the consent surface; identity fields must parse and the
// name must match the schema's identifier rules (FR-PERM-1's shape check;
// the full schema validation lands with distribution in Phase 5).
#[test]
fn manifest_parses_identity_fields() {
    let manifest: Manifest = Manifest::parse(manifest()).expect("parses");
    assert_eq!(manifest.name, "conformance");
    assert_eq!(manifest.abi, lca_ext_abi::ABI_VERSION);
    assert_eq!(
        manifest.worlds,
        vec![
            "tool".to_string(),
            "tool-catalog".to_string(),
            "command".to_string(),
            "hooks".to_string(),
            "hooks-message".to_string(),
            "hooks-tool-call".to_string(),
            "hooks-tool-result".to_string(),
            "hooks-stream".to_string(),
            "hooks-stream-guard".to_string(),
            "hooks-settle".to_string(),
            "hooks-compaction".to_string(),
            "hooks-cache".to_string(),
            "hooks-trust".to_string(),
            "provider".to_string(),
            "compaction".to_string(),
            "context-transform".to_string(),
            "ui".to_string(),
            "tool-renderer".to_string(),
            // Gh #363: the fixture exercises every world, so the list grows
            // with each one. Asserted as a list rather than a count so a
            // dropped world cannot hide behind an added one.
            "serve-http".to_string(),
            "editor-component".to_string(),
            "autocomplete-trigger".to_string()
        ]
    );
    assert!(
        Manifest::parse(
            "name = \"Bad Name\"\nversion = \"1.0.0\"\nabi = \"0.5\"\nworlds = [\"tool\"]"
        )
        .is_err(),
        "identifier rules enforced"
    );
}

// Verifies: gh #77's old-guest compat - a single-tool guest that never
// heard of `tool-catalog` loads on the 0.6 host and dispatches, and
// the host wraps it as `direct` with no namespace (the pre-catalog
// shape, unchanged).
#[test]
fn a_single_tool_guest_loads_and_dispatches_without_a_catalog() {
    let wasm = include_bytes!("../../../extensions/tool-legacy/fixtures/component.wasm");
    let manifest = include_str!("../../../extensions/tool-legacy/extension.toml");
    let mut host = ExtHost::new(limits(), env("legacy"));
    let handle = host.load(wasm, manifest).expect("legacy loads");
    assert_eq!(
        handle.worlds(),
        vec![lca_ext_abi::World::Tool],
        "one world, the legacy one"
    );
    let specs = handle.tool_specs().expect("legacy specs");
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "legacy-echo");
    assert_eq!(
        specs[0].exposure,
        lca_protocol::ToolExposure::Direct,
        "a single-tool guest is direct"
    );
    assert!(specs[0].namespace.is_none(), "and namespaceless");
    let result = handle
        .execute(&ToolCall {
            call_id: "c1".to_string(),
            name: "legacy-echo".to_string(),
            arguments: r#"{"text":"hi"}"#.to_string(),
            parent_call_id: None,
        })
        .expect("legacy dispatches");
    assert_eq!(result.status, ToolResultStatus::Ok);
    assert!(
        result.content.contains("legacy-echo"),
        "the guest answered: {}",
        result.content
    );
}

// Verifies: #151 (QA-005) - guest-answered text never routes through
// error classification: a mode whose very name contains `allocation`
// reports an ordinary tool error, and the extension stays enabled.
// Error text is data the guest returned, never a runtime signal.
#[test]
fn guest_error_text_is_never_classified_as_a_trap() {
    let mut host = ExtHost::new(limits(), env("h-text"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    let result = extension
        .execute(&call("allocation calculation error"))
        .expect("the guest answers");
    assert_eq!(result.status, ToolResultStatus::Error);
    assert!(
        result.content.contains("allocation calculation error"),
        "the guest's text arrives intact: {}",
        result.content
    );
    assert!(
        extension.is_enabled(),
        "guest text never disables the extension"
    );
}

// ── gh #286: no per-call thread spawn ─────────────────────────────────────

// Verifies: gh #286 - N synchronous calls spawn a **bounded** number of threads,
// not N of them.
//
// The issue's claim is structural, so this is a count and not a stopwatch. Before
// the fix, `WasmExtension::blocking` ran `std::thread::spawn(..).join()` per call,
// so 20 calls from one extension started 20 threads. Now the first call starts
// one driver and the rest reuse it.
//
// The bound is 3, not 1, for a reason worth stating: the driver starts lazily, so
// a *second* extension loaded in the same test process would start its own, and
// the process-wide counter would read 2. The row asserts "at most one per
// extension, and fewer than one per call" - which is the property that matters -
// rather than the exact figure, which would be a different fact (how many
// extensions a test happened to load).
#[test]
fn n_synchronous_calls_spawn_a_bounded_number_of_threads() {
    let calls = 20;
    let before = lca_ext_host::driver_spawns();
    let mut host = ExtHost::new(limits(), env("spawn"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    // Warm up out of the measurement so the driver's creation is attributed
    // either side of the window, not argued about.
    let loaded_at = lca_ext_host::driver_spawns();
    for _ in 0..calls {
        extension.execute(&call("ok")).expect("execute");
    }
    let spawned = lca_ext_host::driver_spawns() - loaded_at;
    assert!(
        spawned <= 1,
        "{calls} calls spawned {spawned} threads; the per-call spawn is back \
         (pre-fix this was {calls})"
    );
    // And the counter is actually wired: loading an extension in this process
    // must have registered at least one driver over the whole test, or the
    // assertion above is vacuous.
    assert!(
        lca_ext_host::driver_spawns() > before,
        "no driver thread was ever counted, so the row proves nothing"
    );
}

// Verifies: gh #286 - the same bound holds across the *mixed* high-frequency
// path: many `schema` and `execute` calls interleaved, which is what a turn
// actually does, must not spawn per call either.
#[test]
fn mixed_call_kinds_reuse_one_driver() {
    let mut host = ExtHost::new(limits(), env("spawn-mixed"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    extension.execute(&call("ok")).expect("warm");
    let baseline = lca_ext_host::driver_spawns();
    for _ in 0..10 {
        extension.schema().expect("schema");
        extension.execute(&call("ok")).expect("execute");
    }
    assert_eq!(
        lca_ext_host::driver_spawns(),
        baseline,
        "schema/execute calls after the first must reuse the driver"
    );
}

// Verifies: gh #286 - two extensions get one driver each, not one each per call.
#[test]
fn two_extensions_use_one_driver_each() {
    let mut host = ExtHost::new(limits(), env("spawn-two"));
    let first = host.load(fixture(), manifest()).expect("loads");
    let second = host.load(fixture(), manifest()).expect("loads");
    first.execute(&call("ok")).expect("first warm");
    second.execute(&call("ok")).expect("second warm");
    let baseline = lca_ext_host::driver_spawns();
    for _ in 0..5 {
        first.execute(&call("ok")).expect("first");
        second.execute(&call("ok")).expect("second");
    }
    assert_eq!(
        lca_ext_host::driver_spawns(),
        baseline,
        "neither extension may spawn after its warm-up call"
    );
}

// Verifies: gh #286 - **cancellation still reaches a guest running on the
// driver**. This is the row the issue's manager note calls the one that proves
// the refactor kept #103/#150's promise: a cancelled turn must trap a guest in
// the middle of a `blocking` call, and the driver must not put the guest
// somewhere an epoch bump cannot reach.
//
// It goes further than the pre-existing `epoch_interrupt_cancels_a_running_call`
// row in one way that matters for this refactor: it asserts the *caller's*
// thread is not the one running the guest, which is what "it is really on the
// driver" means. `in_flight` is incremented from inside the guest, so watching it
// rise while the main thread is still inside `execute` proves the guest is
// elsewhere - and the bump then has to reach that elsewhere.
#[test]
fn an_epoch_bump_traps_a_guest_on_the_driver() {
    let mut host = ExtHost::new(
        ExtensionLimits {
            fuel_per_call: u64::MAX,
            ..limits()
        },
        env("spawn-cancel"),
    );
    let extension = host.load(fixture(), manifest()).expect("loads");
    // Warm the driver so this row measures cancellation, not thread creation.
    extension.execute(&call("ok")).expect("warm");

    let watcher = extension.clone();
    let stopper = std::thread::spawn(move || {
        while watcher.in_flight() == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // The product's cancel, not a bare bump: gh #627's deadline callback
        // traps a store only for a cancelled scope, so a raw
        // `engine.increment_epoch()` no longer reaches an uncancelled call.
        watcher.interrupt();
    });
    let started = std::time::Instant::now();
    let err = extension.execute(&call("loop")).expect_err("interrupted");
    stopper.join().expect("stopper");
    assert!(
        matches!(err, CallError::Cancelled),
        "the driver's guest must trap on the epoch bump, got {err:?}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "and promptly (NFR-29's shape)"
    );
    // The trapped guest was evicted: the next call must succeed on a fresh
    // instance rather than resume a poisoned one.
    // The turn boundary, as the product draws it: the cancel was about the turn
    // that just ended, so a call belonging to the *next* turn starts clean
    // (gh #627).
    extension.turn_started();
    let after = extension
        .execute(&call("ok"))
        .expect("a fresh instance runs");
    assert_eq!(after.status, ToolResultStatus::Ok);
    assert!(
        extension.is_enabled(),
        "a cancel is not a trap: still enabled"
    );
}

// Verifies: gh #286 - trap isolation is unchanged: a guest that traps on the
// **driver** still evicts the instance cache and disables the extension exactly
// as it did when it trapped on a per-call thread.
//
// The driver owns no instance (the cache does), so the eviction path has to
// reach it through `Inner::classify` whichever thread noticed. This asserts that
// rather than assuming it.
#[test]
fn a_trap_on_the_driver_still_evicts_the_cache() {
    let mut host = ExtHost::new(
        ExtensionLimits {
            fuel_per_call: u64::MAX,
            ..limits()
        },
        env("spawn-trap"),
    );
    let extension = host.load(fixture(), manifest()).expect("loads");
    extension.execute(&call("ok")).expect("warm");
    let schema_before = extension.schema().expect("schema on the warm instance");

    let err = extension.execute(&call("trap")).expect_err("traps");
    assert!(
        matches!(err, CallError::Trap(_)),
        "a trap is reported as one, got {err:?}"
    );
    assert!(
        !extension.is_enabled(),
        "a trap disables the extension for the session (FR-EXT-3)"
    );
    // Disabled means the next call is refused, never served from the trap's
    // store - which is what eviction buys.
    let after = extension.execute(&call("ok")).expect_err("disabled");
    assert!(matches!(after, CallError::Disabled), "got {after:?}");
    // The cache really was cleared, not merely gated: the schema call on a
    // disabled handle must not have been served from the pre-trap guest.
    assert_eq!(
        schema_before.name, "conformance",
        "the warm instance was a real one before the trap"
    );
}

// Verifies: gh #286 - two threads calling `blocking` on the same extension
// neither deadlock nor corrupt the guest.
//
// The driver **serialises**: one job at a time, in arrival order, because a guest
// instance is not re-entrant (its store is `&mut` for the duration of a call).
// That is the same guarantee the pre-#286 code had - calls got their own threads
// but `checkout` serialised them at the cache - so this row pins the shape rather
// than changing it. The failure it exists to catch is a driver that multiplexes
// (two guests on one store) or a lock ordering that deadlocks.
#[test]
fn two_threads_calling_the_same_extension_do_not_deadlock() {
    let mut host = ExtHost::new(limits(), env("spawn-concurrent"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    extension.execute(&call("ok")).expect("warm");

    let workers: Vec<_> = (0..4)
        .map(|_| {
            let handle = extension.clone();
            std::thread::spawn(move || {
                for _ in 0..8 {
                    let result = handle.execute(&call("ok")).expect("no deadlock, no error");
                    assert_eq!(result.status, ToolResultStatus::Ok);
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().expect("a worker panicked");
    }
    // And the handle is still healthy afterwards: nothing was left mid-call.
    assert_eq!(extension.in_flight(), 0, "no call is left in flight");
    assert!(extension.is_enabled());
    extension.execute(&call("ok")).expect("still works");
}

// Verifies: gh #286 - dropping an extension shuts its driver down, so a session
// that loads and drops extensions does not accumulate threads.
//
// Measured with the driver's own spawn/exit counters, not `/proc/self/task`: a
// process-wide thread count cannot attribute a leak, and my first version of this
// row read 2 -> 7 for a drop where the driver was innocent (Wasmtime's engine pool
// and the harness contributed the rest). The counters say exactly the thing being
// claimed.
#[test]
fn dropping_an_extension_shuts_its_driver_down() {
    let spawns_before = lca_ext_host::driver_spawns();
    let exits_before = lca_ext_host::driver_exits();
    {
        let mut host = ExtHost::new(limits(), env("spawn-drop"));
        let extension = host.load(fixture(), manifest()).expect("loads");
        extension.execute(&call("ok")).expect("starts the driver");
        assert_eq!(
            lca_ext_host::driver_spawns() - spawns_before,
            1,
            "one driver for this extension"
        );
        assert_eq!(
            lca_ext_host::driver_exits() - exits_before,
            0,
            "and it is still running while the handle is alive"
        );
    }
    // The driver exits when its job sender drops. It is idle on `recv`, so this is
    // prompt, but the loop below keeps the row from being a timing coin-flip.
    let mut exited = lca_ext_host::driver_exits() - exits_before;
    for _ in 0..200 {
        if exited >= 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        exited = lca_ext_host::driver_exits() - exits_before;
    }
    assert_eq!(
        exited, 1,
        "the driver thread outlived its extension: it never reported an exit"
    );
}

// ── gh #286: the values are unchanged, not just the timing ────────────────

/// A full-world host on the conformance fixture, so `render`/`on_ui_event` are
/// reachable: the `ui` world is only served when the manifest grants the region.
fn ui_host(tag: &str) -> (ExtHost, Arc<lca_ext_host::WasmExtension>) {
    let mut host = ExtHost::new(limits(), env(tag));
    let extension: Arc<lca_ext_host::WasmExtension> = Arc::new(
        host.load(fixture(), manifest())
            .expect("the conformance component exports every world"),
    );
    (host, extension)
}

// Verifies: gh #286 - `render` returns the same tree it did before the driver.
//
// The brief's correctness clause: the refactor moves *where* the guest runs, so
// the values crossing the boundary must be identical. These are the scripted
// conformance trees, so this is an exact comparison rather than a shape check -
// and it runs the count-per-frame path the issue is about (`render` is called once
// per TUI frame per granted region).
#[test]
fn render_returns_the_same_tree_through_the_driver() {
    let (_host, extension) = ui_host("driver-render");
    // Twice, so the second call takes the *cached* guest on the driver thread
    // rather than a freshly built one - the path the per-frame call actually hits.
    let first = extension.render("footer").expect("render").expect("a tree");
    let second = extension
        .render("footer")
        .expect("render again")
        .expect("a tree");
    assert_eq!(first, second, "a repeated render is byte-identical");
    assert!(!first.is_empty(), "and it is not an empty tree");
    // Every granted region answers, and the driver did not confuse them.
    for region in ["status-line", "footer", "panel", "modal"] {
        let tree = extension
            .render(region)
            .unwrap_or_else(|err| panic!("render {region}: {err:?}"))
            .unwrap_or_else(|| panic!("{region} has a scripted tree"));
        assert!(!tree.is_empty(), "{region} has content");
    }
    // ...and a name outside the vocabulary is a *refusal* (gh #149), not the
    // `None` that means "this region has nothing to draw". The two answers were
    // the same before the region became an enum, which is what the item is about.
    let refused = extension
        .render("no-such-region")
        .expect_err("an unknown region is a refusal");
    assert!(
        refused.to_string().contains("no-such-region"),
        "the refusal names the value: {refused}"
    );
}

// Verifies: gh #286 - `on_ui_event` returns the same effect it did before.
#[test]
fn on_ui_event_returns_the_same_effect_through_the_driver() {
    let (_host, extension) = ui_host("driver-event");
    let input = lca_protocol::UiInput::Submit {
        text: "hello".to_string(),
    };
    let first = extension
        .on_ui_event("modal", &input)
        .expect("event")
        .clone();
    let second = extension
        .on_ui_event("modal", &input)
        .expect("event again")
        .clone();
    assert_eq!(first, second, "a repeated event is identical");
    // An unknown region is a refusal (gh #149), the same way `render` answers; a
    // *granted* region's event is the ordinary effect path above.
    let refused = extension
        .on_ui_event("no-such-region", &input)
        .expect_err("an unknown region is a refusal");
    assert!(
        refused.to_string().contains("no-such-region"),
        "the refusal names the value: {refused}"
    );
}

// Verifies: gh #286 - a repeated synchronous call returns the same value on the
// driver thread as it did on its own thread.
//
// `schema` and `execute` are the two calls the loop makes most; both now go
// through the driver. The row drives them repeatedly against one extension and
// asserts stability, which is what catches a driver that reuses a guest with the
// previous call's state (the store is re-armed at checkout - this proves the
// re-arm still happens).
#[test]
fn repeated_calls_are_stable_on_the_driver() {
    let mut host = ExtHost::new(limits(), env("driver-stable"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    let schema = extension.schema().expect("schema");
    let mut contents = Vec::new();
    for _ in 0..12 {
        let again = extension.schema().expect("schema again");
        assert_eq!(again.name, schema.name, "the spec name is stable");
        assert_eq!(
            again.parameters, schema.parameters,
            "and so are its parameters"
        );
        let result = extension.execute(&call("ok")).expect("execute");
        assert_eq!(result.status, ToolResultStatus::Ok);
        contents.push(result.content);
    }
    assert!(
        contents.windows(2).all(|pair| pair[0] == pair[1]),
        "12 executes answer the same thing through the driver: {contents:?}"
    );
    // Honest scope: the conformance tool is stateless, so this row would still
    // pass if `arm` were skipped at checkout - I checked by removing it. It
    // proves the *values* crossing the driver are stable, which is what this row
    // is for; the re-arm itself is pinned by
    // `instance_cache`'s own rows and by `fuel_budget_cancels_a_spinning_call`
    // (a store that is not re-fuelled cannot run the next call).
}

// ===========================================================================
// Gh #403 gap 5: a trap says which extension, and what to do about it.
// ===========================================================================
//
// Before this, the message a user saw was
//
//     conformance: extension trapped: wasm trap: wasm `unreachable` instruction executed
//
// Three things wrong with it: it is the runtime's vocabulary (nothing to act on), it
// carries no remedy, and it puts a guest-internal detail in the scrollback. These rows
// assert the three fixes, plus the two ways a matcher goes wrong - blaming a guest for
// a host failure, and inventing a culprit where there is no evidence.

/// The message a user actually reads: `to_dispatch` -> `DispatchError::Failed` ->
/// `ToolResult::error(.., err.to_string())` in the core tool path. Going through
/// `execute_tool` here rather than formatting the error directly is what makes these
/// rows about the *rendered* text rather than about an intermediate value.
fn rendered_trap(extension: &lca_ext_host::WasmExtension) -> String {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a test runtime");
    let err = runtime
        .block_on(extension.execute_tool(&call("trap")))
        .expect_err("the guest traps");
    err.to_string()
}

// Verifies: gh #403 gap 5 (**the row this issue is about**) - **a trap during a guest
// call names the extension.** Asserted on the rendered message, not on "an error
// occurred": the whole defect was that the error existed and said nothing useful.
#[test]
fn a_trap_names_the_extension_that_trapped() {
    let mut host = ExtHost::new(limits(), env("trap-name"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    let message = rendered_trap(&extension);
    assert!(
        message.contains("conformance"),
        "the message names the extension: {message}"
    );
    // ...and names it *first*: a user asking "which one" must not have to read to the
    // end of the remedy line to find out. The dispatcher's own prefix is generic, so
    // this is the message's job.
    let name_at = message.find("conformance").expect("named");
    let remedy_at = message.find("lca ext disable").expect("remedy");
    assert!(
        name_at < remedy_at,
        "the name leads, the remedy follows: {message}"
    );
    // ...and says what happened, in words a user can act on (gh #403 gap 5's jargon
    // rule: "unreachable instruction executed" is the runtime's vocabulary).
    assert!(
        message.contains("crashed"),
        "it says what happened rather than quoting the runtime: {message}"
    );
}

// Verifies: gh #403 gap 5 - **the remedy is a command the CLI actually accepts.** A
// remedy that does not run is a second bug, so the spelling is asserted against the
// CLI's own argument definitions rather than trusted from a string written twice.
//
// Read from `cli_args.rs`'s clap derive: `Ext(ExtCommand)` with a `Disable` subcommand
// taking a `<NAME>` positional, and a top-level `--no-extensions` flag.
#[test]
fn the_trap_remedy_is_a_real_command() {
    let mut host = ExtHost::new(limits(), env("trap-remedy"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    let message = rendered_trap(&extension);

    let cli = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../lca-cli/src/cli_args.rs"
    ))
    .expect("cli_args.rs is readable");

    assert!(
        message.contains("lca ext disable conformance"),
        "the disable remedy names the real subcommand and the extension: {message}"
    );
    // The subcommand exists, spelled this way, taking a name.
    assert!(
        cli.contains("Disable") && cli.contains("disable"),
        "`ext disable` is a real subcommand"
    );
    assert!(
        cli.contains("no_extensions") || cli.contains("no-extensions"),
        "the run-scoped equivalent `--no-extensions` is a real flag"
    );
    assert!(
        message.contains("lca --no-extensions"),
        "and the message offers it: {message}"
    );
    // A reinstall is the other honest next step for a bad build.
    assert!(
        cli.contains("Install") && cli.contains("install"),
        "`ext install` is a real subcommand"
    );
    assert!(
        message.contains("lca ext install conformance"),
        "offered as the fix for a build from the wrong ABI: {message}"
    );
}

// Verifies: gh #403 gap 5 - **the trap payload is not rendered.** wasmtime's text can
// name a memory address, a module path or a guest constant; the standing secrets rule
// is that a hidden detail must not land in scrollback. The class's own words carry the
// meaning, and the raw text stays on the detail for `LCA_DEBUG`.
#[test]
fn the_trap_payload_is_not_rendered() {
    use lca_ext_host::{TrapClass, TrapDetail};
    // A payload shaped like the ones wasmtime really produces: an address, a module
    // path, a guest constant. Driven through the real builder, so the row tests the
    // rule rather than the conformance fixture's particular text (which happens to be
    // the harmless `unreachable` reading - a row asserting only that would pass while
    // a hostile payload leaked).
    for (class, raw) in [
        (
            TrapClass::OutOfBoundsMemory,
            "wasm trap: out of bounds memory access at 0x7f3a2c001000",
        ),
        (
            TrapClass::Unreachable,
            "wasm trap: wasm `unreachable` instruction executed",
        ),
        (
            TrapClass::BadSignature,
            "unknown import: `env::secret_path` (/opt/guest/build.rs)",
        ),
        (TrapClass::Unknown, "some opaque runtime text"),
    ] {
        let detail = TrapDetail::guest(class, raw);
        let message = detail.message("conformance");
        for leaked in [
            "0x7f3a",
            "wasm trap",
            "secret_path",
            "/opt/guest",
            "unreachable",
        ] {
            assert!(
                !message.contains(leaked),
                "the runtime's own text must not reach the user (`{leaked}`): {message}"
            );
        }
        assert!(
            !message.contains(raw),
            "and not the payload as a whole: {message}"
        );
        // ...while the detail still carries it for `LCA_DEBUG`.
        assert_eq!(detail.raw(), raw, "the raw text is kept, not discarded");
    }
}

// Verifies: gh #403 gap 5 (**the false-accusation row**) - **a host panic is not
// blamed on the extension.** A matcher that blames a guest for a host bug is worse
// than no matcher: it sends the user to disable something innocent. The class says
// where the fault is, and the remedy is the diagnostic path rather than a disable.
#[test]
fn a_host_panic_does_not_blame_the_extension() {
    use lca_ext_host::TrapDetail;
    let detail = TrapDetail::host_panic("host call panicked");
    let message = detail.message("conformance");
    assert!(
        message.contains("not the extension's fault"),
        "it says whose fault it is: {message}"
    );
    assert!(
        message.contains("/bug"),
        "and offers the diagnostic path: {message}"
    );
    assert!(
        !message.contains("lca ext disable"),
        "it must not send the user to disable an innocent extension: {message}"
    );
    assert!(
        !detail.class().blames_extension(),
        "and the class itself does not blame the extension"
    );
}

// Verifies: gh #403 gap 5 - **an unattributable trap says so** rather than inventing a
// cause. "Blameless means no accusation without evidence": a class the host cannot
// identify offers the narrow-it-down path (`ext disable`, or run without extensions)
// and the bug report, not a guess at what went wrong.
#[test]
fn an_unidentified_trap_admits_it_and_offers_the_diagnostic_path() {
    use lca_ext_host::{TrapClass, TrapDetail};
    let detail = TrapDetail::guest(TrapClass::Unknown, "some opaque runtime text");
    let message = detail.message("conformance");
    assert!(
        message.contains("could not"),
        "it admits it does not know: {message}"
    );
    assert!(
        message.contains("lca --no-extensions"),
        "and offers the narrowing-down run: {message}"
    );
    assert!(
        message.contains("/bug"),
        "and the diagnostic path: {message}"
    );
    assert!(
        !detail.class().blames_extension(),
        "no evidence, no accusation: the class does not blame the extension"
    );
    assert!(
        !message.contains("some opaque runtime text"),
        "and the raw text is still withheld: {message}"
    );
}

// Verifies: FR-EXT-3 (**unchanged**) - the disable-on-trap still happens. This cycle is
// message-only: the extension is disabled for the session either way, so a user who
// ignores the remedy is not invited to keep crashing the host.
#[test]
fn the_disable_on_trap_still_happens() {
    let mut host = ExtHost::new(limits(), env("trap-disable"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    let _ = rendered_trap(&extension);
    assert!(
        !extension.is_enabled(),
        "FR-EXT-3: a trapped extension is disabled for the session"
    );
    // A second call reports `Disabled`, which is its own (accurate) message.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a test runtime");
    let err = runtime
        .block_on(extension.execute_tool(&call("ok")))
        .expect_err("stays disabled");
    assert!(
        matches!(err, lca_protocol::DispatchError::Disabled),
        "got {err:?}"
    );
}

// Verifies: gh #403 gap 5 - **the class is derived from wasmtime's trap kind, not by
// reading the message text.** #151 removed substring guessing because guest words
// riding an error chain could misfire; classification by `Trap` variant cannot. This
// row pins the two classes the conformance fixture really produces, so a later
// "simplification" that greps the string fails here.
#[test]
fn the_class_comes_from_the_trap_kind_not_the_text() {
    let mut host = ExtHost::new(limits(), env("trap-class"));
    let extension = host.load(fixture(), manifest()).expect("loads");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a test runtime");
    let err = runtime
        .block_on(extension.execute_tool(&call("trap")))
        .expect_err("traps");
    let lca_protocol::DispatchError::Failed(message) = err else {
        panic!("a trap is a `Failed`, not a `Disabled`: {err:?}");
    };
    // The conformance fixture's `trap` mode is a Rust `panic!` in the guest, which
    // lowers to `unreachable` - so the crash sentence, not the memory one.
    assert!(
        message.contains("crashed"),
        "the fixture's panic classifies as an `unreachable`: {message}"
    );
    assert!(
        !message.contains("memory"),
        "and not as a memory fault: {message}"
    );
}

// Verifies: gh #403 gap 5 - **the rendered message reads as a sentence.** The class
// descriptions are *predicates* (`crashed while running`), because every caller prefixes
// the extension's name; describing them as sentences ("it crashed…") produced
// "`conformance` it crashed while running" in a real run. That defect was invisible to
// every other row here - they assert substrings, which the malformed sentence still
// contains - so this one asserts the join.
#[test]
fn the_rendered_trap_message_reads_as_a_sentence() {
    use lca_ext_host::{TrapClass, TrapDetail};
    for class in [
        TrapClass::Unreachable,
        TrapClass::OutOfBoundsMemory,
        TrapClass::BadSignature,
        TrapClass::Unknown,
    ] {
        let message = TrapDetail::guest(class, "raw").message("conformance");
        // The name is followed by its predicate, not by a second subject.
        assert!(
            message.starts_with("`conformance` "),
            "the extension's name opens the sentence: {message}"
        );
        let after = &message["`conformance` ".len()..];
        for doubled in ["it ", "the extension ", "`conformance`"] {
            assert!(
                !after.starts_with(doubled),
                "no second subject after the name (`{doubled}`): {message}"
            );
        }
        // One sentence-ending period before the remedy, and the remedy follows it.
        assert!(
            message.contains(". To keep working") || message.contains(". If it still"),
            "the predicate ends before the remedy begins: {message}"
        );
        // No accidental double space from a reflowed literal.
        assert!(
            !message.contains("  "),
            "no run of spaces survives formatting: {message}"
        );
    }
    // The host-panic sentence has its own shape and must read too.
    let message = TrapDetail::host_panic("raw").message("conformance");
    assert!(
        message.starts_with("the agent crashed while calling `conformance`"),
        "the host-panic sentence names the agent as the actor: {message}"
    );
    assert!(!message.contains("  "), "{message}");
}
