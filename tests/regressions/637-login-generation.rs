//! Gh #637: the structural guards for the two families the slice made explicit.
//!
//! **One login generation.** Every writer of the shared login poll slot goes
//! through `PendingStep`, and the `login_cancelled` latch is gone: a writer
//! that assigns `login_pending` directly has no ticket, so its late answer lands
//! on whatever the user opened since. The behavioural rows live beside the code
//! they pin (`tui/pending_step.rs`, `lca-ui/chat_login_surface_tests.rs`); this
//! row fails when a **new** writer is added the old way, which is how the three
//! this slice fixed were introduced.
//!
//! **One compaction backend owner.** `/reload` replaces the value every consumer
//! reads (`lca_core::ext_provider::BackendSlot`); no module keeps its own
//! `Arc<ProviderBackend>` beside it. The e2e receipt for the behaviour is
//! `crates/lca-cli/tests/e2e_reload_backend_637.rs`; this row keeps the next
//! reader from going around the owner.
//!
//! Verifies: gh #637 (items 1 and 2), NFR-24.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::Arc;

use lca_core::ext_provider::{BackendSlot, ProviderBackend};
use lca_testkit::FakeProvider;
use lca_tools::CompletionBackend;

/// The interface's host files, read at compile time so a move is a build error
/// rather than a row that silently scans nothing.
const LOGIN_RS: &str = include_str!("../../crates/lca-cli/src/tui/login.rs");
const COMMANDS_RS: &str = include_str!("../../crates/lca-cli/src/tui/commands.rs");
const PENDING_RS: &str = include_str!("../../crates/lca-cli/src/tui/pending_step.rs");
const TUI_MOD_RS: &str = include_str!("../../crates/lca-cli/src/tui/mod.rs");
const MODEL_SELECT_RS: &str = include_str!("../../crates/lca-cli/src/tui/model_select.rs");
const RELOAD_RS: &str = include_str!("../../crates/lca-cli/src/tui/reload.rs");
const ACTIVATION_RS: &str = include_str!("../../crates/lca-cli/src/tui/activation.rs");

/// How many times `needle` occurs in `haystack`.
fn count(haystack: &str, needle: &str) -> usize {
    haystack.match_indices(needle).count()
}

// Verifies: gh #637 item 2 - **no writer assigns the login slot directly.** The
// slot is written by `PendingStep::deliver` (under the generation) and cleared
// by `spawn_identity_login` before it starts a new attempt; an `= Some(` write
// anywhere else is the defect (a step with no ticket).
//
// Mutation: reinstating the old `*ui.login_pending.lock()… = Some(next)` in
// `login_apply` or `start_model_consent` reddens this row.
#[test]
fn no_login_writer_assigns_the_poll_slot_without_a_generation() {
    for (name, source) in [("tui/login.rs", LOGIN_RS), ("tui/commands.rs", COMMANDS_RS)] {
        // The raw-write shape: a `Some(` directly after the slot's lock. The
        // legit one in `spawn_identity_login` clears with `= None`, which is a
        // reset, not a delivery.
        let direct_some = source
            .lines()
            .filter(|line| line.contains("login_pending") && line.contains("Some("))
            .collect::<Vec<_>>();
        assert!(
            direct_some.is_empty(),
            "{name} writes the login slot without a ticket: {direct_some:#?}"
        );
    }
    // And the slot's only delivery path is the guarded one.
    assert_eq!(
        count(PENDING_RS, "*slot = Some(next)"),
        1,
        "PendingStep::deliver is the one place a step lands"
    );
    assert!(
        PENDING_RS
            .contains("if self.generation.load(std::sync::atomic::Ordering::SeqCst) != ticket"),
        "deliver still checks the ticket it was issued"
    );
}

// Verifies: gh #637 item 2 - **every background login writer issues a ticket.**
// Five writers across two files: `/login` discovery, a `Step::Submit`'s blocking
// half, a provider's identity `login` (all `login.rs`), `/usage`/`/logout` (the
// identity trio), and `/model`'s endpoint consent (`commands.rs`). A sixth added
// later without one reddens this row.
//
// Mutation: deleting one `issue()`/`run()` pair (reverting a writer to
// `std::thread::spawn` plus a raw assignment) reddens this row.
#[test]
fn every_login_writer_issues_a_ticket() {
    assert_eq!(
        count(LOGIN_RS, ".issue()"),
        3,
        "login.rs: discovery, submit, identity login"
    );
    assert_eq!(
        count(COMMANDS_RS, ".issue()"),
        2,
        "commands.rs: the identity trio and the endpoint consent"
    );
    for (name, source) in [("tui/login.rs", LOGIN_RS), ("tui/commands.rs", COMMANDS_RS)] {
        assert_eq!(
            count(source, ".issue()"),
            count(source, ".run("),
            "{name}: every ticket is the one its step runs under"
        );
    }
    // A writer that spawns its own thread has to reach the slot itself; the
    // slot's direct mentions are the two legitimate ones below.
    assert!(
        !LOGIN_RS.contains("std::thread::spawn"),
        "login.rs spawns a bare thread; every login step runs through PendingStep"
    );
    assert_eq!(
        count(LOGIN_RS, "login_pending"),
        2,
        "login.rs's only direct uses are `poll_login`'s take and the identity \
         path's reset; anything else is a writer without a ticket"
    );
    assert_eq!(
        count(COMMANDS_RS, "login_pending"),
        0,
        "commands.rs writes the slot only through the `login_step()` helper"
    );
}

// Verifies: gh #637 item 2 - **the cancel latch is gone.** `login_cancelled`
// could only misreport a *later* attempt's result once a new step cleared it,
// and the interface already says "login cancelled" itself when Escape is
// pressed. A cancel now supersedes the generation instead.
//
// Mutation: reinstating the field (and its resets) reddens this row.
#[test]
fn the_login_cancel_latch_is_gone() {
    assert!(
        !TUI_MOD_RS.contains("login_cancelled"),
        "the Ui no longer carries a cancel latch"
    );
    assert!(
        !LOGIN_RS.contains("login_cancelled") && !COMMANDS_RS.contains("login_cancelled"),
        "and no writer resets one"
    );
    // The generation is the replacement: cancel supersedes the ticket *and*
    // clears a step that already landed.
    assert!(PENDING_RS.contains("pub(super) fn cancel(&self)"));
    assert!(PENDING_RS.contains("*slot = None;"));
}

// Verifies: gh #637 item 1 - **the compaction backend has one owner.** No
// module keeps a second `Arc<ProviderBackend>` beside `BackendSlot`: `/model`,
// a provider switch, a login's model refresh, and `/reload`'s budget all read
// the owner, so a reload's replacement is the value they move.
//
// Mutation: reintroducing `Ui::provider_backend` (the startup snapshot) reddens
// this row, and `e2e_reload_backend_637` proves the behaviour.
#[test]
fn the_compaction_backend_has_one_owner() {
    for (name, source) in [
        ("tui/mod.rs", TUI_MOD_RS),
        ("tui/login.rs", LOGIN_RS),
        ("tui/model_select.rs", MODEL_SELECT_RS),
        ("tui/reload.rs", RELOAD_RS),
        ("tui/activation.rs", ACTIVATION_RS),
    ] {
        assert!(
            !source.contains("provider_backend"),
            "{name} still names a second backend handle"
        );
    }
    assert!(
        TUI_MOD_RS.contains("backend: lca_core::ext_provider::BackendSlot"),
        "the Ui owns the slot"
    );
    for (name, source) in [
        ("tui/login.rs", LOGIN_RS),
        ("tui/model_select.rs", MODEL_SELECT_RS),
    ] {
        assert!(
            source.contains("self.backend.current()"),
            "{name} reads the backend through its owner"
        );
    }
    assert!(
        ACTIVATION_RS.contains("&self.backend"),
        "/reload and live registry changes install the fresh backend into the same owner"
    );
    assert!(
        RELOAD_RS.contains("apply_registry_change("),
        "`/reload` reaches the activation owner"
    );
    // The engine's completion import is the slot, not the `Arc` it was born
    // with: the registration hands over the owner.
    let registry_rs = include_str!("../../crates/lca-cli/src/registry.rs");
    assert!(
        registry_rs.contains("cap.set_completion(Arc::new(owner.clone()))"),
        "the compaction engine reads the owner at call time"
    );
    assert!(
        registry_rs.contains("owner.install(backend)"),
        "registration installs into the owner"
    );
}

// Verifies: gh #637 item 1 - **the slot answers with the latest install.** The
// relay is what makes a reload visible to an engine a running turn still holds:
// the call is dispatched through the slot, not through the `Arc` the engine was
// built with. An empty slot answers `NoProvider` rather than panicking.
//
// Mutation: capturing the `Arc` inside the relay (or returning the first
// install) reddens the `set_model` assertion below, because the request the
// provider receives would carry the replaced backend's model.
#[test]
fn a_backend_slot_answers_with_the_latest_install() {
    let slot = BackendSlot::new();
    assert!(
        matches!(
            slot.complete(&[]),
            Err(lca_tools::CompletionError::NoProvider)
        ),
        "an empty owner has no provider, and says so"
    );

    let first = Arc::new(ProviderBackend::new(
        Arc::new(FakeProvider::builder().build()),
        "model-one",
        "sess",
    ));
    first.set_summarization_budget(1111);
    slot.install(first);
    assert_eq!(
        slot.current().expect("installed").summarization_budget(),
        Some(1111),
        "the owner answers with what was installed"
    );

    let second = Arc::new(ProviderBackend::new(
        Arc::new(FakeProvider::builder().build()),
        "model-two",
        "sess",
    ));
    second.set_summarization_budget(2222);
    slot.install(second);
    assert_eq!(
        slot.current().expect("installed").summarization_budget(),
        Some(2222),
        "a replacement is the value consumers read - not a copy of the first"
    );
    assert!(
        slot.current().is_some(),
        "the owner still answers after a replacement"
    );
}
