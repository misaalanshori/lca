//! Gh #627 (`SM-HOST-02`): **a cancelled turn does not brick the worlds that are
//! not turns.**
//!
//! # The symptom these rows pin
//!
//! Cancellation used to be extension-global: `interrupt()` set a latch,
//! `arm()` bumped the engine epoch on every checkout while it stood, and only
//! `turn_started()` - called by the *next* LLM turn - cleared it. Pressing `Esc`
//! therefore broke every WASM world that is not a turn until a new turn started:
//! UI panels trapped at 60 Hz, slash commands, `/model`, `/login`,
//! `on_post_turn_end`, `on_session_close` and inbound `serve-http` all failed.
//!
//! # The shape
//!
//! A checkout takes a `CallScope` (generation, the epoch it armed against, its
//! kind, its own cancelled bit). `interrupt()` marks **the turn-scoped scopes
//! that are live at that instant** and bumps the epoch once; each store's
//! deadline callback answers the bump for **its own scope** (`Interrupt` when
//! cancelled, `Continue(1)` otherwise). A scope finishes when its call ends, so a
//! later call starts clean - while a *turn* call that starts while the turn is
//! already cancelled still inherits the cancel, which is the protection the old
//! latch existed for (the 2026-10-01 Windows hang).
//!
//! `tests/interrupt_receipt_190.rs` keeps the other half: a cancel that reaches a
//! running guest still traps it, and the host still counts the trap.
//!
//! Verifies: gh #627, FR-CONC-1, NFR-29, ADR-0014.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lca_ext_abi::ExtensionDispatch as _;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment, WasmExtension};
use lca_permissions::{Decision, GrantStore, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::ToolCall;

const FIXTURE: &[u8] = include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");

struct AllowPrompt;

impl PermissionPrompt for AllowPrompt {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

/// Every world the conformance fixture serves, with the regions and settings the
/// rows below need: one manifest, so a row cannot pass because its world was
/// quietly missing.
const MANIFEST: &str = r#"name = "conformance"
version = "0.2.0"
abi = "0.7"
worlds = ["tool", "tool-catalog", "command", "hooks", "provider", "compaction", "context-transform", "ui", "serve-http"]
description = "gh #627 cancellation scopes"

[capabilities.ui]
regions = ["status-line", "footer", "panel", "modal"]

[capabilities.serve-http]
reason = "gh #627: the row answers one inbound request after a cancel."
"#;

fn env(tag: &str) -> Arc<HostEnvironment> {
    let root = lca_testkit::scratch_path(&format!("lca-627-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Arc::new(HostEnvironment {
        roots: ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        prompt: Arc::new(Mutex::new(AllowPrompt)),
        grant_store: Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("grant store"),
        )),
        project: root.join("project"),
        proposals: None,
        dialogs: lca_permissions::SharedDialogs::default(),
    })
}

fn load(tag: &str) -> Arc<WasmExtension> {
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: u64::MAX,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        env(tag),
    );
    Arc::new(host.load(FIXTURE, MANIFEST).expect("load conformance"))
}

fn call(mode: &str) -> ToolCall {
    ToolCall {
        call_id: "c1".to_string(),
        name: "conformance".to_string(),
        arguments: format!(r#"{{"mode":"{mode}"}}"#),
        parent_call_id: None,
    }
}

/// Cancel while a call is inside the guest: the handshake every cancellation row
/// needs, because a cancel that lands before the guest starts is a different
/// fact (and, for a turn call, an inherited one).
fn wait_in_flight(handle: &Arc<WasmExtension>) -> bool {
    let deadline = Instant::now() + Duration::from_secs(30);
    while handle.in_flight() == 0 {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

// Verifies: gh #627 - **a UI render still paints after a cancel.** This is the
// headline symptom: the interface polls `render` every frame, and a trapped
// render is a panel that stays blank until the next chat turn. `interrupt()` with
// nothing running is the exact press-`Esc`-then-idle case - the old latch armed
// the *next* checkout with an epoch bump, so this first render trapped.
#[test]
fn a_cancelled_turn_does_not_brick_the_ui_world() {
    let handle = load("ui-after-cancel");
    assert!(
        matches!(handle.render("panel"), Ok(Some(_))),
        "the panel paints before the cancel"
    );
    handle.interrupt();
    match handle.render("panel") {
        Ok(Some(tree)) => assert!(
            !tree.nodes.is_empty(),
            "the frame arrives with its widgets: {tree:?}"
        ),
        Ok(None) => panic!("a declared region that painted before must still paint"),
        Err(err) => panic!("a cancelled turn must not brick the ui world: {err}"),
    }
    // Twice, because the first render after the cancel is the one the latch
    // caught and the second is what proves the scope did not leave a mark.
    assert!(
        matches!(handle.render("status-line"), Ok(Some(_))),
        "and the frame after that paints too"
    );
    assert_eq!(handle.live_scopes(), 0, "no render is left holding a scope");
}

// Verifies: gh #627 - **a slash command still runs after a cancel.** A command is
// dispatched on the input editor's thread, out of any turn; a cancel about a turn
// has nothing to say about it. The command world went through the same `arm()` as
// everything else, which is why it trapped too.
#[test]
fn a_cancelled_turn_leaves_slash_commands_working() {
    let handle = load("command-after-cancel");
    let before = handle.invoke_command("conformance", "probe");
    assert!(before.is_ok(), "the command runs before the cancel");
    handle.interrupt();
    let after = handle.invoke_command("conformance", "probe");
    assert!(
        after.is_ok(),
        "a cancelled turn must not brick slash commands: {after:?}"
    );
}

// Verifies: gh #627 - **an inbound `serve-http` request still answers after a
// cancel.** The listener is not part of a turn at all: it is the host calling
// *in* from another thread, and the issue's symptom was a browser getting HTTP
// 500 on every request until the user typed a new message.
#[test]
fn serve_http_still_answers_after_a_cancel() {
    use lca_protocol::http::HttpRequest;
    let handle = load("serve-http-after-cancel");
    let session = "conformance-session";
    let mount = handle
        .serve_http_mount(session)
        .expect("the fixture mounts");
    let base_url = format!("http://127.0.0.1:8080/{session}/conformance/");
    let request = |path: &str| HttpRequest {
        method: "GET".to_string(),
        path: path.to_string(),
        query: String::new(),
        headers: vec![("host".to_string(), "127.0.0.1:8080".to_string())],
        body: Vec::new(),
    };
    mount
        .answer(&base_url, request(conformance::SERVE_HTTP_PREFIX_PATH))
        .expect("the probe answers before the cancel");

    handle.interrupt();
    let answer = mount
        .answer(&base_url, request(conformance::SERVE_HTTP_PREFIX_PATH))
        .expect("a cancelled turn must not turn an inbound request into a 500");
    assert_eq!(answer.status, 200, "and it is the probe's real answer");
}

// Verifies: gh #627's anti-regression half - **a cancel still traps a call that is
// running**, and still counts the trap (FR-CONC-1, gh #190). Scope-per-call must
// not become "a cancel traps nothing": the guest is inside the call when the
// cancel arrives, so the epoch bump reaches it through its own scope's deadline
// callback.
#[test]
fn a_cancel_still_traps_a_call_that_is_running() {
    let handle = load("traps-running");
    let traps_before = handle.interrupt_traps();
    let worker = {
        let handle = Arc::clone(&handle);
        std::thread::spawn(move || handle.execute(&call("loop")))
    };
    assert!(
        wait_in_flight(&handle),
        "the call reached the guest within 30 s (the handshake is what makes the \
         cancel land while the guest is running)"
    );
    handle.interrupt();
    let outcome = worker.join().expect("the call returns");
    let error = outcome.expect_err("a trapped call cannot report success");
    assert!(
        error.to_string().contains("call cancelled"),
        "the call reports the cancellation: {error}"
    );
    assert!(
        handle.interrupt_traps() > traps_before,
        "and the host counted the epoch trap (before {traps_before}, after {})",
        handle.interrupt_traps()
    );
    assert_eq!(
        handle.live_scopes(),
        0,
        "the trap finished the call's scope"
    );
}

// Verifies: gh #627 - **the deadline a call installs comes from the epoch the
// call saw.** The scope records the engine epoch at checkout and the deadline is
// installed as `that + 1`, which is why a bump that happened *before* the call
// cannot reach it. The arithmetic is what makes "a world that starts after the
// cancel starts clean" a property rather than a hope, so the row reads the two
// numbers instead of timing anything.
#[test]
fn the_deadline_is_installed_from_the_epoch_the_scope_saw() {
    let handle = load("epoch-arithmetic");
    handle.execute(&call("ok")).expect("warm");
    let before = handle.epoch();
    handle.execute(&call("ok")).expect("counts one call");
    assert_eq!(
        handle.last_armed_epoch(),
        before,
        "the checkout recorded the epoch it found, not one it moved"
    );

    // A cancel with a call running bumps the epoch **once**, after marking the
    // scope: the record and the mark are two halves of one statement.
    let traps_before = handle.interrupt_traps();
    let worker = {
        let handle = Arc::clone(&handle);
        std::thread::spawn(move || handle.execute(&call("loop")))
    };
    assert!(wait_in_flight(&handle), "the call is running");
    let armed = handle.last_armed_epoch();
    handle.interrupt();
    let _ = worker.join().expect("the call returns");
    assert!(
        handle.epoch() > armed,
        "the cancel bumped past the epoch the call armed against"
    );
    assert!(
        handle.interrupt_traps() > traps_before,
        "and that is what trapped it"
    );
}

// Verifies: gh #627 - **a cancel with nothing running does not bump the epoch at
// all.** The old `arm()` bumped on behalf of the stale latch, and that bump is
// precisely what trapped the next checkout of every world. With scopes there is
// nothing to bump for: no live turn call, no bump - so the arithmetic cannot
// reach a call that has not started.
#[test]
fn a_cancel_with_nothing_running_does_not_bump_the_epoch() {
    let handle = load("idle-cancel-epoch");
    handle.execute(&call("ok")).expect("warm");
    let before = handle.epoch();
    assert_eq!(handle.live_scopes(), 0, "nothing is running");
    handle.interrupt();
    assert_eq!(
        handle.epoch(),
        before,
        "a cancel with no live turn call bumps nothing"
    );
    // An out-of-turn call runs straight away (the cancel is about the turn), and
    // a turn call runs once the boundary has been crossed - which is the product's
    // own order: `turn_started()` then the turn's first call.
    assert!(
        matches!(handle.render("panel"), Ok(Some(_))),
        "an out-of-turn render runs"
    );
    handle.turn_started();
    assert!(
        handle.execute(&call("ok")).is_ok(),
        "and the next turn's call runs"
    );
}
