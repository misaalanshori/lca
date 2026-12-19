//! The interactive `/bug` flow (gh #411): describe, choose transcript or
//! summary, wait for the summary worker, then inspect the staged bundle.
//!
//! One overlay payload ([`BugReview`]) carries every step, so `Escape` has one
//! ladder: an input or the mode choice closes with nothing on disk, the summary
//! wait cancels the host worker, and the inspection gate calls `resolve(false)`
//! so the staged copy is discarded eagerly. The host owns staging and the zip;
//! the interface never sees a secret or a plan.

use super::chat::Chat;
use super::chat_commands::{paste_text, printable};
use crate::state::{Action, BugReview, BugStep, BugSummaryState, sanitize_block};

impl Chat {
    /// The `/bug` flow, while open (gh #411).
    pub(crate) fn handle_bug_review(&mut self, data: &str, key: Option<&str>) -> Option<Action> {
        let mut review = self.world.overlays.take::<BugReview>()?;
        match &mut review.step {
            BugStep::WhatHappened => {
                if key == Some("escape") {
                    self.say("bug report cancelled");
                    return Some(Action::Continue);
                }
                if key == Some("enter") {
                    review.step = BugStep::Expected;
                } else {
                    edit_field(&mut review.what_happened, data, key);
                }
            }
            BugStep::Expected => {
                if key == Some("escape") {
                    self.say("bug report cancelled");
                    return Some(Action::Continue);
                }
                if key == Some("enter") {
                    review.step = BugStep::ChooseMode;
                } else {
                    edit_field(&mut review.expected, data, key);
                }
            }
            BugStep::ChooseMode => match key {
                Some("escape") => {
                    self.say("bug report cancelled");
                    return Some(Action::Continue);
                }
                Some("s") => {
                    let description = review.description();
                    review.error = None;
                    let Some(start) = self.world.options.hooks.start_bug_summary.clone() else {
                        review.error = Some(
                            "summaries are not available in this host; include the transcript instead"
                                .to_string(),
                        );
                        self.world.overlays.set(review);
                        return Some(Action::Continue);
                    };
                    match start(&description) {
                        Ok(()) => review.step = BugStep::Summarizing,
                        Err(reason) => review.error = Some(sanitize_block(&reason)),
                    }
                }
                Some("enter" | "t") => {
                    let description = review.description();
                    let Some(stage) = self.world.options.hooks.stage_bug.clone() else {
                        self.say("bug bundles are not available in this host");
                        return Some(Action::Continue);
                    };
                    match stage(&description) {
                        Ok(inspection) => {
                            review.step = BugStep::Inspecting(inspection);
                            review.error = None;
                        }
                        Err(err) => {
                            self.say(sanitize_block(&err));
                            return Some(Action::Continue);
                        }
                    }
                }
                _ => {}
            },
            BugStep::Summarizing => {
                if key == Some("escape") {
                    if let Some(cancel) = self.world.options.hooks.cancel_bug_summary.clone() {
                        cancel();
                    }
                    self.say("bug report cancelled");
                    return Some(Action::Continue);
                }
                // Every other key is swallowed while the model call runs: the
                // only meaningful action is Escape.
                self.world.overlays.set(review);
                return Some(Action::Continue);
            }
            BugStep::Inspecting(inspection) => match key {
                Some("y" | "Y" | "enter") => {
                    let notice = (inspection.resolve)(true);
                    self.say(sanitize_block(&notice));
                    return Some(Action::Continue);
                }
                Some("n" | "N" | "escape") => {
                    let notice = (inspection.resolve)(false);
                    self.say(sanitize_block(&notice));
                    return Some(Action::Continue);
                }
                // Every other key keeps the screen up: the user is reading it.
                _ => {}
            },
        }
        self.world.overlays.set(review);
        Some(Action::Continue)
    }

    /// Cancel the `/bug` flow from a teardown (tab switch, `/reload`, handoff),
    /// without a transcript notice: an inspecting gate calls `resolve(false)`, a
    /// summary wait cancels its worker, and the input steps have nothing on disk.
    pub(crate) fn abort_bug_review(&self, review: BugReview) {
        match review.step {
            BugStep::Inspecting(inspection) => {
                let _ = (inspection.resolve)(false);
            }
            BugStep::Summarizing => {
                if let Some(cancel) = self.world.options.hooks.cancel_bug_summary.clone() {
                    cancel();
                }
            }
            BugStep::WhatHappened | BugStep::Expected | BugStep::ChooseMode => {}
        }
    }

    /// Poll a background `/bug` summary (gh #411): `Running` keeps the wait
    /// screen, `Done` opens the inspection or returns to the mode screen with
    /// the named failure and remedy. `Done` is consumed on read.
    pub fn poll_bug_summary(&mut self) -> bool {
        if !self
            .world
            .overlays
            .get::<BugReview>()
            .is_some_and(|review| matches!(review.step, BugStep::Summarizing))
        {
            return false;
        }
        let Some(poll) = self.world.options.hooks.poll_bug_summary.clone() else {
            return false;
        };
        match poll() {
            BugSummaryState::Idle | BugSummaryState::Running => false,
            BugSummaryState::Done(result) => {
                let Some(mut review) = self.world.overlays.take::<BugReview>() else {
                    // The flow was closed between the worker's answer and this
                    // tick. Dropping the result drops the staged plan through
                    // `Plan::drop`; nothing is written.
                    return false;
                };
                match result {
                    Ok(inspection) => {
                        review.step = BugStep::Inspecting(inspection);
                        review.error = None;
                    }
                    Err(reason) => {
                        let reason = sanitize_block(&reason);
                        review.step = BugStep::ChooseMode;
                        review.error = Some(reason);
                    }
                }
                self.world.overlays.set(review);
                true
            }
        }
    }
}

/// Edit one plain single-line `/bug` field: bracketed paste first (the same
/// flattening every chat field uses), then backspace, then printable text.
fn edit_field(field: &mut String, data: &str, key: Option<&str>) {
    if let Some(text) = paste_text(data) {
        field.push_str(&text);
        return;
    }
    match key {
        Some("backspace") => {
            field.pop();
        }
        _ => {
            if let Some(text) = printable(data) {
                field.push_str(&text);
            }
        }
    }
}

#[cfg(test)]
#[path = "chat_bug_tests.rs"]
mod tests;
