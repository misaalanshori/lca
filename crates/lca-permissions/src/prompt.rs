//! The human seams: what a prompt answers, the swappable slots the engines
//! hold, and the result the authorize flow returns.
//!
//! Split from `lib.rs` for gate 11; the traits, their docs and the
//! deny-when-nothing-is-installed behaviour are unchanged, and `lib.rs`
//! re-exports every `pub` item named here, so `lca_permissions::SharedPrompt`
//! and friends are the same paths they were.

use crate::action::Action;
use crate::store::ProposalDiff;

/// How permission prompts are answered for this process (ADR-0042).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PermissionMode {
    /// Ask the user: the default.
    #[default]
    Ask,
    /// Approve every permission prompt without asking, recording each as an
    /// automatic approval for this run only; nothing is saved. Explicit deny
    /// rules still deny: yolo answers prompts, it does not overrule the user's
    /// own words.
    Yolo,
}

impl PermissionMode {
    /// The config spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            PermissionMode::Ask => "ask",
            PermissionMode::Yolo => "yolo",
        }
    }

    /// Parse the config spelling.
    pub fn parse(text: &str) -> Option<PermissionMode> {
        match text {
            "ask" => Some(PermissionMode::Ask),
            "yolo" => Some(PermissionMode::Yolo),
            _ => None,
        }
    }
}

/// What the user chose at a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Allow this call only.
    Once,
    /// Allow this call only, decided by the interface's 30-second countdown
    /// with no answer (FR-UI-18, gh #636 §3).
    ///
    /// The same allowance as [`Self::Once`] and deliberately a **separate
    /// value**: an approval nobody gave must not read like one somebody gave,
    /// so the audit record names it (`PermissionDecision::AutoOnce`) and the
    /// transcript says it out loud. Only the interface's own countdown produces
    /// this; no key, command, rule or yolo path does.
    AutoOnce,
    /// Allow this call and persist its pattern.
    Always,
    /// Allow this call and every public website from now on, in this project
    /// or everywhere. Only for a question about a public website.
    PublicSites(PublicSitesScope),
    /// Allow this call and trust the project folder for this session:
    /// later commands that provably stay inside the workspace run without a
    /// prompt (permission-UX plan §3.1). Never persisted.
    TrustFolder,
    /// Refuse the call.
    Denied,
}

/// Where an "allow all public sites" answer applies (gh #777).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicSitesScope {
    /// This project only.
    Project,
    /// Every project.
    Everywhere,
}

/// The approval prompts. The TUI implements this with modals; headless mode
/// implements it by denying (exit code 4, `docs/headless.md`).
pub trait PermissionPrompt: Send {
    /// Ask about one action.
    fn ask(&mut self, action: &Action) -> Decision;
    /// Ask about one action with tool hints attached (#78): the prompt
    /// may show them; the decision path never reads them (a hint is
    /// not a bypass, ADR-0047, which superseded ADR-0045). The default
    /// keeps old behavior for a prompt with no annotated surface.
    fn ask_annotated(
        &mut self,
        action: &Action,
        annotations: Option<&lca_protocol::ToolAnnotations>,
    ) -> Decision {
        let _ = annotations;
        self.ask(action)
    }
    /// Ask about one action, and **stop waiting at `deadline`** (gh #634).
    ///
    /// A caller that gives up at a deadline must not leave this wait behind: the
    /// prompt is one object behind one lock, so a wait nobody will ever answer
    /// owns that lock for the rest of the session - every later approval in the
    /// process queues behind a modal whose asker is gone. `None` means "wait as
    /// long as the human needs", which is the ordinary case.
    ///
    /// The default ignores the deadline, which is right for a prompt that never
    /// waits (headless answers denied at once) and wrong for one that blocks; a
    /// prompt with a waiting loop of its own must honour it, and the answer at
    /// the deadline is [`Decision::Denied`].
    fn ask_until(
        &mut self,
        action: &Action,
        annotations: Option<&lca_protocol::ToolAnnotations>,
        deadline: Option<std::time::Instant>,
    ) -> Decision {
        let _ = deadline;
        self.ask_annotated(action, annotations)
    }
    /// Show the proposal difference; true applies the new set.
    fn review_proposals(&mut self, diff: &ProposalDiff) -> bool;
}

/// A swappable prompt slot. Every capability engine the host builds (WASM and
/// native) gets one for its whole life; the interface installs the current
/// turn's real prompt into it, so an extension's own `process`/`pty` commands
/// reach the same modal the model's commands do (capability catalog: each
/// command still asks for approval). With nothing installed it denies, which
/// is the right answer headless and between turns.
#[derive(Default, Clone)]
pub struct SharedPrompt {
    inner: SharedPromptSlot,
}

/// The interior of [`SharedPrompt`]: an optional prompt, swappable at runtime.
type SharedPromptSlot = std::sync::Arc<
    std::sync::Mutex<Option<std::sync::Arc<std::sync::Mutex<dyn PermissionPrompt>>>>,
>;

impl SharedPrompt {
    /// Route subsequent asks to `prompt`.
    pub fn set(&self, prompt: std::sync::Arc<std::sync::Mutex<dyn PermissionPrompt>>) {
        *self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(prompt);
    }

    fn current(&self) -> Option<std::sync::Arc<std::sync::Mutex<dyn PermissionPrompt>>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl PermissionPrompt for SharedPrompt {
    fn ask(&mut self, action: &Action) -> Decision {
        match self.current() {
            Some(prompt) => prompt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .ask(action),
            None => Decision::Denied,
        }
    }

    /// gh #418 Phase C#C5 (gh #303): forward the tool hints.
    ///
    /// The trait default drops them and calls `ask`, which is right for a
    /// prompt with no annotated surface but wrong for this slot: it is the
    /// object every engine holds, so the default silently flattened every
    /// hinted action on its way to the real prompt. Forwarding keeps the
    /// hints a *display* concern - the decision still comes from the
    /// installed prompt's own rules (a hint is not a bypass, ADR-0047).
    fn ask_annotated(
        &mut self,
        action: &Action,
        annotations: Option<&lca_protocol::ToolAnnotations>,
    ) -> Decision {
        match self.current() {
            Some(prompt) => prompt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .ask_annotated(action, annotations),
            None => Decision::Denied,
        }
    }

    /// Gh #634: forward the deadline for the same reason as the hints above -
    /// the default would answer through `ask_annotated`, which leaves the
    /// installed prompt's own wait running past the caller's deadline, and that
    /// is the orphaned modal the deadline exists to prevent.
    fn ask_until(
        &mut self,
        action: &Action,
        annotations: Option<&lca_protocol::ToolAnnotations>,
        deadline: Option<std::time::Instant>,
    ) -> Decision {
        match self.current() {
            Some(prompt) => prompt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .ask_until(action, annotations, deadline),
            None => Decision::Denied,
        }
    }

    fn review_proposals(&mut self, diff: &ProposalDiff) -> bool {
        match self.current() {
            Some(prompt) => prompt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .review_proposals(diff),
            None => false,
        }
    }
}

/// One question in a tabbed questionnaire (gh #407): the answer's key and the
/// tab's label, the prompt, and the choices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// The answer's key, and the tab's label.
    pub header: String,
    /// The question as the user reads it.
    pub prompt: String,
    /// The choices, in the extension's order. Empty means free text only.
    pub options: Vec<String>,
    /// Whether several answers may be picked.
    pub multiple: bool,
}

/// One piece of an [`Answer`]: an option as the host offered it, or what the
/// user typed (gh #634).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerPick {
    /// The option's text exactly as the question offered it, or the typed text.
    pub text: String,
    /// Whether this piece came from the inline editor rather than a listed
    /// option.
    pub custom: bool,
}

/// One answer to a [`Question`], keyed by its header (gh #407).
///
/// Gh #634: a multi-pick used to be one string joined with ", ", which the asker
/// had to split again - and a typed answer with a comma in it cannot be told
/// apart from two picks once it is a string. The list is the declared shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The question's header.
    pub header: String,
    /// One element for a single-choice answer; the toggled pieces, in the order
    /// the user gave them, for a multiple one.
    pub picks: Vec<AnswerPick>,
}

/// One host-rendered question an extension asks (gh #124, gh #172): the
/// answers cross back as plain data, and the chrome is always the
/// host's own (spoof-proof by construction).
///
/// The swappable slot below mirrors [`SharedPrompt`]: with nothing
/// installed every question answers its denied value (`false`/`None`,
/// notify drops), which is the right answer headless and between
/// sessions.
pub trait DialogPrompt: Send {
    /// Yes/No buttons; `false` is no or dismissed.
    fn confirm(&mut self, title: &str, message: &str) -> bool;
    /// A picker over options; `None` is dismissed.
    fn select(&mut self, title: &str, options: &[String]) -> Option<String>;
    /// One line of text; `None` is dismissed.
    fn input(&mut self, label: &str, placeholder: Option<&str>) -> Option<String>;
    /// A transient notice; fire and forget.
    fn notify(&mut self, message: &str, level: &str);
    /// Several lines of text with optional prefill (gh #407 §4.8): the
    /// multi-line editor a caller asks for when one line is not enough.
    ///
    /// `None` is a dismissal, and the default answers it - a prompter written
    /// before this method existed keeps compiling and keeps the headless
    /// contract (nothing installed, nothing asked), the same rule
    /// [`DialogPrompt::questionnaire`] follows.
    fn editor(&mut self, title: &str, prefill: Option<&str>) -> Option<String> {
        let _ = (title, prefill);
        None
    }
    /// A tabbed questionnaire (gh #407): every question answered in one
    /// modal, one submit. `None` is a dismissal, and the default answers
    /// it - a prompter written before this method existed keeps compiling
    /// and keeps the headless contract (nothing installed, nothing asked).
    fn questionnaire(&mut self, title: &str, questions: &[Question]) -> Option<Vec<Answer>> {
        let _ = (title, questions);
        None
    }
}

/// A swappable dialog slot (the [`SharedPrompt`] pattern for questions).
#[derive(Default, Clone)]
pub struct SharedDialogs {
    /// The installed prompter, when any.
    inner: SharedDialogsSlot,
}

/// The interior of [`SharedDialogs`].
type SharedDialogsSlot =
    std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<std::sync::Mutex<dyn DialogPrompt>>>>>;

impl SharedDialogs {
    /// Route subsequent questions to `prompt`.
    pub fn set(&self, prompt: std::sync::Arc<std::sync::Mutex<dyn DialogPrompt>>) {
        *self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(prompt);
    }

    /// The installed prompter, when any.
    fn current(&self) -> Option<std::sync::Arc<std::sync::Mutex<dyn DialogPrompt>>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl DialogPrompt for SharedDialogs {
    fn confirm(&mut self, title: &str, message: &str) -> bool {
        match self.current() {
            Some(prompt) => prompt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .confirm(title, message),
            None => false,
        }
    }

    fn select(&mut self, title: &str, options: &[String]) -> Option<String> {
        match self.current() {
            Some(prompt) => prompt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .select(title, options),
            None => None,
        }
    }

    fn input(&mut self, label: &str, placeholder: Option<&str>) -> Option<String> {
        match self.current() {
            Some(prompt) => prompt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .input(label, placeholder),
            None => None,
        }
    }

    fn notify(&mut self, message: &str, level: &str) {
        if let Some(prompt) = self.current() {
            prompt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .notify(message, level);
        }
    }

    /// Forward the editor ask to the installed prompter; with nothing
    /// installed it is dismissed, which is the headless answer.
    fn editor(&mut self, title: &str, prefill: Option<&str>) -> Option<String> {
        match self.current() {
            Some(prompt) => prompt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .editor(title, prefill),
            None => None,
        }
    }

    /// Forward the questionnaire to the installed prompter; with nothing
    /// installed the ask is dismissed, which is the headless answer.
    fn questionnaire(&mut self, title: &str, questions: &[Question]) -> Option<Vec<Answer>> {
        match self.current() {
            Some(prompt) => prompt
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .questionnaire(title, questions),
            None => None,
        }
    }
}

/// Result of one authorize call.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// Whether the action may run.
    pub allowed: bool,
    /// Whether the action prompt was shown.
    pub prompted: bool,
    /// Whether a proposal review was shown.
    pub reviewed: bool,
    /// The exact text persisted, when the user chose always.
    pub stored_pattern: Option<String>,
    /// Whether a deny rule refused the action (no prompt was shown).
    pub denied_by_rule: bool,
    /// Whether an allow rule allowed the action (gh #259): no prompt
    /// was shown, but the caller records it — a rule decision belongs
    /// in the log even when nobody was asked.
    pub allowed_by_rule: bool,
    /// Whether yolo mode answered for the user (ADR-0042, gh #757). The caller
    /// records these as `auto_once` (no stored pattern), so the audit trail is
    /// complete even though no prompt was shown and nothing was saved.
    pub yolo: bool,
    /// Whether the interface's auto-approve countdown answered instead of a
    /// human (FR-UI-18, gh #636 §3). Set only by [`Decision::AutoOnce`]; the
    /// caller records it as an auto-approve, so the log cannot mistake an
    /// unanswered prompt for a decision. For `Action::Net` the store holds
    /// nothing, and the caller must carry the approval.
    pub auto_approved: bool,
}

impl Outcome {
    /// Convenience: allowed.
    pub fn allowed(&self) -> bool {
        self.allowed
    }

    /// Convenience: denied.
    pub fn denied(&self) -> bool {
        !self.allowed
    }
}
