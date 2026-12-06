//! The host'"'"'s own prompt surfaces: what the CLI answers when *it* needs to ask.
//!
//! Split from `tui/mod.rs` at gate 11'"'"'s 1,200-line ceiling (gh #543). Two types
//! live here and they are the same subject: the CLI asks through the interface
//! when no turn owns the keyboard. `SessionPrompt` carries a permission decision
//! (gh #31 review), `SessionDialogs` carries the four dialog shapes
//! (gh #124) - and both answer the denied value when the loop is gone, which is
//! the honesty the headless contract (gh #124) shares.
//!
//! This is *not* the same subject as `hooks.rs`'"'"'s extension-dialog prompters,
//! which the gh #543 brief proposed splitting out: those live in
//! `lca_permissions::DialogPrompt` impls on the **host** side and are reached
//! through `UiHooks`, while these are the CLI'"'"'s own session-lifetime senders.
//! Two different questions, two files - and `session_hooks.rs` (the session list /
//! switch / fork builders) is a third subject again, already separated.
//!
//! `SessionPrompt` stays `pub(super)` and `SessionDialogs`'"'"'s methods keep their
//! reach, so `commands.rs`'"'"'s `super::SessionPrompt` and `Ui::new`'"'"'s construction
//! still compile unchanged.

use std::sync::{Arc, Mutex};

use lca_permissions::{Decision, PermissionPrompt, ProposalDiff};

/// The prompt the host's own consent asks through when no turn is running:
/// it sends the request into the interface's session channel and waits for
/// the answer, exactly as a turn's prompt does, so the *same*
/// [`crate::net_consent::endpoint_consent`] seam works before `/model`'s
/// live discovery (gh #31 review; gh #29's rule that every live request
/// to a profile endpoint is consented first). With no channel yet - before
/// `run` starts - it denies, which is the honest answer with nobody to ask.
pub(super) struct SessionPrompt {
    // `pub(in crate::tui)`: exactly the reach a private field of `tui/mod.rs`
    // had - `commands.rs` and `Ui::new` construct it, nothing outside `tui` does.
    pub(super) slot: Arc<Mutex<Option<std::sync::mpsc::SyncSender<lca_ui::PromptRequest>>>>,
}

impl PermissionPrompt for SessionPrompt {
    fn ask(&mut self, action: &lca_permissions::Action) -> Decision {
        self.ask_annotated(action, None)
    }

    /// #78: tool hints ride to the prompt surface; the decision path
    /// never reads them.
    fn ask_annotated(
        &mut self,
        action: &lca_permissions::Action,
        annotations: Option<&lca_protocol::ToolAnnotations>,
    ) -> Decision {
        self.ask_until(action, annotations, None)
    }

    /// Gh #634: the host's own consent is asked on this same modal, so a caller
    /// with a deadline (a timed tool reaching an ungranted host) must have it
    /// honoured here too; otherwise the wait outlives the call that asked.
    fn ask_until(
        &mut self,
        action: &lca_permissions::Action,
        annotations: Option<&lca_protocol::ToolAnnotations>,
        deadline: Option<std::time::Instant>,
    ) -> Decision {
        let Some(sender) = self
            .slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        else {
            return Decision::Denied;
        };
        let (respond, response) = std::sync::mpsc::sync_channel(1);
        if sender
            .send(lca_ui::PromptRequest {
                action: action.display_annotated(annotations),
                respond,
                ask_deadline: deadline,
            })
            .is_err()
        {
            return Decision::Denied;
        }
        wait_for_answer_until(&response, &lca_tools::CancelFlag::default(), deadline)
            .unwrap_or(Decision::Denied)
    }

    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

/// The session-lifetime dialog bridge (gh #124): `SharedDialogs` routes
/// here, and each question rendezvous with the TUI loop over
/// `dialog_slot`. A dead loop answers the denied values, exactly like
/// [`SessionPrompt`] denies a dead prompt.
pub(super) struct SessionDialogs {
    pub(super) slot: Arc<Mutex<Option<std::sync::mpsc::SyncSender<lca_ui::DialogExchange>>>>,
    /// Cancelled by the interface's teardown (gh #635).
    pub(super) shutdown: lca_tools::CancelFlag,
}

impl SessionDialogs {
    /// Ask one question: send the exchange, wait for the answer, and map
    /// a dead loop to `denied`.
    fn ask(&mut self, dialog: lca_protocol::UiDialog) -> lca_protocol::DialogAnswer {
        // Decided up front: both dead-loop paths below answer this.
        let denied = denied_answer(&dialog);
        let Some(sender) = self
            .slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        else {
            return denied;
        };
        let (respond, response) = std::sync::mpsc::sync_channel(1);
        if sender
            .send(lca_ui::DialogExchange { dialog, respond })
            .is_err()
        {
            return denied;
        }
        wait_for_answer(&response, &self.shutdown).unwrap_or(denied)
    }
}

/// Wait for a modal answer, giving up when the interface is going away
/// (gh #635).
///
/// The shipped wait was a bare `recv()`. A teardown that joins a worker blocked
/// here deadlocks: the only thread that could answer is the one joining. The
/// poll is 50 ms - imperceptible to a human deciding, and short enough that a
/// `SIGHUP` with a modal open exits at once. `None` means "cancelled".
pub(super) fn wait_for_answer<T>(
    response: &std::sync::mpsc::Receiver<T>,
    shutdown: &lca_tools::CancelFlag,
) -> Option<T> {
    wait_for_answer_until(response, shutdown, None)
}

/// The same wait, also giving up at the **asker's** deadline (gh #634).
///
/// A call that bounds its own work (a tool with a timeout) must not leave this
/// wait holding the prompt's lock for the rest of the session; past its deadline
/// the answer it would receive has no reader left. `None` means "cancelled or
/// given up", which both callers answer `Denied` - the decision the worker
/// records.
///
/// The poll is the same 50 ms: at most one poll interval of lateness, which is
/// what lets a timed-out caller wait a bounded moment for this thread to unwind
/// and release the prompt.
pub(super) fn wait_for_answer_until<T>(
    response: &std::sync::mpsc::Receiver<T>,
    shutdown: &lca_tools::CancelFlag,
    deadline: Option<std::time::Instant>,
) -> Option<T> {
    loop {
        if shutdown.is_cancelled() || deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            return None;
        }
        match response.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(answer) => return Some(answer),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// The denied value for one question (gh #124's headless contract,
/// shared with the dead-loop path above).
fn denied_answer(dialog: &lca_protocol::UiDialog) -> lca_protocol::DialogAnswer {
    match dialog {
        lca_protocol::UiDialog::Confirm { .. } => lca_protocol::DialogAnswer::Confirm(false),
        lca_protocol::UiDialog::Select { .. } => lca_protocol::DialogAnswer::Select(None),
        lca_protocol::UiDialog::Input { .. } => lca_protocol::DialogAnswer::Input(None),
        lca_protocol::UiDialog::Notify { .. } => lca_protocol::DialogAnswer::Notify,
        lca_protocol::UiDialog::Questionnaire { .. } => {
            lca_protocol::DialogAnswer::Questionnaire(None)
        }
    }
}

impl lca_permissions::DialogPrompt for SessionDialogs {
    fn confirm(&mut self, title: &str, message: &str) -> bool {
        matches!(
            self.ask(lca_protocol::UiDialog::Confirm {
                title: title.to_string(),
                message: message.to_string(),
            }),
            lca_protocol::DialogAnswer::Confirm(true)
        )
    }

    fn select(&mut self, title: &str, options: &[String]) -> Option<String> {
        match self.ask(lca_protocol::UiDialog::Select {
            title: title.to_string(),
            options: options.to_vec(),
        }) {
            lca_protocol::DialogAnswer::Select(choice) => choice,
            _ => None,
        }
    }

    fn input(&mut self, label: &str, placeholder: Option<&str>) -> Option<String> {
        match self.ask(lca_protocol::UiDialog::Input {
            label: label.to_string(),
            placeholder: placeholder.map(str::to_string),
        }) {
            lca_protocol::DialogAnswer::Input(text) => text,
            _ => None,
        }
    }

    fn notify(&mut self, message: &str, level: &str) {
        let _ = self.ask(lca_protocol::UiDialog::Notify {
            message: message.to_string(),
            level: level.to_string(),
        });
    }

    /// A tabbed questionnaire (gh #407): one modal, one submit, and the
    /// answers in the asker's order. A dead loop answers the denied value
    /// (`None`), like every other dialog here.
    fn questionnaire(
        &mut self,
        title: &str,
        questions: &[lca_permissions::Question],
    ) -> Option<Vec<lca_permissions::Answer>> {
        match self.ask(lca_protocol::UiDialog::Questionnaire {
            title: title.to_string(),
            questions: questions
                .iter()
                .map(|question| lca_protocol::UiQuestion {
                    header: question.header.clone(),
                    prompt: question.prompt.clone(),
                    options: question.options.clone(),
                    multiple: question.multiple,
                })
                .collect(),
        }) {
            lca_protocol::DialogAnswer::Questionnaire(answers) => answers.map(|answers| {
                answers
                    .into_iter()
                    .map(|answer| lca_permissions::Answer {
                        header: answer.header,
                        picks: answer
                            .picks
                            .into_iter()
                            .map(|pick| lca_permissions::AnswerPick {
                                text: pick.text,
                                custom: pick.custom,
                            })
                            .collect(),
                    })
                    .collect()
            }),
            _ => None,
        }
    }
}
