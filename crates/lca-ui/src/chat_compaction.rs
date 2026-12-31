//! Background `/compact`'s interface half (gh #401, gh #635, gh #726): the poll
//! that raises the working state and paints the outcome on the owning tab, the
//! owner lookup, and the place the compaction queue resumes.
//!
//! Split from `chat_commands.rs` at gate 11's ceiling.

use super::chat::Chat;
use crate::chat_tab_ids::TabId;
use crate::transcript::{Compacted, MetaCard};

impl Chat {
    /// Poll a background `/compact` (the command summarizes on its own
    /// thread, so the interface never freezes for it - the failure this
    /// replaced typed a character and only saw it appear 3.5 s later).
    /// `Running` raises the working state and says so; `Done` posts the
    /// summary or the refusal and rests it (chrome.md's compaction
    /// indicator, in LCA's generic working state).
    ///
    /// Returns `true` when something on screen changed.
    pub fn poll_compact(&mut self) -> bool {
        let Some(poll) = self.world.options.hooks.poll_compact.clone() else {
            return false;
        };
        match poll() {
            crate::state::CompactState::Idle => {
                if !self.compacting {
                    return false;
                }
                let owner = self.compacting_owner();
                self.compacting = false;
                self.compacting_tab = None;
                self.compaction_settled = Some(true);
                // Gh #401: a compaction that ended without a `Done` handoff (a
                // host that only raises/lowers the state) still owes the queue
                // its flush - on the tab that owns it (gh #635, gh #726).
                let _ = self.with_tab_state(owner, |chat| {
                    chat.separator.idle();
                    chat.resume_compaction_queue();
                });
                self.submit_next_waiting(Some(owner));
                true
            }
            crate::state::CompactState::Running(reason) => {
                if self.compacting {
                    return false;
                }
                self.compacting = true;
                // Gh #635: the tab that asked for it owns the result. Gh #726:
                // the owner is a tab number, recorded when the run starts (the
                // caller polls right after the command ran), so a close to its
                // left and a switch away cannot move it.
                self.compacting_tab = Some(self.live_tab_id());
                // Gh #388 gap 2: a compaction is a first-class separator state,
                // not "working with a notice elsewhere". The reason rides
                // through from the host so a threshold cut the user did not ask
                // for says so.
                self.separator.compacting(reason);
                true
            }
            crate::state::CompactState::Done(outcome) => {
                let owner = self.compacting_owner();
                self.compacting = false;
                self.compacting_tab = None;
                // Gh #369: the resting badge follows the compaction outcome.
                self.compaction_settled =
                    Some(matches!(outcome, crate::state::CompactOutcome::Summary(..)));
                // Gh #635: the summary card, the refusal, and the queue flush
                // all land on the tab that started the compaction. Session 0's
                // summary used to be painted into Tab 1's transcript.
                let _ = self.with_tab_state(owner, |chat| {
                    chat.separator.idle();
                    chat.paint_compaction_outcome(outcome);
                });
                self.submit_next_waiting(Some(owner));
                true
            }
        }
    }

    /// Take the last settled compaction's success (gh #369).
    pub(crate) fn take_compaction_settled(&mut self) -> Option<bool> {
        self.compaction_settled.take()
    }

    /// The tab that owns the running compaction (gh #635, gh #726). Without a
    /// stored owner it is the live tab, as for an embedder that only sets the
    /// flag.
    pub(crate) fn compacting_owner(&self) -> TabId {
        self.compacting_tab.unwrap_or(self.live_tab_id())
    }

    /// Paint one compaction outcome into the **live** transcript (gh #635).
    fn paint_compaction_outcome(&mut self, outcome: crate::state::CompactOutcome) {
        let succeeded = matches!(outcome, crate::state::CompactOutcome::Summary(..));
        match outcome {
            // Gh #393: the summary is a meta event, so it is painted as the
            // folded card every other meta event gets - the manual path used to
            // dump it into the dock, which is the wall this issue was filed
            // about, one channel over. pi paints the same card here.
            crate::state::CompactOutcome::Summary(summary, usage) => {
                self.transcript
                    .push_meta_card(MetaCard::compaction(&Compacted::manual(&summary)));
                if let Some(line) = usage
                    .as_ref()
                    .and_then(|usage| crate::transcript::usage_cost_line("Compaction", usage))
                {
                    self.transcript.push_muted(line);
                }
            }
            // A failure is a refusal to act, not history: the dock says it once,
            // where the reader is looking.
            crate::state::CompactOutcome::Failed(notice) => self.say(notice),
        }
        if let Some(prompt) = self.plan_clear_prompt.take() {
            if succeeded {
                // The clear succeeded: the plan's execution prompt now enters
                // the ordinary compaction queue and runs through its flush.
                let order = self.next_queue_order();
                self.compaction_queued.insert(
                    0,
                    crate::chat::PendingMessage {
                        text: prompt,
                        mode: lca_protocol::SubmitMode::FollowUp,
                        is_command: false,
                        order,
                    },
                );
            } else {
                // Gh #45: the compaction was vetoed or failed - the plan does
                // not start. Drop the pending execution prompt and return the
                // plan to planning so it stays tracked rather than executing.
                let plan_mode = self.world.options.hooks.plan_mode.clone();
                if plan_mode.revert_execution_choice()
                    && let Some(persist) = self.world.options.hooks.persist_plan_mode.clone()
                {
                    let _ = persist(lca_protocol::plan::PlanModeChange::Choice(
                        lca_protocol::plan::PlanChoice::Stay,
                    ));
                }
            }
        }
        // Gh #401 (pi's `flushCompactionQueue`): what the user typed while it
        // ran now goes where it belongs. Gh #726: older pending messages stay
        // first when the tab already has some.
        self.resume_compaction_queue();
    }

    /// Resume what the tab queued while its compaction ran (gh #401, gh #726).
    /// With older pending messages waiting, the compaction queue goes behind
    /// them instead of flushing past them.
    fn resume_compaction_queue(&mut self) {
        if !self.pending.is_empty() {
            let queued = std::mem::take(&mut self.compaction_queued);
            self.pending.extend(queued);
            return;
        }
        let _ = self.flush_compaction_queue();
    }
}
