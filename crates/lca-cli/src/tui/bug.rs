//! Gh #411: the host side of the interactive `/bug` summary alternative.
//!
//! The interface owns the questions, the mode choice and the inspection gate;
//! this module owns staging, the zip, and the one model call. The call runs on
//! its own thread (a provider round-trip must never freeze the pane) and uses
//! the session's own completion backend - the same handle `/compact` and
//! `/handoff` call, never a second client. A cancelled generation is dropped
//! before staging, and any staged plan is discarded if cancellation races the
//! model call.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use lca_ui::state::{
    BugDescription, BugInspection, BugResolve, BugSummaryState, CancelBugSummary,
    PollBugSummaryState, StartBugSummary,
};

use super::Ui;

/// Wrap a staged [`crate::bug::Plan`] in the UI's inspection payload: the
/// interface sees only the rendered summary, the destination name, and a
/// boolean callback; the plan stays on this side.
pub(super) fn inspection_from_plan(plan: crate::bug::Plan) -> BugInspection {
    let inspection = plan.inspection();
    let destination = plan.destination().display().to_string();
    let plan = Arc::new(plan);
    let resolve: BugResolve = {
        let plan = plan.clone();
        Arc::new(move |confirmed: bool| {
            if !confirmed {
                crate::bug::discard(&plan);
                return "bug bundle discarded; nothing was written".to_string();
            }
            match crate::bug::write(&plan) {
                Ok(written) => format!(
                    "wrote {} ({}); share it explicitly - nothing was uploaded",
                    written.path.display(),
                    written.scrubbed.summary()
                ),
                Err(err) => format!("bug failed: {err}"),
            }
        })
    };
    BugInspection {
        inspection,
        destination,
        resolve,
    }
}

impl Ui {
    /// Start the model summary for `/bug` (gh #411). `Err` is a refusal the
    /// mode screen shows with the remedy: no model/provider configured, or the
    /// session has nothing to summarize. It never falls back to the transcript.
    pub(super) fn start_bug_summary(&self, description: &BugDescription) -> Result<(), String> {
        let live = crate::lock(&self.live).agent_config.clone();
        let Some(backend) = live.completion_backend.clone() else {
            return Err(
                "cannot summarize instead: no model is configured - run /login to sign in or \
                 /model to pick a model, or include the transcript instead"
                    .to_string(),
            );
        };
        let provider_name = self.live_name();
        if self.registry().provider(&provider_name).is_none() {
            return Err(format!(
                "cannot summarize instead: provider `{provider_name}` is not enabled - run \
                 /login to sign in or `lca ext enable {provider_name}`, or include the \
                 transcript instead"
            ));
        }
        if !crate::provider_ready(&provider_name, &self.data) {
            return Err(format!(
                "cannot summarize instead: no model is available for `{provider_name}` - run \
                 /login to sign in or /model to pick a model, or include the transcript instead"
            ));
        }
        if live.model.trim().is_empty() {
            return Err(
                "cannot summarize instead: no model is selected - run /model to pick a model, \
                 or include the transcript instead"
                    .to_string(),
            );
        }
        let cwd = self.cwd.clone();
        let store = self.store.clone();
        let session = self.session();
        let description = crate::bug::Description {
            what_happened: description.what_happened.clone(),
            expected: description.expected.clone(),
        };
        let state = self.bug_summary_state.clone();
        let generation = self.bug_summary_generation.clone();
        let ticket = generation.fetch_add(1, Ordering::SeqCst) + 1;
        *state.lock().unwrap_or_else(|p| p.into_inner()) = BugSummaryState::Running;
        std::thread::spawn(move || {
            let outcome = (|| -> Result<BugInspection, String> {
                let data = crate::data_dir();
                let summary = crate::bug::summarize_session(
                    &store,
                    &session,
                    &description,
                    Some(backend.as_ref()),
                )?;
                if generation.load(Ordering::SeqCst) != ticket {
                    return Err("bug report cancelled".to_string());
                }
                let plan = crate::bug::stage_summary_session_with(
                    &store,
                    &session,
                    &data,
                    &cwd,
                    &cwd,
                    &description,
                    &summary,
                )?;
                if generation.load(Ordering::SeqCst) != ticket {
                    crate::bug::discard(&plan);
                    return Err("bug report cancelled".to_string());
                }
                Ok(inspection_from_plan(plan))
            })();
            let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
            if generation.load(Ordering::SeqCst) == ticket {
                *guard = BugSummaryState::Done(outcome);
            } else {
                // Cancelled: drop the state without publishing (a staged plan
                // inside `outcome` is discarded by `Plan::drop`).
                drop(guard);
                drop(outcome);
            }
        });
        Ok(())
    }

    /// Poll a background `/bug` summary: `Done` is handed over once, the
    /// `CompactPoll` rule, so a finished summary is posted once.
    pub(super) fn poll_bug_summary(&self) -> BugSummaryState {
        let mut guard = self
            .bug_summary_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.clone() {
            BugSummaryState::Done(result) => {
                *guard = BugSummaryState::Idle;
                BugSummaryState::Done(result)
            }
            ongoing => ongoing,
        }
    }

    /// Cancel a running `/bug` summary (Escape on the wait screen, or a
    /// teardown). Bumping the generation makes the worker drop its result and
    /// discard anything it staged after the cancellation.
    pub(super) fn cancel_bug_summary(&self) {
        self.bug_summary_generation.fetch_add(1, Ordering::SeqCst);
        *self
            .bug_summary_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = BugSummaryState::Idle;
    }

    /// The three hooks the interface holds for the summary alternative.
    pub(super) fn bug_summary_hooks(
        self: &Arc<Self>,
    ) -> (StartBugSummary, PollBugSummaryState, CancelBugSummary) {
        let start = self.clone();
        let poll = self.clone();
        let cancel = self.clone();
        (
            Arc::new(move |description: &BugDescription| start.start_bug_summary(description)),
            Arc::new(move || poll.poll_bug_summary()),
            Arc::new(move || cancel.cancel_bug_summary()),
        )
    }
}
