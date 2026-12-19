//! Gh #637 items 2 and 4: a login attempt that was abandoned must not answer a
//! live one, and a step must apply to the surface it owns.
//!
//! Item 2's defect: three writers (`login_apply`'s `Step::Submit` thread,
//! `spawn_identity_login`, `/model`'s endpoint consent) assigned the shared
//! `login_pending` slot directly, with no generation. So
//! `/<provider>.login` -> `Esc` -> `/login` could land the first attempt's late
//! error - or its modal - on top of the second, and `login_options` clearing
//! `login_cancelled = false` made the stale result read as live. Every writer
//! now carries a [`PendingStep`] ticket, and a cancel both bumps the generation
//! and clears a step that already landed.
//!
//! Item 4's defect: `apply_login_next` cleared only `login_waiting`, so a step
//! could land on a `picker` from another attempt or stack `secret` + `grant`,
//! while the trail was spilled. Every step now closes the surfaces it does not
//! own; only an ending step spills the trail, and a continuation keeps it.
//!
//! Verifies: gh #637 (items 2 and 4), NFR-24.

use crate::state::PickerOption;

use super::*;
use super::{chat, strip};
use crate::state::PickerPrompt;
use crate::state::SecretPrompt;
use crate::state::{GrantPrompt, SwitchPrompt};

/// One picker row, enough to raise the login picker.
fn a_row() -> PickerOption {
    PickerOption {
        provider: "openai-compatible".to_string(),
        id: "openai".to_string(),
        label: "OpenAI".to_string(),
        hint: "api.openai.com".to_string(),
        auth_type: "API key".to_string(),
        credential: crate::state::CredentialStatus::NotConfigured,
    }
}

/// The whole modal as plain text.
fn frame(chat: &mut Chat, width: u16, height: u16) -> String {
    strip(&chat.viewport(width, height, 0)).join("\n")
}

// Verifies: gh #637 item 4 - **a step landing while another login surface is
// open closes it.** The reachable sequence the issue names: `/usage` (an async
// `PendingStep`) then `/login` (the picker), then the first answer arrives. The
// generation gate drops that answer in the host (row
// `a_cancelled_login_attempt_cannot_pop_its_error`); this row pins the
// interface's own rule for the case that reaches it anyway.
//
// Mutation: dropping `close_login_surfaces` from `apply_login_next` leaves the
// picker open and reddens this row.
#[test]
fn a_pending_step_does_not_land_in_another_modal() {
    let mut chat = chat();
    chat.apply_login_next(LoginNext::Picker {
        options: vec![a_row()],
    });
    assert!(
        chat.world.overlays.has::<PickerPrompt>(),
        "`/login` opened its picker"
    );

    // A step from the older attempt lands (`/usage`'s answer, say).
    chat.apply_login_next(LoginNext::Message("usage: 42% of 1M tokens".to_string()));

    assert!(
        !chat.world.overlays.has::<PickerPrompt>(),
        "the picker is not the surface this step owns, so it is closed"
    );
    assert!(
        !chat.world.overlays.has::<SecretPrompt>(),
        "and no other login surface stacks"
    );
    assert!(!chat.world.overlays.has::<GrantPrompt>());
    assert!(!chat.world.overlays.has::<SwitchPrompt>());
    assert!(!chat.world.overlays.has::<String>());
    // The trail: **replaced, not preserved** - a `Message` ends the flow, so
    // what happened is spilled to the transcript and the modal's list is
    // cleared. A continuation (below) keeps it.
    assert!(
        chat.world.login_history.is_empty(),
        "an ending step spills the trail rather than leaving it in a modal"
    );
    let screen = frame(&mut chat, 100, 30);
    assert!(
        screen.contains("usage: 42% of 1M tokens"),
        "the step's message reached the transcript: {screen}"
    );
}

// Verifies: gh #637 item 4 - **a `grant` does not stack on the picker that
// opened it.** The issue words this as `secret` + `grant`; the reachable pair is
// the picker, because `promote_pending_step` already ends a `Secret` when the
// next step arrives. `picker`/`grant`/`switch_confirm` were the fields the old
// `login_waiting`-only clearing left behind, so a grant could land on a picker
// that was never closed.
//
// Mutation: dropping `state.picker = None` from `close_login_surfaces` reddens
// this row.
#[test]
fn a_grant_does_not_stack_on_the_picker_that_opened_it() {
    let mut chat = chat();
    chat.apply_login_next(LoginNext::Picker {
        options: vec![a_row()],
    });
    assert!(chat.world.overlays.has::<PickerPrompt>());

    chat.apply_login_next(LoginNext::Grant {
        provider: "example".into(),
        host: "llm.example.test".into(),
        prompt: "add it as an ad hoc grant?".into(),
    });

    assert!(
        chat.world.overlays.has::<GrantPrompt>(),
        "the grant owns the screen now"
    );
    assert!(
        !chat.world.overlays.has::<PickerPrompt>(),
        "the picker that opened the flow is closed, not stacked under the grant"
    );
}

// Verifies: gh #637 item 4 - **a continuation keeps the trail.** The inverse of
// the row above, so "close every surface" cannot turn into "lose what the flow
// already collected": the multi-field journey and the manual-callback field are
// continuations, and their history is what the user reads back after a failure
// (gh #398 gap 2).
//
// Mutation: spilling the trail on every step (rather than on an ending one)
// reddens this row.
#[test]
fn a_continuation_keeps_the_trail_and_replaces_only_the_surface() {
    let mut chat = chat();
    chat.apply_login_next(LoginNext::Waiting {
        label: "waiting for browser sign-in… (esc cancels)\n\nhttps://example.test/auth?x=1"
            .to_string(),
    });
    // The manual-callback field is the *same* wait continuing: it replaces the
    // waiting surface, keeps the URL the user is about to paste against, and
    // must not touch the host flow (`cancel_login` would interrupt it).
    chat.apply_login_next(LoginNext::Secret {
        provider: "example".into(),
        label: "Nothing in the browser? Paste the callback URL:".to_string(),
        masked: false,
    });
    assert!(chat.world.overlays.has::<SecretPrompt>());
    assert!(
        !chat.world.overlays.has::<String>(),
        "one surface at a time: the paste field replaced the waiting screen"
    );
    assert!(
        chat.world.auth_url.is_some(),
        "the URL stays the copy target while the user pastes against it"
    );
    assert!(
        !chat.world.login_history.is_empty(),
        "a continuation keeps what the flow already showed"
    );
}

// Verifies: gh #637 item 4 - **a step that ends the flow clears the copy
// target.** `auth_url` left behind hijacks Ctrl+X in every other tab (the leak
// gh #636 §3 named) and would copy a URL nobody is looking at.
//
// Mutation: keeping `auth_url` on a `Message` (the continuation rule applied to
// an ending step) reddens this row.
#[test]
fn an_ending_step_clears_the_sign_in_url() {
    let mut chat = chat();
    chat.apply_login_next(LoginNext::Waiting {
        label: "waiting for browser sign-in…\n\nhttps://example.test/auth?x=1".to_string(),
    });
    assert!(chat.world.auth_url.is_some());
    chat.apply_login_next(LoginNext::Message("signed in".to_string()));
    assert!(
        chat.world.auth_url.is_none(),
        "the flow is over, so the URL is no longer a copy target"
    );
}

// ---------------------------------------------------------------------------
// Gh #398 acceptance 4: credential provenance rows.
// ---------------------------------------------------------------------------

fn picker_with(options: Vec<PickerOption>, chat: &mut Chat) {
    chat.world.overlays.set(PickerPrompt {
        options,
        selected: 0,
    });
}

// Verifies: gh #398 acceptance 4 - `/login` rows name their credential source
// (`✓ env: VAR`, `✓ configured`, unresolved) and warn on cross-type coverage
// (`• API key configured`), with the success/warning/error roles painted. A
// uniform list omits the redundant auth-type badges; a mixed list shows them.
#[test]
fn login_rows_name_their_credential_source_and_cross_type_coverage() {
    use crate::state::CredentialStatus;
    let mut chat = chat();
    chat.set_theme("dark");
    picker_with(
        vec![
            PickerOption {
                provider: "anthropic".into(),
                id: "api-key".into(),
                label: "API key".into(),
                hint: "api.anthropic.com".into(),
                auth_type: "API key".into(),
                credential: CredentialStatus::Configured,
            },
            PickerOption {
                provider: "anthropic".into(),
                id: "subscription".into(),
                label: "Claude subscription".into(),
                hint: "claude.ai".into(),
                auth_type: "subscription".into(),
                credential: CredentialStatus::CoveredBy("API key".into()),
            },
            PickerOption {
                provider: "env-provider".into(),
                id: "key".into(),
                label: "Env provider".into(),
                hint: "api.example.test".into(),
                auth_type: "API key".into(),
                credential: CredentialStatus::Env("OPENAI_API_KEY".into()),
            },
            PickerOption {
                provider: "broken".into(),
                id: "key".into(),
                label: "Broken provider".into(),
                hint: String::new(),
                auth_type: "API key".into(),
                credential: CredentialStatus::Unresolved,
            },
            PickerOption {
                provider: "local".into(),
                id: "local".into(),
                label: "Local".into(),
                hint: String::new(),
                auth_type: "custom".into(),
                credential: CredentialStatus::NotRequired,
            },
        ],
        &mut chat,
    );
    let raw = chat.viewport(100, 40, 0).join("\n");
    let plain = strip(&chat.viewport(100, 40, 0)).join("\n");
    assert!(plain.contains("✓ configured"), "{plain}");
    assert!(plain.contains("✓ env: OPENAI_API_KEY"), "{plain}");
    assert!(plain.contains("• API key configured"), "{plain}");
    assert!(plain.contains("• stored key did not resolve"), "{plain}");
    assert!(!plain.contains("Local") || !plain.contains("Local • not configured"));
    // Mixed list shows the auth-type badges.
    assert!(
        plain.contains("[API key]"),
        "mixed list shows badges: {plain}"
    );
    assert!(plain.contains("[subscription]"), "{plain}");
    // Status categories use the theme's semantic roles.
    assert!(
        raw.contains("38;2;56;190;129"),
        "success role painted: {raw:?}"
    );
    assert!(
        raw.contains("38;2;203;155;49"),
        "warning role painted: {raw:?}"
    );
    assert!(
        raw.contains("38;2;245;119;122"),
        "error role painted: {raw:?}"
    );

    // A uniform list: every row asks for an API key, so no redundant badge.
    picker_with(
        vec![
            PickerOption {
                provider: "a".into(),
                id: "1".into(),
                label: "Provider A".into(),
                hint: "a.test".into(),
                auth_type: "API key".into(),
                credential: CredentialStatus::NotConfigured,
            },
            PickerOption {
                provider: "b".into(),
                id: "2".into(),
                label: "Provider B".into(),
                hint: "b.test".into(),
                auth_type: "API key".into(),
                credential: CredentialStatus::NotConfigured,
            },
        ],
        &mut chat,
    );
    let uniform = strip(&chat.viewport(100, 30, 0)).join("\n");
    assert!(
        !uniform.contains("[API key]"),
        "a uniform list omits the redundant badge: {uniform}"
    );
    assert!(uniform.contains("• not configured"), "{uniform}");
}
