//! Gh #637 item 1: after `/reload`, a `/model` pick must reach the compaction
//! path.
//!
//! The defect: `/reload` built a fresh `ProviderBackend` for the reloaded
//! `CompactionDefault` engine and stored it nowhere the interface could see, so
//! `Ui::provider_backend` kept the startup `Arc`. Every later `/model` moved the
//! dead backend, and `/compact` - which goes through the engine's `completion`
//! import - kept asking the pre-reload provider and model **forever**. The
//! symptom is a summary written by a model the user is no longer using, at a
//! token budget they no longer have.
//!
//! This row asserts the model **on the wire**, not a field: it runs the real
//! binary in a tmux pane against the loopback mock, takes one turn, runs
//! `/reload`, switches model with `/model`, runs `/compact`, and reads the
//! summarization request the mock received. Pre-fix that request carries the
//! startup model and the row fails.
//!
//! Verifies: gh #637, FR-SESS-4 (compaction runs through the session's own
//! model), and `docs/tui.md`'s reload rule: a reload replaces the backend every
//! consumer reads.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

/// The model the session starts on, and the one `/model` switches to. Both are
/// on the mock's `GET /models` list (`zen-free`, `zen-lite`), so the pick
/// resolves from the endpoint's own catalog rather than a literal.
#[cfg(unix)]
const START: &str = "zen-free";
#[cfg(unix)]
const SWITCHED: &str = "zen-lite";

/// The summarization request's parsed body, recognised by the `max_tokens`
/// only a `completion`-capability call carries (a chat turn carries none, and
/// `GET /models` records an empty body).
#[cfg(unix)]
fn summarization(bodies: &[String]) -> serde_json::Value {
    bodies
        .iter()
        .filter_map(|body| serde_json::from_str::<serde_json::Value>(body).ok())
        .find(|value| value.get("max_tokens").is_some())
        .unwrap_or_else(|| panic!("no summarization request reached the mock: {bodies:#?}"))
}

/// Run `/reload` once it is accepted.
///
/// The command refuses while a turn is running (its own rule: a reload must
/// not land between a turn's declare and its dispatch), and the reply paints a
/// moment before the turn really ends - measured in this row's first run, where
/// the first `/reload` answered "a turn is running". So: wait for the idle
/// footer, then retry a bounded number of times rather than racing a flag.
#[cfg(unix)]
fn reload(session: &Tmux) {
    session.wait_for("done", std::time::Duration::from_secs(20));
    for _ in 0..5 {
        session.send(&["/reload", "Enter"]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if session.capture().contains("reloaded:") {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    panic!("`/reload` never reported success:\n{}", session.capture());
}

// Verifies: gh #637 - **`/reload` then `/model` reaches the compaction path.**
// Mutation: dropping the `owner.install(backend)` (or wiring the engine to its
// own `Arc` instead of the slot) reddens this row with `zen-free` in the
// summarization request.
#[cfg(unix)]
#[test]
fn a_reload_then_model_switch_reaches_compaction() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let runtime = rt();
    let mock = runtime.block_on(start_mock(vec![
        // The turn that gives the transcript something to summarize.
        Reply::Sse(sse_text("first reply")),
        // The summarization itself.
        Reply::Sse(sse_text("the summary")),
    ]));
    let sandbox = sandbox("gh637-reload-backend");
    // The endpoint is granted up front, so the turn does not have to wait out
    // FR-UI-18's 30 s auto-approve countdown, and the picker's second row comes
    // from the provider's own stored list - an env-configured session discovers
    // only when no model is configured, so the list is seeded rather than
    // fetched. Both are the documented stores, not a test-only path.
    sandbox.approve_loopback_net(serde_json::json!({}));
    sandbox.write_credentials(
        "openai-compatible",
        serde_json::json!({ "models": format!("{START},{SWITCHED}") }),
    );
    let env = [("OPENAI_MODEL", START)];
    let session = Tmux::new("gh637-reload");
    session.spawn(&sandbox, Some(&mock), true, &env, &[]);
    session.wait_for(
        &format!("openai-compatible/{START}"),
        std::time::Duration::from_secs(30),
    );
    // Gh #444: a prompt sent before the input thread reads is lost invisibly.
    session.wait_for_input_ready(std::time::Duration::from_secs(15));

    session.send(&["say a thing", "Enter"]);
    session.wait_for("first reply", std::time::Duration::from_secs(30));

    // The exact sequence from the report: reload, switch, compact.
    reload(&session);
    session.send(&[&format!("/model {SWITCHED}"), "Enter"]);
    session.wait_for(
        &format!("model for this session: openai-compatible/{SWITCHED}"),
        std::time::Duration::from_secs(15),
    );
    session.send(&["/compact", "Enter"]);
    // Gh #393: the manual summary paints as a folded card.
    session.wait_for("[compaction]", std::time::Duration::from_secs(40));

    let bodies = mock.bodies();
    let request = summarization(&bodies);
    assert_eq!(
        request.get("model").and_then(serde_json::Value::as_str),
        Some(SWITCHED),
        "the compaction summarised with the model the session runs on: {bodies:#?}"
    );
    assert_ne!(
        request.get("model").and_then(serde_json::Value::as_str),
        Some(START),
        "the pre-reload backend is not the one answering (gh #637)"
    );
    session.send(&["/exit", "Enter"]);
}
