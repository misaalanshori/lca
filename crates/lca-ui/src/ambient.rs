//! Opt-in ambient signals beyond the tab badge and taskbar spinner (gh #369):
//! the working-title spinner and completion notification text.
//!
//! Both carry **no conversation text**: the title is the existing workspace
//! title plus fixed words, and a notification body is a fixed outcome phrase
//! plus the short session id (with a fixed `/login` or `/compact` remediation
//! when the provider failure maps to one). The error message itself is only
//! classified, never included.

use lca_protocol::{TurnOutcome, is_overflow_error};

/// The application title every notification carries.
pub(crate) const NOTIFICATION_TITLE: &str = "lca";

/// The outcome class a completion notification reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Completion {
    /// The turn finished cleanly.
    Done,
    /// The turn failed with an error the notice cannot narrow to a fixed action.
    Failed,
    /// The turn failed because credentials need a `/login`.
    Auth,
    /// The turn failed because the context overflowed; `/compact` is the action.
    Overflow,
}

/// Classify a settled turn outcome for its badge rest (handled by `last_ok`)
/// and its completion notification.
///
/// A provider error's message is read only to recognise a context overflow
/// through the shared `lca_protocol::is_overflow_error` predicate; the message
/// never enters the notification body.
#[must_use]
pub(crate) fn classify_completion(outcome: &TurnOutcome) -> Completion {
    if outcome.error.is_none() {
        return Completion::Done;
    }
    if outcome.error_class.as_deref() == Some("auth") {
        return Completion::Auth;
    }
    if outcome.error.as_deref().is_some_and(is_overflow_error) {
        return Completion::Overflow;
    }
    Completion::Failed
}

/// The fixed notification body for `outcome` and the short session id, if one
/// is known. Never includes prompt, output, file, or error-message text.
#[must_use]
pub(crate) fn completion_body(outcome: Completion, session_id: Option<&str>) -> String {
    let suffix = session_id
        .map(short_session_id)
        .filter(|short| !short.is_empty())
        .map_or_else(String::new, |short| format!(" — session {short}"));
    match outcome {
        Completion::Done => format!("Turn finished{suffix}"),
        Completion::Failed => format!("Turn failed{suffix}"),
        Completion::Auth => format!("Turn failed: run /login{suffix}"),
        Completion::Overflow => format!("Turn failed: run /compact{suffix}"),
    }
}

/// A short, distinguishing session id: the entropy tail of a real id
/// (`<13-digit ms>-<8 hex>`), capped to eight characters. Tests and short
/// fixture ids pass through unchanged.
#[must_use]
pub(crate) fn short_session_id(id: &str) -> String {
    id.rsplit('-')
        .next()
        .unwrap_or(id)
        .chars()
        .take(8)
        .collect()
}

/// Strip control characters from an OSC payload field so a path or id can
/// never break out of the sequence.
#[must_use]
fn osc_safe(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The idle tab/window title: `lca — <workspace> — <short id>`, or without the
/// id suffix when the host has no session id (an embedder without sessions).
///
/// The workspace path is already the title LCA sets today; the short session
/// id is the one piece added for this cycle (gh #369) so tab bars can tell
/// concurrent windows apart without any conversation text.
#[must_use]
pub(crate) fn idle_title(workspace: &str, session_id: Option<&str>) -> String {
    let short = session_id.map(short_session_id).filter(|id| !id.is_empty());
    let base = osc_safe(&format!("lca — {workspace}"));
    match short {
        Some(id) => format!("{base} — {id}"),
        None => base,
    }
}

/// The working title: `<frame> lca — <workspace> — working…`.
#[must_use]
pub(crate) fn working_title(frame: &str, workspace: &str) -> String {
    if frame.trim().is_empty() {
        osc_safe(&format!("lca — {workspace} — working…"))
    } else {
        osc_safe(&format!("{frame} lca — {workspace} — working…"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lca_protocol::{StopReason, TurnStatus, Usage};

    fn outcome(
        status: TurnStatus,
        stop_reason: StopReason,
        error: Option<&str>,
        error_class: Option<&str>,
    ) -> TurnOutcome {
        TurnOutcome {
            status,
            stop_reason,
            usage: Usage::default(),
            error: error.map(str::to_string),
            error_class: error_class.map(str::to_string),
        }
    }

    // Verifies: gh #369 - the notification body is only outcome + short
    // session id, never the provider error text, and maps auth/overflow to
    // the commands that fix them.
    #[test]
    fn completion_text_is_private_and_maps_remediations() {
        let done = outcome(TurnStatus::Ok, StopReason::Stop, None, None);
        assert_eq!(classify_completion(&done), Completion::Done);
        assert_eq!(
            completion_body(Completion::Done, Some("1792785800000-deadbeef")),
            "Turn finished — session deadbeef"
        );
        let secret = "the API key sk-SECRET-PROVIDER-BODY was rejected";
        let auth = outcome(
            TurnStatus::Error,
            StopReason::Error,
            Some(secret),
            Some("auth"),
        );
        assert_eq!(
            completion_body(classify_completion(&auth), Some("deadbeef")),
            "Turn failed: run /login — session deadbeef"
        );
        let overflow = outcome(
            TurnStatus::Error,
            StopReason::Error,
            Some("prompt is too long: SECRET context words"),
            Some("invalid"),
        );
        assert_eq!(
            completion_body(classify_completion(&overflow), Some("deadbeef")),
            "Turn failed: run /compact — session deadbeef"
        );
        let body = completion_body(classify_completion(&auth), Some("deadbeef"));
        assert!(!body.contains("sk-SECRET") && !body.contains("PROVIDER-BODY"));
        let plain = outcome(
            TurnStatus::Error,
            StopReason::Error,
            Some("provider blew up"),
            Some("transport"),
        );
        assert_eq!(
            completion_body(classify_completion(&plain), None),
            "Turn failed"
        );
    }

    // Verifies: gh #369 - the title carries the workspace and the short
    // session id only, with control characters neutralised.
    #[test]
    fn titles_carry_no_control_bytes_and_keep_the_short_id() {
        assert_eq!(
            idle_title("/work/proj", Some("1792785800000-cafebabe")),
            "lca — /work/proj — cafebabe"
        );
        assert_eq!(idle_title("/work/proj", None), "lca — /work/proj");
        assert_eq!(
            idle_title("/work/\x1b]0;evil\x07", Some("s1")),
            "lca — /work/ ]0;evil  — s1"
        );
        assert_eq!(
            working_title("⠋", "/work/proj"),
            "⠋ lca — /work/proj — working…"
        );
    }
}
