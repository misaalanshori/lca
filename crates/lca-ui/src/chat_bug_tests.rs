//! The interactive `/bug` flow (gh #411): description inputs, the
//! transcript/summarize-instead choice, the background summary wait, and the
//! inspection gate.
//!
//! These rows drive the whole flow through the host hooks and assert what the
//! pane shows and which seam each key reaches. The bundle's own scrubbing,
//! summary staging and on-disk Escape guarantees are pinned beside the bundle in
//! `crates/lca-cli/src/bug.rs` and `tests/regressions/411-bug-bundle-redaction.rs`.

use crate::chat::tests_support::chat;
use crate::state::{BugDescription, BugInspection, BugReview, BugStep, BugSummaryState};
use std::sync::{Arc, Mutex};

fn strip(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .map(|line| lca_tui::engine::text::strip_terminal_sequences(line))
        .collect()
}

/// A staged bundle whose resolve records what it was told and returns a notice.
fn staged_bug(confirmed: Arc<Mutex<Option<bool>>>) -> BugInspection {
    BugInspection {
        inspection: "This bundle will contain:\n  session.jsonl      412 bytes\n\
                     session records: 1\nstaged at: /tmp/lca-bug-stage-1\n\
                     scrubbed 1 API key\n"
            .to_string(),
        destination: "/tmp/lca-bug-abc.zip".to_string(),
        resolve: Arc::new(move |yes: bool| {
            *confirmed.lock().unwrap_or_else(|p| p.into_inner()) = Some(yes);
            if yes {
                "wrote /tmp/lca-bug-abc.zip (scrubbed 1 API key)".to_string()
            } else {
                "bug bundle discarded; nothing was written".to_string()
            }
        }),
    }
}

fn submit(chat: &mut crate::chat::Chat, line: &str) {
    for ch in line.chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
}

/// Advance the open flow from the first question through both answers and the
/// mode screen's transcript choice (Enter), leaving the inspection open.
fn answer_to_inspection(chat: &mut crate::chat::Chat, description: &str, expected: &str) {
    for ch in description.chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
    for ch in expected.chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
    // Mode screen: Enter includes the transcript and stages it.
    chat.handle_key("\r");
}

// Verifies: gh #411 - `/bug` first asks what happened and what was expected,
// shows the mode choice, and stages the bundle only when the user picks the
// transcript; the answers reach the host seam.
#[test]
fn bug_asks_for_a_description_before_inspecting_the_staged_bundle() {
    let mut chat = chat();
    let confirmed = Arc::new(Mutex::new(None));
    let seen = Arc::new(Mutex::new(Vec::<BugDescription>::new()));
    let confirmed_hook = confirmed.clone();
    let seen_hook = seen.clone();
    chat.world.options.hooks.stage_bug = Some(Arc::new(move |description: &BugDescription| {
        seen_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(description.clone());
        Ok(staged_bug(confirmed_hook.clone()))
    }));

    submit(&mut chat, "/bug");
    assert!(
        chat.world.overlays.has::<BugReview>(),
        "the flow opens at the first question"
    );
    assert!(
        seen.lock().unwrap_or_else(|p| p.into_inner()).is_empty(),
        "nothing is staged before the reporter answers"
    );
    let viewport = strip(&chat.viewport(120, 40, 0)).join("\n");
    for fact in [
        "bug report - what happened?",
        "What went wrong?",
        "esc cancels",
    ] {
        assert!(
            viewport.contains(fact),
            "the first screen shows {fact:?}:\n{viewport}"
        );
    }

    for ch in "it broke when I pressed enter".chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
    let viewport = strip(&chat.viewport(120, 40, 0)).join("\n");
    assert!(
        viewport.contains("bug report - what did you expect?")
            && viewport.contains("it broke when I pressed enter"),
        "the second question carries the first answer as context:\n{viewport}"
    );
    for ch in "it should save".chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");

    let viewport = strip(&chat.viewport(120, 40, 0)).join("\n");
    for fact in [
        "include transcript or summarize?",
        "Summarize instead",
        "enter include transcript",
        "s summarize instead",
    ] {
        assert!(
            viewport.contains(fact),
            "the mode screen offers {fact:?}:\n{viewport}"
        );
    }
    assert!(
        seen.lock().unwrap_or_else(|p| p.into_inner()).is_empty(),
        "the mode choice writes nothing yet"
    );

    chat.handle_key("\r");
    let seen = seen.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert_eq!(
        seen,
        vec![BugDescription {
            what_happened: "it broke when I pressed enter".to_string(),
            expected: "it should save".to_string(),
        }],
        "the answers reach the staging seam verbatim"
    );

    let viewport = strip(&chat.viewport(120, 40, 0)).join("\n");
    for fact in [
        "bug bundle - review before sharing",
        "session.jsonl",
        "412 bytes",
        "session records: 1",
        "/tmp/lca-bug-stage-1",
        "scrubbed 1 API key",
        "y write the bundle",
    ] {
        assert!(
            viewport.contains(fact),
            "the inspection shows {fact:?}:\n{viewport}"
        );
    }
    assert!(
        confirmed
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_none(),
        "opening the inspection writes nothing"
    );
}

// Verifies: gh #411 - confirming the inspection writes; the seam decides, and
// its notice lands in the transcript.
#[test]
fn confirming_the_bug_inspection_writes_it() {
    let mut chat = chat();
    let confirmed = Arc::new(Mutex::new(None));
    let hook_confirmed = confirmed.clone();
    chat.world.options.hooks.stage_bug = Some(Arc::new(move |_desc: &BugDescription| {
        Ok(staged_bug(hook_confirmed.clone()))
    }));
    submit(&mut chat, "/bug");
    answer_to_inspection(&mut chat, "it broke", "it worked");
    chat.handle_key("y");
    assert!(
        !chat.world.overlays.has::<BugReview>(),
        "the screen closes on a confirm"
    );
    assert_eq!(
        *confirmed.lock().unwrap_or_else(|p| p.into_inner()),
        Some(true),
        "yes reaches the host seam"
    );
    let viewport = strip(&chat.viewport(120, 40, 0)).join("\n");
    assert!(
        viewport.contains("wrote /tmp/lca-bug-abc.zip"),
        "the seam's notice shows:\n{viewport}"
    );
}

// Verifies: gh #411 - cancelling the inspection routes to the host with `false`
// (which removes the staging directory), and says nothing was written.
#[test]
fn cancelling_the_bug_inspection_writes_nothing() {
    let mut chat = chat();
    let confirmed = Arc::new(Mutex::new(None));
    let hook_confirmed = confirmed.clone();
    chat.world.options.hooks.stage_bug = Some(Arc::new(move |_desc: &BugDescription| {
        Ok(staged_bug(hook_confirmed.clone()))
    }));
    submit(&mut chat, "/bug");
    answer_to_inspection(&mut chat, "it broke", "it worked");
    // The raw ESC byte, not the word: `parse_key` maps the byte.
    chat.handle_key("\x1b");
    assert!(
        !chat.world.overlays.has::<BugReview>(),
        "escape closes the screen"
    );
    assert_eq!(
        *confirmed.lock().unwrap_or_else(|p| p.into_inner()),
        Some(false),
        "escape reaches the host seam as a cancel"
    );
    let viewport = strip(&chat.viewport(120, 40, 0)).join("\n");
    assert!(
        viewport.contains("discarded; nothing was written"),
        "the user is told nothing was written:\n{viewport}"
    );
}

// Verifies: gh #411 - an unrelated key keeps the inspection up; it never guesses
// an answer for the reader.
#[test]
fn an_unrelated_key_keeps_the_inspection_open() {
    let mut chat = chat();
    let confirmed = Arc::new(Mutex::new(None));
    let hook_confirmed = confirmed.clone();
    chat.world.options.hooks.stage_bug = Some(Arc::new(move |_desc: &BugDescription| {
        Ok(staged_bug(hook_confirmed.clone()))
    }));
    submit(&mut chat, "/bug");
    answer_to_inspection(&mut chat, "it broke", "it worked");
    for key in ["a", "down", "left", "enter"] {
        chat.handle_key(key);
        assert!(
            chat.world.overlays.has::<BugReview>(),
            "{key:?} must keep the screen up, not answer for the user"
        );
    }
    assert!(
        confirmed
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_none(),
        "and nothing was decided"
    );
}

// Verifies: gh #411 - the flow holds the busy state at every step: a staged
// bundle or an open question waits on the user, exactly like a permission prompt.
#[test]
fn the_bug_inspection_counts_as_a_blocked_modal() {
    let mut chat = chat();
    let confirmed = Arc::new(Mutex::new(None));
    let hook_confirmed = confirmed.clone();
    chat.world.options.hooks.stage_bug = Some(Arc::new(move |_desc: &BugDescription| {
        Ok(staged_bug(hook_confirmed.clone()))
    }));
    assert!(!crate::status::world_blocked(&chat), "idle before `/bug`");
    submit(&mut chat, "/bug");
    assert!(
        crate::status::world_blocked(&chat),
        "the description question waits on the user"
    );
    answer_to_inspection(&mut chat, "it broke", "it worked");
    assert!(
        crate::status::world_blocked(&chat),
        "the inspection waits on the user"
    );
}

// Verifies: gh #411 - Escape at any step of the `/bug` flow closes it cleanly
// and leaves nothing on disk: the input steps and mode choice never call
// staging, the summary wait cancels its worker, and the inspection gate calls
// `resolve(false)` (the host's eager discard).
#[test]
fn escape_at_any_step_of_bug_leaves_nothing_on_disk() {
    for steps in 0..=2 {
        let mut chat = chat();
        let staged = Arc::new(Mutex::new(0usize));
        let staged_hook = staged.clone();
        chat.world.options.hooks.stage_bug = Some(Arc::new(move |_desc: &BugDescription| {
            *staged_hook.lock().unwrap_or_else(|p| p.into_inner()) += 1;
            Ok(BugInspection {
                inspection: "unused".to_string(),
                destination: "unused".to_string(),
                resolve: Arc::new(|_| String::new()),
            })
        }));
        submit(&mut chat, "/bug");
        for _ in 0..steps {
            chat.handle_key("\r");
        }
        chat.handle_key("\x1b");
        assert!(
            !chat.world.overlays.has::<BugReview>(),
            "step {steps}: Escape closes the whole flow"
        );
        assert_eq!(
            *staged.lock().unwrap_or_else(|p| p.into_inner()),
            0,
            "step {steps}: and stages nothing"
        );
    }

    // Summary wait: Escape cancels the host worker and closes the flow.
    {
        let mut chat = chat();
        chat.world.options.hooks.stage_bug = Some(Arc::new(|_desc: &BugDescription| {
            Ok(staged_bug(Arc::new(Mutex::new(None))))
        }));
        let cancelled = Arc::new(Mutex::new(false));
        let cancelled_hook = cancelled.clone();
        chat.world.options.hooks.start_bug_summary =
            Some(Arc::new(|_description: &BugDescription| Ok(())));
        chat.world.options.hooks.cancel_bug_summary = Some(Arc::new(move || {
            *cancelled_hook.lock().unwrap_or_else(|p| p.into_inner()) = true;
        }));
        submit(&mut chat, "/bug");
        chat.handle_key("\r");
        chat.handle_key("\r");
        chat.handle_key("s");
        chat.handle_key("\x1b");
        assert!(*cancelled.lock().unwrap_or_else(|p| p.into_inner()));
        assert!(!chat.world.overlays.has::<BugReview>());
    }

    // Inspection gate: Escape reaches resolve(false) so staging is discarded.
    {
        let mut chat = chat();
        let confirmed = Arc::new(Mutex::new(None));
        let hook_confirmed = confirmed.clone();
        chat.world.options.hooks.stage_bug = Some(Arc::new(move |_desc: &BugDescription| {
            Ok(staged_bug(hook_confirmed.clone()))
        }));
        submit(&mut chat, "/bug");
        chat.handle_key("\r");
        chat.handle_key("\r");
        chat.handle_key("\r");
        chat.handle_key("\x1b");
        assert_eq!(
            *confirmed.lock().unwrap_or_else(|p| p.into_inner()),
            Some(false),
            "the inspection gate discards the staged copy on Escape"
        );
        assert!(!chat.world.overlays.has::<BugReview>());
    }
}

// Verifies: gh #411 - choosing `s` starts the host worker, paints the wait
// screen, and the poll hands the staged summary bundle to the inspection gate.
#[test]
fn summarizing_starts_the_worker_and_polls_into_the_inspection() {
    let mut chat = chat();
    chat.world.options.hooks.stage_bug = Some(Arc::new(|_desc: &BugDescription| {
        Ok(staged_bug(Arc::new(Mutex::new(None))))
    }));
    let state = Arc::new(Mutex::new(BugSummaryState::Idle));
    let started = Arc::new(Mutex::new(0usize));
    let state_for_start = state.clone();
    let started_hook = started.clone();
    chat.world.options.hooks.start_bug_summary =
        Some(Arc::new(move |_description: &BugDescription| {
            *started_hook.lock().unwrap_or_else(|p| p.into_inner()) += 1;
            *state_for_start.lock().unwrap_or_else(|p| p.into_inner()) = BugSummaryState::Running;
            Ok(())
        }));
    let state_for_poll = state.clone();
    chat.world.options.hooks.poll_bug_summary = Some(Arc::new(move || {
        let mut guard = state_for_poll.lock().unwrap_or_else(|p| p.into_inner());
        match guard.clone() {
            BugSummaryState::Done(result) => {
                *guard = BugSummaryState::Idle;
                BugSummaryState::Done(result)
            }
            other => other,
        }
    }));

    submit(&mut chat, "/bug");
    for ch in "private code".chars() {
        chat.handle_key(&ch.to_string());
    }
    chat.handle_key("\r");
    chat.handle_key("\r");
    chat.handle_key("s");

    assert_eq!(
        *started.lock().unwrap_or_else(|p| p.into_inner()),
        1,
        "the summary worker was started once"
    );
    let viewport = strip(&chat.viewport(120, 40, 0)).join("\n");
    assert!(
        viewport.contains("bug bundle - writing summary") && viewport.contains("only the summary"),
        "the wait screen says what is being sent and bundled:\n{viewport}"
    );
    assert!(!chat.poll_bug_summary(), "running is not a finished state");

    let confirmed = Arc::new(Mutex::new(None));
    *state.lock().unwrap_or_else(|p| p.into_inner()) =
        BugSummaryState::Done(Ok(staged_bug(confirmed.clone())));
    assert!(chat.poll_bug_summary(), "the finished summary repaints");
    let viewport = strip(&chat.viewport(120, 40, 0)).join("\n");
    assert!(
        viewport.contains("bug bundle - review before sharing")
            && viewport.contains("session records: 1"),
        "the summary bundle lands on the same inspection gate:\n{viewport}"
    );
    chat.handle_key("n");
    assert_eq!(
        *confirmed.lock().unwrap_or_else(|p| p.into_inner()),
        Some(false),
        "cancelling the summary inspection discards it"
    );
}

// Verifies: gh #411 - summary start refusal with the full flow.
#[test]
fn a_summary_refusal_keeps_the_mode_screen_and_offers_the_remedy() {
    let mut chat = chat();
    let staged = Arc::new(Mutex::new(0usize));
    let staged_hook = staged.clone();
    chat.world.options.hooks.stage_bug = Some(Arc::new(move |_desc: &BugDescription| {
        *staged_hook.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        Ok(staged_bug(Arc::new(Mutex::new(None))))
    }));
    chat.world.options.hooks.start_bug_summary = Some(Arc::new(|_description: &BugDescription| {
        Err(
            "cannot summarize instead: no model is configured - run /login to sign in or /model \
             to pick a model, or include the transcript instead"
                .to_string(),
        )
    }));

    submit(&mut chat, "/bug");
    chat.handle_key("\r");
    chat.handle_key("\r");
    assert!(
        matches!(
            chat.world.overlays.get::<BugReview>().map(|r| &r.step),
            Some(BugStep::ChooseMode)
        ),
        "the mode screen is still up"
    );
    chat.handle_key("s");
    assert_eq!(
        *staged.lock().unwrap_or_else(|p| p.into_inner()),
        0,
        "the refusal never falls back to staging the transcript"
    );
    let viewport = strip(&chat.viewport(140, 40, 0)).join("\n");
    for fact in [
        "include transcript or summarize?",
        "cannot summarize instead: no model is configured",
        "/login",
        "include the transcript instead",
    ] {
        assert!(
            viewport.contains(fact),
            "the refusal shows {fact:?}:\n{viewport}"
        );
    }
    assert!(matches!(
        chat.world.overlays.get::<BugReview>().map(|r| &r.step),
        Some(BugStep::ChooseMode)
    ));
    let err = chat
        .world
        .overlays
        .get::<BugReview>()
        .and_then(|r| r.error.clone());
    assert!(err.is_some(), "and the refusal is kept on the flow");
}

// Verifies: gh #411 - a summary worker failure returns to the mode screen with
// the error; it never writes a transcript bundle instead.
#[test]
fn a_failed_summary_worker_returns_to_the_mode_screen_with_the_error() {
    let mut chat = chat();
    let staged = Arc::new(Mutex::new(0usize));
    let staged_hook = staged.clone();
    chat.world.options.hooks.stage_bug = Some(Arc::new(move |_desc: &BugDescription| {
        *staged_hook.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        Ok(staged_bug(Arc::new(Mutex::new(None))))
    }));
    chat.world.options.hooks.start_bug_summary =
        Some(Arc::new(|_description: &BugDescription| Ok(())));
    chat.world.options.hooks.poll_bug_summary = Some(Arc::new(|| {
        BugSummaryState::Done(Err(
            "the model call failed: provider down; check /login or /model, or include the \
             transcript instead"
                .to_string(),
        ))
    }));
    submit(&mut chat, "/bug");
    chat.handle_key("\r");
    chat.handle_key("\r");
    chat.handle_key("s");
    assert!(chat.poll_bug_summary());
    let viewport = strip(&chat.viewport(140, 40, 0)).join("\n");
    assert!(
        viewport.contains("include transcript or summarize?")
            && viewport.contains("the model call failed: provider down")
            && viewport.contains("include the transcript instead"),
        "the failure returns to the mode screen with its remedy:\n{viewport}"
    );
    assert_eq!(
        *staged.lock().unwrap_or_else(|p| p.into_inner()),
        0,
        "the failed summary staged nothing and did not fall back to the transcript"
    );
}

// Verifies: gh #411 - Escape during the summary wait cancels the worker and
// closes the flow; a later poll never reopens it.
#[test]
fn escape_during_the_summary_wait_cancels_the_worker() {
    let mut chat = chat();
    chat.world.options.hooks.stage_bug = Some(Arc::new(|_desc: &BugDescription| {
        Ok(staged_bug(Arc::new(Mutex::new(None))))
    }));
    let cancelled = Arc::new(Mutex::new(false));
    let cancelled_hook = cancelled.clone();
    chat.world.options.hooks.start_bug_summary =
        Some(Arc::new(|_description: &BugDescription| Ok(())));
    chat.world.options.hooks.cancel_bug_summary = Some(Arc::new(move || {
        *cancelled_hook.lock().unwrap_or_else(|p| p.into_inner()) = true;
    }));
    chat.world.options.hooks.poll_bug_summary = Some(Arc::new(|| {
        BugSummaryState::Done(Ok(staged_bug(Arc::new(Mutex::new(None)))))
    }));
    submit(&mut chat, "/bug");
    chat.handle_key("\r");
    chat.handle_key("\r");
    chat.handle_key("s");
    chat.handle_key("\x1b");
    assert!(*cancelled.lock().unwrap_or_else(|p| p.into_inner()));
    assert!(!chat.world.overlays.has::<BugReview>());
    assert!(
        !chat.poll_bug_summary(),
        "a closed flow ignores a late summary answer"
    );
}

// Verifies: gh #411 - the description fields take bracketed paste flattened onto
// one line, the same contract every chat input uses.
#[test]
fn a_pasted_description_is_flattened_into_the_single_line_field() {
    let mut chat = chat();
    chat.world.options.hooks.stage_bug = Some(Arc::new(|_desc: &BugDescription| {
        Ok(staged_bug(Arc::new(Mutex::new(None))))
    }));
    submit(&mut chat, "/bug");
    chat.handle_key("\x1b[200~line one\nline two\x1b[201~");
    let review = chat
        .world
        .overlays
        .get::<BugReview>()
        .expect("the flow is open");
    assert_eq!(review.what_happened, "line oneline two");
}
