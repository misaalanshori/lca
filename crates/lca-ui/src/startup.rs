//! The launch sequence (gh #636 §2): a folder-trust question is answered before
//! anything else can open, and what the launch asked for waits behind it.
//!
//! # The defect this replaces
//!
//! `Chat::new` opened the trust picker when the folder needed a decision, and
//! `run` then opened the resume picker for `-r` **without closing it**. Two
//! pickers were raised at once, the paint chain drew `resume` (it comes first in
//! `compose_pickers`) while the key chain reached `trust` first (it comes first
//! in `handle_picker_key`), so pressing `Enter` to pick a session answered the
//! trust question - row 0, *Trust this project (remember)* - and a repository
//! the user never agreed to trust was persisted as trusted, on the same keystroke
//! that opened someone else's session.
//!
//! # The model
//!
//! Trust is not a prompt that can be *covered*; it is a state the launch passes
//! through, so "open the resume picker while trust is unanswered" is not a
//! sequence this type can express:
//!
//! * [`StartupGate::AwaitingTrust`] holds the question and a queue of what the
//!   launch wanted ([`Deferred`]);
//! * answering it ([`Chat::answer_trust_gate`]) moves to [`StartupGate::Ready`]
//!   and runs the queue in the order it was asked for.
//!
//! Two consequences are deliberate and worth stating:
//!
//! * **A deferred resume needs trust.** Answering "do not trust" does not open
//!   the session list: adopting a folder's own history is the thing the answer
//!   just refused. The notice names `/resume`, so the decision is not a dead end.
//! * **A launch prompt still runs.** A positional message is the user's own
//!   words, not the folder's content, and an untrusted folder is a normal way to
//!   work (project memory, skills and project-local extensions are simply not
//!   loaded). Only the resume waits for a `yes`.
//!
//! # What is left outside this
//!
//! The paint chain (`compose_pickers`) and the key chain (`handle_picker_key`)
//! still each carry their own fine order; the gate removes the only *reachable*
//! two-picker state at launch (`-r` in an untrusted folder), and
//! [`Chat::top_overlay`] answers "whose question is this" from the one table for
//! the pointer. The general decomposition into an `OverlayStack` is gh #636's
//! own remaining work.

use crate::chat::Chat;

/// Something the launch asked for that must wait for the trust answer.
///
/// Both variants are what `run` would have done immediately before this gate
/// existed: bare `-r` opens the session picker, and a positional message starts
/// the first turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deferred {
    /// `-r`: the session picker over the fresh session (gh #110).
    ResumePicker,
    /// `lca "…"`: the first message, and the rest as follow-ups (#109).
    Prompts {
        /// The message that starts the turn.
        first: String,
        /// The messages after it, queued as follow-ups in arrival order.
        rest: Vec<String>,
    },
}

/// The launch, as a state rather than two booleans that can disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupGate {
    /// The folder-trust question is unanswered; `then` is what the launch asked
    /// for, in order. Nothing else may open while this is the state.
    AwaitingTrust {
        /// What to do once the question is answered, oldest first.
        then: Vec<Deferred>,
    },
    /// Nothing is gated.
    Ready,
}

impl StartupGate {
    /// A launch that must answer the folder-trust question first.
    #[must_use]
    pub fn awaiting() -> Self {
        Self::AwaitingTrust { then: Vec::new() }
    }

    /// Whether the trust question is still unanswered.
    #[must_use]
    pub fn is_awaiting(&self) -> bool {
        matches!(self, Self::AwaitingTrust { .. })
    }

    /// Queue `action` behind the question, or hand it straight back.
    ///
    /// The handed-back value is the whole action, not a success flag: the caller
    /// owns what it asked for and runs it unchanged, so there is no second copy
    /// of the payload to keep in step.
    pub fn queue(&mut self, action: Deferred) -> Option<Deferred> {
        match self {
            Self::AwaitingTrust { then } => {
                then.push(action);
                None
            }
            Self::Ready => Some(action),
        }
    }

    /// Answer the question: everything that was waiting, in order, and the gate
    /// is [`Self::Ready`] afterwards. Idempotent - a second answer gets nothing.
    pub fn answered(&mut self) -> Vec<Deferred> {
        match std::mem::replace(self, Self::Ready) {
            Self::AwaitingTrust { then } => then,
            Self::Ready => Vec::new(),
        }
    }
}

/// What a deferred resume says when the answer was "do not trust".
///
/// It names the two ways forward rather than only the refusal: the decision is
/// reversible in this session (`/trust`), and it is reversible for good (the
/// trust file), and the session is still there.
pub const NO_RESUME_WITHOUT_TRUST: &str = "not resuming: this folder was not trusted, so its \
     session list stays closed - run `/resume` after `/trust`, or trust the folder and launch \
     with `-r` again";

impl Chat {
    /// Open the session picker, or queue it behind the trust question.
    ///
    /// The one entry point for both `-r` at launch and the `/resume` command, so
    /// the gate is asked once, where the open happens.
    pub fn open_resume_picker_or_defer(&mut self) {
        if self.startup.queue(Deferred::ResumePicker).is_some() {
            self.open_resume_picker();
        }
    }

    /// Start the launch's positional messages, or queue them behind the question.
    pub fn start_launch_prompts(&mut self, first: String, rest: Vec<String>) {
        if let Some(Deferred::Prompts { first, rest }) =
            self.startup.queue(Deferred::Prompts { first, rest })
        {
            self.run_launch_prompts(first, rest);
        }
    }

    /// The first message starts the turn; the rest queue as follow-ups (#109).
    ///
    /// Split from [`Self::start_launch_prompts`] because the gate's drain calls
    /// the same body: one place that knows how a launch prompt becomes a turn.
    fn run_launch_prompts(&mut self, first: String, rest: Vec<String>) {
        self.transcript.push_user(first.clone());
        self.submit_live(first);
        for message in rest {
            self.queue_submit(message, lca_protocol::SubmitMode::FollowUp);
        }
    }

    /// Apply a `/trust` answer: run the host's hook, say its sentence, and open
    /// the launch gate when this answer was the one it was waiting for.
    ///
    /// One place because there are two ways to answer (the picker's `Enter` and
    /// its `Escape`, which means "do not trust, remember nothing") and the gate
    /// must not be able to see one of them as unanswered.
    pub(crate) fn answer_trust(&mut self, choice: crate::state::TrustChoice) {
        let sentence = match &self.world.options.hooks.trust_apply {
            Some(apply) => apply(choice),
            None => "trust is not configurable in this host".to_string(),
        };
        self.say(sentence);
        let trusted = matches!(
            choice,
            crate::state::TrustChoice::Persist(true) | crate::state::TrustChoice::Session(true)
        );
        self.answer_trust_gate(trusted);
    }

    /// Answer the folder-trust question and run what the launch queued.
    ///
    /// `trusted` is what the **answer** says, not whether the host store already
    /// held a decision: the queue exists because *this* answer was pending.
    /// Answering twice is a no-op - the second call finds the gate ready.
    pub fn answer_trust_gate(&mut self, trusted: bool) {
        if !self.startup.is_awaiting() {
            return;
        }
        for action in self.startup.answered() {
            match action {
                Deferred::ResumePicker if trusted => self.open_resume_picker(),
                Deferred::ResumePicker => self.say(NO_RESUME_WITHOUT_TRUST),
                Deferred::Prompts { first, rest } => self.run_launch_prompts(first, rest),
            }
        }
    }
}

#[cfg(test)]
#[path = "startup_tests.rs"]
mod tests;
