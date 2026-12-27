//! The permission layer: the split grant store from ADR-0006 and the
//! authorize flow from `docs/flows.md`.
//!
//! The project file holds proposals with no force. Only the user grant
//! store, keyed by the canonical project path, is consulted when an action
//! runs (FR-PERM-11). Approving copies into that store behind a prompt that
//! shows what is being added, and a changed proposal set re-prompts with
//! the difference (FR-PERM-10).
//!
//! The crate root is the index: **the grant store** (`store.rs`, ADR-0006),
//! **the human seams** (`prompt.rs`: what a decision is, the swappable slots,
//! the outcome), and **the flow** (`authorize.rs`) are three modules, and each
//! re-export below is the path a caller named before the split
//! (`lca_permissions::GrantStore`, `…::SharedPrompt`, `…::authorize`).

// The crate is safe code except for one documented FFI module: the Windows
// owner-only DACL (gh #630), which `lca-tools` re-exports so the grant store and
// the credential files share one ACE sequence. `deny` rather than `forbid` is
// what lets that one module carry its own `#[allow(unsafe_code)]` with a reason.
#![deny(unsafe_code)]

mod action;
mod authorize;
mod host_lease;
mod net;
mod net_grants;
#[cfg(windows)]
#[allow(unsafe_code)]
mod owner_only;
mod path_text;
pub use path_text::plain as plain_path;
mod private_file;
mod prompt;
mod public_sites;
mod read_filter;
pub mod rule_entry;
mod rules;
mod scope;
pub mod sensitive;
pub mod shell;
mod store;
mod trust;

pub use action::{Action, ActionKind};
pub use authorize::{authorize, authorize_until};
pub use host_lease::HostLease;
use rules::RuleMatch;
pub use rules::{RuleDecision, RuleScope, RuleSet, RuleView, ScopedRule, wildcard_match};
// The `fs` vocabulary and its path resolution (ADR-0005), which is its own
// file so this one stays under the workspace's 1,200-line ceiling.
pub use scope::{
    FsMode, FsPathGrant, OAuthSettings, ScopeGrant, ScopeRoots, ScopeViolation, ScopeViolationKind,
    ServeHttpError, ServeHttpSettings, canonicalize_deepest, is_fixed_scope_name,
    valid_path_scope_name,
};

// The store and its prompt seam (ADR-0006, ADR-0042): re-exported so the
// module split changed no caller's path.
pub use read_filter::{ReadFilter, ReadVerdict};

pub use private_file::{
    create_private, create_private_dir, ensure_private_dir, make_private, open_private_append,
    replace_private,
};
pub use prompt::{
    Answer, AnswerPick, Decision, DialogPrompt, Outcome, PermissionMode, PermissionPrompt,
    PublicSitesScope, Question, SharedDialogs, SharedPrompt,
};
pub use public_sites::PUBLIC_SITES;
pub use store::{Error, GrantStore, ProposalDiff, Proposals, canonical_key, proposal_hash};
// The one per-project trust state (gh #630): a caller that needs *why* a folder
// is trusted asks for this rather than combining the old booleans.
pub use trust::ProjectTrust;

/// Replace a file's ACL with an owner-only DACL (NFR-14, Windows).
///
/// One implementation for every owner-only file the product writes: the grant
/// store (`store.rs`, gh #630) and the capability credential files
/// (`lca-tools`, which re-exports this). A no-op does not exist on purpose - on
/// Windows a file created in the user profile inherits that directory's ACL,
/// which is usually right but is not a guarantee - so callers get a real result
/// and decide what a failure means.
#[cfg(windows)]
pub use owner_only::set_owner_only;

// ---------------------------------------------------------------------------
// Filesystem scopes (ADR-0005, capability catalog `fs`)
// ---------------------------------------------------------------------------

pub use net::{
    LocalPattern, NetPattern, PatternError, is_local_address, normalize_ip, parse_local_pattern,
    parse_net_pattern,
};

// The dialog seam's rows stay in the crate root, where they were declared
// before the split: a `mod tests` block left in the barrel keeps every test's
// path (`dialog_tests::<row>`), and gh #557's bar is that a pure move renames
// no row (AGENTS.md).
#[cfg(test)]
mod dialog_tests {
    use super::*;

    // Verifies: gh #124 - with nothing installed every question answers
    // its denied value, which is the headless contract (no modal, no
    // hang, notify silently dropped). Gh #407 extends it to the
    // questionnaire: nothing installed answers *dismissed*, never a hang.
    #[test]
    fn an_empty_slot_denies_every_question() {
        let mut slot = SharedDialogs::default();
        assert!(!slot.confirm("t", "m"));
        assert_eq!(slot.select("t", &["a".to_string()]), None);
        assert_eq!(slot.input("l", None), None);
        slot.notify("hello", "info");
        let asked = [Question {
            header: "Scope".to_string(),
            prompt: "Which scope?".to_string(),
            options: vec!["one".to_string(), "two".to_string()],
            multiple: false,
        }];
        assert_eq!(slot.questionnaire("ask", &asked), None);
    }

    struct Scripted {
        answers: Vec<String>,
    }

    impl DialogPrompt for Scripted {
        fn confirm(&mut self, _title: &str, _message: &str) -> bool {
            true
        }
        fn select(&mut self, _title: &str, options: &[String]) -> Option<String> {
            options.first().cloned()
        }
        fn input(&mut self, _label: &str, placeholder: Option<&str>) -> Option<String> {
            Some(placeholder.unwrap_or("typed").to_string())
        }
        fn notify(&mut self, message: &str, _level: &str) {
            self.answers.push(message.to_string());
        }
        fn questionnaire(&mut self, _title: &str, questions: &[Question]) -> Option<Vec<Answer>> {
            Some(
                questions
                    .iter()
                    .map(|question| Answer {
                        header: question.header.clone(),
                        picks: vec![AnswerPick {
                            text: "first".to_string(),
                            custom: false,
                        }],
                    })
                    .collect(),
            )
        }
    }

    // Verifies: gh #124 - an installed prompter answers, so the live
    // TUI side and the headless side share one seam.
    #[test]
    fn an_installed_prompter_answers() {
        let mut slot = SharedDialogs::default();
        slot.set(std::sync::Arc::new(std::sync::Mutex::new(Scripted {
            answers: Vec::new(),
        })));
        assert!(slot.confirm("t", "m"));
        assert_eq!(
            slot.select("t", &["a".to_string(), "b".to_string()]),
            Some("a".to_string())
        );
        assert_eq!(slot.input("l", Some("ph")), Some("ph".to_string()));
    }

    // Verifies: gh #407 - the slot forwards the questionnaire, so an
    // installed prompter's answers reach the caller unchanged (the
    // forwarding `ask_annotated` needed for gh #418 is the same lesson:
    // a trait default on the slot would silently flatten every ask).
    #[test]
    fn an_installed_prompter_answers_the_questionnaire() {
        let mut slot = SharedDialogs::default();
        slot.set(std::sync::Arc::new(std::sync::Mutex::new(Scripted {
            answers: Vec::new(),
        })));
        let asked = [Question {
            header: "Scope".to_string(),
            prompt: "Which scope?".to_string(),
            options: vec!["one".to_string()],
            multiple: false,
        }];
        assert_eq!(
            slot.questionnaire("ask", &asked),
            Some(vec![Answer {
                header: "Scope".to_string(),
                picks: vec![AnswerPick {
                    text: "first".to_string(),
                    custom: false,
                }],
            }])
        );
    }
}
