//! The turn runner (S1): the worker thread that owns one turn, the event
//! sink that forwards to the interface, and the permission prompt that
//! blocks the worker for a human answer.

use std::sync::Arc;

use lca_core::{Agent, TurnEvent, TurnOutcome, TurnSink, TurnStatus};
use lca_permissions::{Decision, PermissionPrompt, ProposalDiff};
use lca_ui::{PromptRequest, TurnChannels};

use super::Ui;

impl Ui {
    /// The turn runner the interface calls once per submission. Each call
    /// gets a fresh worker thread; the runtime is built there, not on the
    /// interface's thread.
    pub(super) fn turn_runner(self: &Arc<Self>) -> lca_ui::TurnRunner {
        let ui = self.clone();
        Box::new(move |text, channels, cancel| {
            let ui = ui.clone();
            std::thread::spawn(move || turn_worker(&ui, text, channels, cancel))
        })
    }
}

/// One turn, on its own thread: install this turn's prompt modal, drain the
/// staged attachments, build a current-thread runtime, and run the agent
/// against the session the interface is showing *now* (R3).
fn turn_worker(
    ui: &Ui,
    text: String,
    channels: TurnChannels,
    cancel: lca_tools::CancelFlag,
) -> TurnOutcome {
    // Gh #661: the turn's owning session rides the channels explicitly, so
    // the worker neither reads nor depends on the ambient visible-tab cell.
    let session_id = channels.session_id.clone();
    let session = match ui.store.open_or_pending(&ui.cwd, &session_id) {
        Ok(session) => session,
        Err(err) => {
            return TurnOutcome {
                status: TurnStatus::Error,
                stop_reason: lca_core::StopReason::Error,
                usage: Default::default(),
                error: Some(format!("cannot open the turn's session: {err}")),
                error_class: Some("internal".to_string()),
            };
        }
    };
    let _session_scope = lca_tools::SessionScopeGuard::enter(Some(&session_id));
    let fleet = channels.fleet.clone();
    // ADR-0038's marker rides the channels: a prompt that was queued while
    // an earlier turn ran still records as queued when it becomes a turn.
    let queue = channels.queue;
    let mut sink = ChannelSink {
        tx: channels.events.clone(),
    };
    // ADR-0038: the interface's steering queue is drained by the turn loop at
    // each model-call boundary.
    let steer = channels.steer.clone();
    // Install this turn's modal into the shared slot before any extension
    // call runs, so an extension's own process/pty command reaches the same
    // permission prompt the model's tools do.
    let turn_prompt: Arc<std::sync::Mutex<dyn PermissionPrompt>> =
        Arc::new(std::sync::Mutex::new(UiPrompt {
            tx: channels.prompt.clone(),
            cancel: cancel.clone(),
        }));
    ui.shared_prompt.set(turn_prompt);
    let mut prompt = UiPrompt {
        tx: channels.prompt,
        cancel: cancel.clone(),
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            return lca_core::TurnOutcome {
                status: TurnStatus::Error,
                stop_reason: lca_core::StopReason::Error,
                usage: Default::default(),
                error: Some(format!("cannot start the async runtime: {err}")),
                error_class: Some("internal".to_string()),
            };
        }
    };
    let mut tools = ui.tools.lock().unwrap_or_else(|p| p.into_inner());
    tools.set_fleet(fleet);
    runtime.block_on(async {
        // The session's model is whatever /model last set: the status line
        // and the compaction backend follow the same cell, so every consumer
        // agrees per turn.
        let choice = ui
            .model_cell
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let mut turn_config = crate::lock(&ui.live).agent_config.clone();
        // Gh #409 §4.1: plan mode is snapshotted into this turn, so a mode
        // change during the turn cannot half-apply (the toggle is refused while
        // any turn runs, but the snapshot is what the guard and the prompt read).
        turn_config.plan_mode = ui.plan_mode.snapshot().enabled();
        turn_config.model = choice.id;
        turn_config.model_context_window = choice.window;
        // gh #8 phase 4, read-time: the cell is the session's intent,
        // the model's `models.thinking_levels` set is what it may ask
        // for - clamped here as well because either can move after the
        // last write (the config gains a set, a queued turn follows a
        // switch).
        turn_config.reasoning_effort = {
            let level = ui
                .thinking_cell
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            crate::lock(&ui.config).clamp_thinking(level.as_deref(), &turn_config.model)
        };
        // gh #41: the turn's budget follows its resolved level.
        turn_config.thinking_budget =
            crate::lock(&ui.config).budget_for_level(turn_config.reasoning_effort.as_deref());
        turn_config.steer = steer;
        // Gh #635: drain the attachments staged for **this** session, now that
        // the session is known. A turn collects only what was attached in the
        // conversation it is about to run in; before this, a flat queue handed
        // Tab 0's image hash to Tab 1's turn.
        let staged = ui
            .pending_attachments
            .lock()
            .map(|mut guard| guard.remove(session.id()).unwrap_or_default())
            .unwrap_or_default();
        let mut turn_text = text.clone();
        let mut turn_attachments = Vec::new();
        for attachment in &staged {
            turn_text.push('\n');
            turn_text.push_str(&attachment.stub);
            turn_attachments.push(attachment.hash.clone());
        }
        // gh #29 (QA-004): an endpoint host outside the manifest's fixed
        // hosts is consented to here, on the request path, through the
        // same prompt the model's tool commands ask through - before the
        // stream starts, so the modal lands while the turn is running.
        let registry = ui.registry();
        let mut _lease = None;
        if let Some(host) = crate::net_consent::env_configured_host(
            &ui.data,
            &ui.live_name(),
            Some(registry.as_ref()),
        ) && crate::provider_ready(&ui.live_name(), &ui.data)
        {
            match crate::net_consent::endpoint_consent(
                &host,
                &ui.grants,
                &ui.cwd,
                &mut prompt,
                &ui.store,
                &session,
            ) {
                crate::net_consent::EndpointConsent::Denied => {
                    return lca_core::TurnOutcome {
                        status: TurnStatus::Error,
                        stop_reason: lca_core::StopReason::Error,
                        usage: Default::default(),
                        error: Some(crate::net_consent::denied_message(&host)),
                        error_class: None,
                    };
                }
                crate::net_consent::EndpointConsent::AllowedOnce => {
                    _lease = lca_permissions::HostLease::open(&ui.grants, &ui.cwd, &host).ok();
                }
                crate::net_consent::EndpointConsent::Granted
                | crate::net_consent::EndpointConsent::Allowed => {}
            }
        }
        // gh #418 Phase E: the first turn waits (bounded) for servers whose
        // tools are declared to the model, so they appear in the first
        // request. A server still connecting costs the budget at most and is
        // then named, never silently missing.
        let still_connecting = ui.mcp_manager().wait_for_startup();
        if !still_connecting.is_empty() {
            // Honest, not silent (gh #418 Phase E; pi's
            // "still connecting" notify): the extension-event channel is the
            // established "an extension has something to say" path, and the
            // interface renders it as a toast rather than as conversation.
            sink.on_event(lca_protocol::TurnEvent::ExtensionEvent {
                extension: "mcp".to_string(),
                event: "connecting".to_string(),
                detail: format!(
                    "{} still connecting; their tools appear once they land",
                    still_connecting.join(", ")
                ),
            });
        }
        let live = ui.live_provider();
        // #49: the turn's nested-completion backend (live provider,
        // turn model and session). Tool-driven completions attribute
        // to this turn's cost; the default summarization budget bounds
        // unsupervised nested generations.
        let nested = std::sync::Arc::new(lca_core::ext_provider::ProviderBackend::new(
            live.clone(),
            turn_config.model.clone(),
            session.id().to_string(),
        ));
        let mut agent = Agent::new(
            &ui.store,
            &session,
            live.as_ref(),
            &mut tools,
            ui.grants.clone(),
            &mut prompt,
            ui.proposals.as_ref(),
            turn_config,
        );
        agent.set_nested_backend(nested);
        agent
            .run_turn_queued(&turn_text, queue, &turn_attachments, &mut sink, &cancel)
            .await
    })
}

/// Forwards turn events to the interface.
struct ChannelSink {
    tx: std::sync::mpsc::SyncSender<TurnEvent>,
}

impl TurnSink for ChannelSink {
    fn on_event(&mut self, event: TurnEvent) {
        let _ = self.tx.send(event);
    }
}

/// The interactive permission prompt: shows the exact action (FR-UI-4) and
/// blocks the worker until the user answers (FR-UI-6's modal rules are
/// enforced by the interface, which only opens it outside a running turn's
/// input path).
struct UiPrompt {
    tx: std::sync::mpsc::SyncSender<PromptRequest>,
    /// The turn's cancellation (gh #635), so a teardown or a cancel releases a
    /// wait whose answer will never come instead of blocking the join.
    cancel: lca_tools::CancelFlag,
}

impl PermissionPrompt for UiPrompt {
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

    /// Gh #634: honour the asker's deadline, and tell the interface about it so
    /// the question is withdrawn rather than left on screen. Without this the
    /// default (`ask_annotated`) would wait past the deadline and keep the
    /// prompt's lock - the orphan the deadline exists to remove.
    fn ask_until(
        &mut self,
        action: &lca_permissions::Action,
        annotations: Option<&lca_protocol::ToolAnnotations>,
        deadline: Option<std::time::Instant>,
    ) -> Decision {
        let (respond, response) = std::sync::mpsc::sync_channel(1);
        let public_site = matches!(
            action,
            lca_permissions::Action::Net {
                public_site: true,
                ..
            }
        );
        if self
            .tx
            .send(PromptRequest {
                action: action.display_annotated(annotations),
                respond,
                public_site,
                ask_deadline: deadline,
            })
            .is_err()
        {
            return Decision::Denied;
        }
        // Gh #635: a cancel or a teardown answers this wait, so the worker can
        // never be left blocked on a modal the interface will not show. Gh #634:
        // so does the asker's own deadline.
        crate::dialog_wait::wait_for_answer_until(&response, &self.cancel, deadline)
            .unwrap_or(Decision::Denied)
    }

    fn review_proposals(&mut self, diff: &ProposalDiff) -> bool {
        let mut display = String::from("Project proposals changed:\n");
        for (pattern, note) in &diff.added {
            display.push_str(&format!("  + {pattern} ({note})\n"));
        }
        for (pattern, note) in &diff.removed {
            display.push_str(&format!("  - {pattern} ({note})\n"));
        }
        display.push_str("Apply the new set?");
        let (respond, response) = std::sync::mpsc::sync_channel(1);
        if self
            .tx
            .send(PromptRequest {
                action: display,
                respond,
                public_site: false,
                // A proposal review is not the timed path: the only caller with a
                // deadline (`webfetch`) declares no proposals, so no review modal
                // can precede its ask (gh #634).
                ask_deadline: None,
            })
            .is_err()
        {
            return false;
        }
        !matches!(
            crate::dialog_wait::wait_for_answer(&response, &self.cancel)
                .unwrap_or(Decision::Denied),
            Decision::Denied
        )
    }
}

#[cfg(test)]
mod deadline_tests {
    //! Gh #634: the interface's own prompt honours the asker's deadline.
    //!
    //! `webfetch` bounds its fetch, and a fetch that times out while the consent
    //! modal is open must not leave the worker blocked in it: the prompt's lock
    //! is one object, so an abandoned wait owns every later approval in the
    //! process. The rows drive the production `UiPrompt` (the object the turn
    //! installs into the engine's `SharedPrompt`) over a channel, which is all
    //! the modal needs - the drawing is `lca-ui`'s and is pinned separately
    //! (`a_modal_whose_asker_gave_up_is_withdrawn_unanswered`).
    use super::*;

    fn request() -> lca_permissions::Action {
        lca_permissions::Action::Net {
            host: "example.com".to_string(),
            public_site: false,
        }
    }

    // Verifies: gh #634 - the wait ends at the deadline and answers `Denied`,
    // and the request it sent carries that deadline so the modal can be
    // withdrawn rather than left up.
    #[test]
    fn the_interface_prompt_gives_up_at_the_askers_deadline() {
        let (tx, rx) = std::sync::mpsc::sync_channel(4);
        let mut prompt = UiPrompt {
            tx,
            cancel: lca_tools::CancelFlag::default(),
        };
        let deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(120));

        let started = std::time::Instant::now();
        let answer = prompt.ask_until(&request(), None, deadline);
        let elapsed = started.elapsed();

        assert_eq!(
            answer,
            lca_permissions::Decision::Denied,
            "an unanswered ask is a refusal, never an allow"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "the wait ended near its deadline rather than blocking: {elapsed:?}"
        );
        let sent = rx.try_recv().expect("the request reached the interface");
        assert_eq!(
            sent.ask_deadline, deadline,
            "the modal is told when the asker stops waiting"
        );
        assert_eq!(
            sent.action, "connect to example.com",
            "and it still names the exact host: {:?}",
            sent.action
        );
    }

    // Verifies: gh #634 - the control. With no deadline the wait does **not**
    // give up on its own; it ends when the interface answers (or, as here, when
    // the turn is cancelled). Without this the row above would pass on a prompt
    // that always refused at once.
    #[test]
    fn without_a_deadline_the_prompt_waits_for_an_answer() {
        let (tx, rx) = std::sync::mpsc::sync_channel(4);
        let cancel = lca_tools::CancelFlag::default();
        let mut prompt = UiPrompt {
            tx,
            cancel: cancel.clone(),
        };
        let worker = std::thread::spawn(move || prompt.ask_until(&request(), None, None));
        // Nothing answers it: the request arrives and the worker stays blocked.
        let sent = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the request reached the interface");
        assert_eq!(sent.ask_deadline, None, "no deadline was passed");
        std::thread::sleep(std::time::Duration::from_millis(150));
        cancel.cancel();
        let answer = worker.join().expect("the worker finished");
        assert_eq!(
            answer,
            lca_permissions::Decision::Denied,
            "a teardown's cancel answers `Denied` (gh #635)"
        );
    }
}
