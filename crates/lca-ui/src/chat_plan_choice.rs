//! The execute-choice (gh #409 §4.1 slice 3): what a plan asks next.
//!
//! # When it is offered
//!
//! Only when it means something: the mode is **planning**, a plan is stored
//! (the HUD's own parser produced it), the turn that just ended was a clean
//! `Stop`, and the reader is in the tab whose turn ended. Anything else - no
//! plan yet, a cancelled or truncated turn, a background tab - would ask a
//! question whose answer cannot do what it promises, and a dialog that asks
//! those is the noise that gets it dismissed on reflex.
//!
//! The offer repeats at each clean turn end while planning. That is pi's
//! `agent_end` shape, and it is deliberate: `stay` is a *pause*, not a
//! decision to stop planning, so the only way back to executing without
//! typing `/plan` twice (which would clear the plan) is to be asked again.
//!
//! # The four answers, and their one owner
//!
//! [`Chat::apply_plan_choice`] is the only place the four do anything:
//!
//! | answer | phase | effect |
//! |---|---|---|
//! | `track` | executing | the execution prompt runs as a turn now |
//! | `clear` | executing | `/compact` runs first; the same prompt is queued on the compaction queue and runs when it finishes |
//! | `stay` | planning | nothing runs |
//! | `refine` | planning | nothing runs; the editor already has the keyboard |
//!
//! A dismissal is `stay` - the safe answer - and is recorded as one, so the
//! log never has to guess whether the user chose the pause or simply closed
//! the box.
//!
//! # Why the record comes first
//!
//! The slice-1 rule: a change the log refused must not be visible in the
//! badge. So the record write happens before the phase moves, and a failure
//! leaves the mode exactly as it was and says why.

use lca_protocol::plan::{PlanChoice, PlanModeChange, PlanPhase, PlanSnapshot};

use crate::chat::Chat;
use crate::state::Action;

/// The execute-choice dialog: the four answers and the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanChoicePicker {
    /// The highlighted row, an index into [`PlanChoice::ALL`].
    pub selected: usize,
}

/// The dialog's hint row, in the vocabulary the other pickers use.
const HINT: &str = "↑↓ move · enter choose · esc stay";

impl Chat {
    /// Offer the execute-choice after a clean turn end, when a plan is being
    /// planned. Called from `on_turn_event`, outside the tab-state swap, so
    /// `active_tab` here is the reader's tab.
    pub(crate) fn maybe_offer_plan_choice(&mut self, owner: crate::chat_tab_ids::TabId) {
        // A background tab's turn ending must not take the reader's keyboard
        // (gh #462/#635's ownership rule, the same reason its events are
        // applied to that tab's own state).
        if owner != self.visible_tab() {
            return;
        }
        let snapshot = self.world.options.hooks.plan_mode.snapshot();
        if snapshot.phase != PlanPhase::Planning || snapshot.plan.is_none() {
            return;
        }
        // One dialog: a second offer while one is up would only move the
        // cursor back to the top.
        if self.world.overlays.has::<PlanChoicePicker>() {
            return;
        }
        self.world.overlays.set(PlanChoicePicker { selected: 0 });
    }

    /// A key while the choice dialog is open: move, choose, or stay.
    ///
    /// The dialog owns every key (it is a picker): a slash command typed into
    /// it is not a command, which is the same rule every other picker has.
    pub(crate) fn handle_plan_choice_key(&mut self, key: Option<&str>) -> Action {
        let Some(mut picker) = self.world.overlays.take::<PlanChoicePicker>() else {
            return Action::Continue;
        };
        let last = PlanChoice::ALL.len() - 1;
        match key {
            // Rule 4: a dismissed dialog is `stay`, not "execute with the
            // defaults". The safe answer is the one that does nothing.
            Some("escape") => return self.apply_plan_choice(PlanChoice::Stay),
            Some("enter") => {
                let choice = PlanChoice::ALL[picker.selected.min(last)];
                return self.apply_plan_choice(choice);
            }
            Some("up") | Some("k") => picker.selected = picker.selected.saturating_sub(1),
            Some("down") | Some("j") => picker.selected = (picker.selected + 1).min(last),
            Some("home") => picker.selected = 0,
            Some("end") => picker.selected = last,
            _ => {}
        }
        self.world.overlays.set(picker);
        Action::Continue
    }

    /// Do what the chosen answer says, in one place.
    ///
    /// The order is the slice-1 rule: **record, then move**. A refused write
    /// leaves the phase, the plan, and the badge untouched.
    pub(crate) fn apply_plan_choice(&mut self, choice: PlanChoice) -> Action {
        if let Some(persist) = self.world.options.hooks.persist_plan_mode.clone()
            && let Err(reason) = persist(PlanModeChange::Choice(choice))
        {
            self.say(format!(
                "the plan choice was not applied: the session could not record it ({reason})"
            ));
            return Action::Continue;
        }
        let plan_mode = self.world.options.hooks.plan_mode.clone();
        plan_mode.choose(choice);
        let snapshot = plan_mode.snapshot();
        match choice {
            PlanChoice::Track | PlanChoice::Clear => {
                let Some(prompt) = execution_prompt(&snapshot) else {
                    // Every step is already done (or the plan vanished). Saying
                    // so is better than submitting an execution turn with no
                    // work in it.
                    self.say(
                        "plan mode: every step is already done; nothing to execute".to_string(),
                    );
                    return Action::Continue;
                };
                if choice == PlanChoice::Clear {
                    // The existing manual compaction path, not a second one:
                    // the command the user could type, then the queue that
                    // already knows how to wait for it (gh #401). The plan is
                    // the cell's own state, so compaction cannot drop it; the
                    // HUD is painted from that cell, not from the records the
                    // summary replaces.
                    let effects = (self.world.options.invoke_command)("compact", "");
                    // Gh #726: the host has set its state to Running before
                    // returning, so the owner is this tab now.
                    let _ = self.poll_compact();
                    let _ = self.run_command_effects(effects);
                    // Gh #45: the execution prompt waits for the compaction to
                    // succeed; a veto leaves the plan unstarted (the failure
                    // poll reverts the phase and names the reason).
                    self.plan_clear_prompt = Some(prompt);
                    self.say(
                        "plan mode: clearing context before executing; the plan stays tracked"
                            .to_string(),
                    );
                    return Action::Continue;
                }
                self.say(format!(
                    "plan mode: executing; the badge tracks the plan ({})",
                    snapshot.badge().unwrap_or_default()
                ));
                self.submit_prompt(prompt);
                Action::Submit
            }
            PlanChoice::Stay => {
                self.say("plan mode: staying read-only; nothing was executed".to_string());
                Action::Continue
            }
            PlanChoice::Refine => {
                // #397's draft rule: the editor is the user's, and nothing is
                // submitted for them. The plan is still above it (the HUD) and
                // the mode is still read-only, so the next message is safe.
                self.say(
                    "plan mode: describe the change in the editor; the plan stays above it"
                        .to_string(),
                );
                Action::Continue
            }
        }
    }

    /// Deliver a host-composed prompt as the user's own turn.
    ///
    /// The same path `CommandEffect::SendMessage` takes: the text lands in the
    /// transcript as a user row and the loop is handed a submission. The
    /// editor is untouched, so a draft the user was typing survives.
    fn submit_prompt(&mut self, prompt: String) {
        self.transcript.push_user(prompt.clone());
        self.submitted_queue = None;
        self.submit_live(prompt);
    }

    /// Paint the dialog, if it is open. Returns whether it drew.
    pub(super) fn compose_plan_choice(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
    ) -> bool {
        let Some(picker) = self.world.overlays.get::<PlanChoicePicker>() else {
            return false;
        };
        let mut body = vec!["Plan ready. What next?".to_string(), String::new()];
        for (index, choice) in PlanChoice::ALL.iter().enumerate() {
            let cursor = if index == picker.selected { '>' } else { ' ' };
            body.push(format!(" {cursor} {}", choice.label()));
        }
        self.picker_overlay(
            viewport,
            width,
            height,
            "plan mode",
            &body,
            HINT,
            &self.theme,
            Some(2 + picker.selected),
        );
        true
    }
}

/// The prompt that starts the execution turn.
///
/// It names the remaining steps **with their plan numbers**, because
/// `[DONE:n]` is 1-based over the parsed list and a renumbered list would make
/// the model mark the wrong row; it names the first remaining step, pi's
/// shape; and it repeats the marker rule, since the instruction that taught it
/// was in the plan-mode system prompt the execution turn no longer carries.
///
/// `None` when there is no plan or nothing left to do.
#[must_use]
pub fn execution_prompt(snapshot: &PlanSnapshot) -> Option<String> {
    let plan = snapshot.plan.as_ref()?;
    let remaining: Vec<(usize, &str)> = plan
        .steps
        .iter()
        .enumerate()
        .filter(|(_, step)| !step.done)
        .map(|(index, step)| (index + 1, step.text.as_str()))
        .collect();
    let (first_number, first_text) = *remaining.first()?;
    let list = remaining
        .iter()
        .map(|(number, text)| format!("{number}. {text}"))
        .collect::<Vec<_>>()
        .join("\n");
    Some(format!(
        "Execute the plan.\n\nRemaining steps:\n{list}\n\nStart with step {first_number}: \
         {first_text}\nAfter completing a step, include a [DONE:n] tag in your response \
         (n is the step's number above)."
    ))
}
