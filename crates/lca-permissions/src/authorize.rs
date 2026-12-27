//! The authorize flow (FR-TOOL-3's approval path): proposals, the store, the
//! sensitive escalation, then the prompt. Split from `lib.rs` under the
//! workspace's 1,200-line file ceiling.
//!
//! # Three phases, and why the store is not held across the human (gh #630)
//!
//! The store is shared with every capability engine, the login flow and the
//! interface's own views. A human modal can be open for minutes; a mutex held
//! across it deadlocks every other thread that touches the store - which is the
//! whole application, since the TUI reads it to draw and the turn loop to
//! decide. So this function takes the store **by lock**, not by guard, and does
//! the work in three phases:
//!
//! 1. **decide** - lock, read the rules, trust and patterns, unlock;
//! 2. **ask** - the human, with the store free for anyone else to read or
//!    write;
//! 3. **record** - lock again and apply the answer to the store *as it is
//!    now*, not to a snapshot taken before the modal.
//!
//! Phase 3 is what makes phases 1-2 safe rather than merely unlocked. Two
//! things can change while the modal is open, and each has an answer:
//!
//! * **A refusal landed.** A deny rule added during the modal outranks the
//!   answer (ADR-0039: deny beats allow at any scope, and the user's own words
//!   outrank a mode or an answer given before them). The allowance is not
//!   recorded; the action is still refused on its next evaluation.
//! * **The same grant landed twice.** Two callers can now both prompt for one
//!   action, and the second answer would duplicate a rule the first already
//!   recorded. The duplicate is dropped rather than written, because the store
//!   already answers what the human just said. (No single-flight machinery:
//!   the prompt itself is serialised by its own mutex, so "two prompts at once"
//!   is two prompts in series, and the re-check makes the second a no-op.)

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use crate::rule_entry::RuleVerb;
use crate::store::canonical_key;
use crate::{
    Action, Decision, Error, GrantStore, Outcome, PermissionMode, PermissionPrompt, Proposals,
    PublicSitesScope, RuleMatch, RuleScope, ScopedRule, sensitive,
};

/// The store's lock, tolerating a poisoned mutex the way the rest of the tree
/// does (`lock().unwrap_or_else(|p| p.into_inner())`): a panic in one thread
/// must not turn every later permission check into a different kind of failure.
fn lock(store: &Mutex<GrantStore>) -> MutexGuard<'_, GrantStore> {
    store
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What phase 1 found, without borrowing the store.
enum Early {
    /// Already granted, by the named path (the log's `via` value).
    Allowed(&'static str, bool),
    /// A deny rule refuses it (no prompt).
    DeniedByRule,
    /// Neither: a human (or yolo) has to answer.
    Ask,
}

/// Phase 1: read the store's answer under the lock and hand back the lock.
///
/// Deliberately one function: the whole point of gh #630 is that there is
/// exactly one place that decides whether a prompt is needed, and it runs with
/// the lock held for a handful of comparisons.
fn decide(store: &GrantStore, project_dir: &Path, action: &Action) -> Early {
    if store.is_allowed(project_dir, action) {
        // Gh #258: the pipeline path, cheapest first (rule, trust, or stored
        // pattern - the detail names the action shape).
        // Gh #259: an allow rule's allowance is flagged for the log.
        let allowed_by_rule = store.rule_decision(project_dir, action) == RuleMatch::Allow;
        let via = if allowed_by_rule {
            "rule.allow"
        } else if store.is_trusted_here(project_dir) {
            "trust.allow"
        } else if let Action::Net {
            host,
            public_site: true,
        } = action
            && !store.net_host_saved(&canonical_key(project_dir), host)
            && !store.public_sites(project_dir).is_empty()
        {
            // Gh #777: the open-ended choice covered this host, not a saved
            // pattern naming it.
            "public_sites.allow"
        } else {
            "pattern.allow"
        };
        return Early::Allowed(via, allowed_by_rule);
    }
    // A deny rule refuses without prompting (permission-UX plan §3.2; and in
    // yolo mode too: the user's own words outrank a mode that answers prompts,
    // ADR-0042).
    if store.rule_denied(project_dir, action) {
        return Early::DeniedByRule;
    }
    Early::Ask
}

/// What phase 3 did with an "always" answer.
enum Recorded {
    /// The rule was written.
    Written,
    /// The store already allowed this action: another grant landed while the
    /// modal was open, so this answer would have duplicated it.
    AlreadyGranted,
    /// A refusal landed during the modal and outranks the answer.
    Refused,
}

/// Record an "always" answer against the store as it is **now** (phase 3).
///
/// The answer is applied to the store as it stands, not to a snapshot: a deny
/// rule that landed while the modal was open wins, and a grant that landed makes
/// this answer a no-op rather than a duplicate.
fn record_always(
    store: &mut GrantStore,
    project_dir: &Path,
    action: &Action,
    pattern: &str,
) -> Result<Recorded, Error> {
    if store.rule_denied(project_dir, action) {
        lca_debug::permissions::event("prompt.superseded", &action.display());
        return Ok(Recorded::Refused);
    }
    if store.is_allowed(project_dir, action) {
        // Someone else recorded an equivalent grant while this modal was open.
        lca_debug::permissions::event("prompt.duplicate", &action.display());
        return Ok(Recorded::AlreadyGranted);
    }
    match RuleVerb::for_action(action.kind()) {
        None => store.approve_net_pattern(project_dir, pattern)?,
        Some(verb) => {
            store.approve_pattern(project_dir, ScopedRule::new(verb, pattern.to_string()))?
        }
    }
    Ok(Recorded::Written)
}

/// Run the authorize flow for one action: review a changed proposal set
/// first (FR-PERM-10), then consult the store, then prompt if needed
/// (FR-TOOL-3's approval path; a hook denial is upstream of this and never
/// reaches the prompt, FR-CORE-10).
///
/// The store is locked three times, never across the human: see the module
/// docs. The prompt is the caller's to lock; holding *it* across the modal is
/// what keeps one modal on screen at a time, and it is a leaf lock - nothing
/// inside it reaches for the store.
///
/// # Errors
///
/// [`Error`] from the store: a rule that cannot be saved, or a store file that
/// cannot be written. A failed write leaves the store as it was (gh #630).
pub fn authorize(
    store: &Mutex<GrantStore>,
    project_dir: &Path,
    action: &Action,
    proposals: Option<&Proposals>,
    prompt: &mut dyn PermissionPrompt,
    annotations: Option<&lca_protocol::ToolAnnotations>,
) -> Result<Outcome, Error> {
    authorize_until(
        store,
        project_dir,
        action,
        proposals,
        prompt,
        annotations,
        None,
    )
}

/// [`authorize`] with a deadline on the human (gh #634).
///
/// The deadline reaches the prompt through
/// [`PermissionPrompt::ask_until`]: a caller that abandons its work at an
/// instant must not leave an answer slot waiting, because the prompt is one
/// object behind one lock. `None` is the ordinary "wait for the human".
///
/// It bounds the **ask**, which is the only human seam this flow reaches for a
/// `net` consent: a proposal review happens before it and has its own call, and
/// the only caller that passes a deadline today (`webfetch`) declares no
/// proposals, so no review modal can precede its ask.
///
/// # Errors
///
/// As [`authorize`].
pub fn authorize_until(
    store: &Mutex<GrantStore>,
    project_dir: &Path,
    action: &Action,
    proposals: Option<&Proposals>,
    prompt: &mut dyn PermissionPrompt,
    annotations: Option<&lca_protocol::ToolAnnotations>,
    deadline: Option<std::time::Instant>,
) -> Result<Outcome, Error> {
    // --- phase 1: review the proposal set, then let the store answer ---------
    let mut reviewed = false;
    let pending_review = {
        let guard = lock(store);
        match proposals {
            Some(proposals) => {
                let diff = guard.proposal_diff(project_dir, proposals);
                if diff.is_empty() {
                    None
                } else {
                    reviewed = true;
                    Some(diff)
                }
            }
            None => None,
        }
    };
    // --- phase 2a: the proposal review is a human modal too ------------------
    if let Some(diff) = pending_review {
        let approve = prompt.review_proposals(&diff);
        // --- phase 3a: apply against the store as it is now ------------------
        let mut guard = lock(store);
        if approve && let Some(proposals) = proposals {
            guard.apply_proposals(project_dir, proposals)?;
        }
    }

    // --- phase 1: the store's own answer ------------------------------------
    let early = {
        let guard = lock(store);
        decide(&guard, project_dir, action)
    };
    match early {
        Early::Allowed(via, allowed_by_rule) => {
            lca_debug::permissions::event(via, &action.display());
            return Ok(Outcome {
                allowed: true,
                prompted: false,
                reviewed,
                stored_pattern: None,
                denied_by_rule: false,
                allowed_by_rule,
                yolo: false,
                auto_approved: false,
            });
        }
        Early::DeniedByRule => {
            lca_debug::permissions::event("rule.deny", &action.display());
            return Ok(Outcome {
                allowed: false,
                prompted: false,
                reviewed,
                stored_pattern: None,
                denied_by_rule: true,
                allowed_by_rule: false,
                yolo: false,
                auto_approved: false,
            });
        }
        Early::Ask => {}
    }

    // R3's fatigue cut: a read outside the workspace never prompts. The
    // model needs to find its bearings, and a deny rule has already had its
    // say above. Nothing is recorded: no user decision was made. Gh #215:
    // sensitive filenames skip the cut - credential reads prompt even
    // in-workspace, falling through to yolo or the modal below.
    if matches!(action, Action::ReadPath { path } if !sensitive::is_sensitive(path)) {
        lca_debug::permissions::event("read.cut", &action.display());
        return Ok(Outcome {
            allowed: true,
            prompted: false,
            reviewed,
            stored_pattern: None,
            denied_by_rule: false,
            allowed_by_rule: false,
            yolo: false,
            auto_approved: false,
        });
    }
    // An ordinary write inside the project never prompts either. It gets here
    // only so that a deny rule can refuse it above (gh #764).
    if let Action::WritePath { path } = action
        && ordinary_project_write(path, project_dir)
    {
        lca_debug::permissions::event("write.cut", &action.display());
        return Ok(Outcome {
            allowed: true,
            prompted: false,
            reviewed,
            stored_pattern: None,
            denied_by_rule: false,
            allowed_by_rule: false,
            yolo: false,
            auto_approved: false,
        });
    }
    // Gh #258: the escalation itself is the event (the prompt's answer lands
    // below as a prompt.* event).
    if matches!(action, Action::ReadPath { .. }) {
        lca_debug::permissions::event("sensitive.ask", &action.display());
    }

    // ADR-0042's addendum (gh #757): yolo answers the remaining prompts for
    // this run only. Nothing is persisted; the caller records the approval as
    // `auto_once` in the session log. Explicit deny rules still deny.
    let yolo = {
        let guard = lock(store);
        guard.permission_mode() == PermissionMode::Yolo
    };
    if yolo {
        // Gh #215: yolo auto-approves sensitive reads like any other
        // prompt, but the approval is loud in the log - credentials
        // reaching a provider on a mode flag deserve a paper trail.
        if matches!(action, Action::ReadPath { path } if sensitive::is_sensitive(path)) {
            tracing::warn!(
                "yolo auto-approved a sensitive file read: {}",
                action.display()
            );
        }
        let denied = {
            let mut guard = lock(store);
            // A refusal that landed since phase 1 still wins.
            let denied = guard.rule_denied(project_dir, action);
            if !denied && let Action::Net { host, .. } = action {
                // The request path reads the granted hosts, so a host needs an
                // entry. For this process only.
                guard.attach_session_net_pattern(project_dir, host)?;
            }
            denied
        };
        lca_debug::permissions::event("yolo.approve", &action.display());
        return Ok(Outcome {
            allowed: !denied,
            prompted: false,
            reviewed,
            stored_pattern: None,
            denied_by_rule: denied,
            allowed_by_rule: false,
            yolo: true,
            auto_approved: false,
        });
    }

    // --- phase 2b: the human, with the store free ---------------------------
    // Gh #258: the prompt's answer, whatever it was - the one event per
    // evaluation that always fires when a human (or yolo) decides.
    let decision = prompt.ask_until(action, annotations, deadline);
    // Phase 3: apply the answer to the store as it is now. `Always` has its own path (`record_always`).
    if matches!(
        decision,
        Decision::Once | Decision::AutoOnce | Decision::TrustFolder
    ) {
        let mut guard = lock(store);
        if decision == Decision::TrustFolder {
            guard.trust_for_session(project_dir);
        }
        if guard.rule_denied(project_dir, action) {
            lca_debug::permissions::event("prompt.superseded", &action.display());
            return Ok(Outcome {
                allowed: false,
                prompted: true,
                reviewed,
                stored_pattern: None,
                denied_by_rule: true,
                allowed_by_rule: false,
                yolo: false,
                auto_approved: false,
            });
        }
        // A host answer is a session allowance (gh #31), for "trust folder" too. Not for the countdown:
        // nobody saw that question, so its caller carries the approval for the one request (gh #717).
        if decision != Decision::AutoOnce
            && let Action::Net { host, .. } = action
        {
            guard.attach_session_net_pattern(project_dir, host)?;
        }
    }
    let outcome = match decision {
        Decision::Denied => Outcome {
            allowed: false,
            prompted: true,
            reviewed,
            stored_pattern: None,
            denied_by_rule: false,
            allowed_by_rule: false,
            yolo: false,
            auto_approved: false,
        },
        Decision::Once => Outcome {
            allowed: true,
            prompted: true,
            reviewed,
            stored_pattern: None,
            denied_by_rule: false,
            allowed_by_rule: false,
            yolo: false,
            auto_approved: false,
        },
        // Gh #636 §3: the interface's countdown answered with no human there.
        // The allowance is `Once`'s (it must not persist anything), and the
        // outcome carries the fact so the record and the transcript can say it.
        Decision::AutoOnce => Outcome {
            allowed: true,
            prompted: true,
            reviewed,
            stored_pattern: None,
            denied_by_rule: false,
            allowed_by_rule: false,
            yolo: false,
            auto_approved: true,
        },
        Decision::TrustFolder => Outcome {
            allowed: true,
            prompted: true,
            reviewed,
            stored_pattern: None,
            denied_by_rule: false,
            allowed_by_rule: false,
            yolo: false,
            auto_approved: false,
        },
        Decision::PublicSites(scope) => {
            let scope = match scope {
                PublicSitesScope::Project => RuleScope::Project,
                PublicSitesScope::Everywhere => RuleScope::Global,
            };
            if !matches!(
                action,
                Action::Net {
                    public_site: true,
                    ..
                }
            ) {
                // Only a faulty caller sends this answer to another question.
                Outcome {
                    allowed: false,
                    prompted: true,
                    reviewed,
                    stored_pattern: None,
                    denied_by_rule: false,
                    allowed_by_rule: false,
                    yolo: false,
                    auto_approved: false,
                }
            } else {
                // Apply to the store as it is now: a refusal that landed
                // during the modal still wins.
                let refused = {
                    let mut guard = lock(store);
                    if guard.rule_denied(project_dir, action) {
                        true
                    } else {
                        guard.allow_public_sites(project_dir, scope)?;
                        false
                    }
                };
                if refused {
                    Outcome {
                        allowed: false,
                        prompted: true,
                        reviewed,
                        stored_pattern: None,
                        denied_by_rule: true,
                        allowed_by_rule: false,
                        yolo: false,
                        auto_approved: false,
                    }
                } else {
                    Outcome {
                        allowed: true,
                        prompted: true,
                        reviewed,
                        stored_pattern: Some(crate::PUBLIC_SITES.to_string()),
                        denied_by_rule: false,
                        allowed_by_rule: false,
                        yolo: false,
                        auto_approved: false,
                    }
                }
            }
        }
        Decision::Always => {
            let pattern = action.suggested_pattern();
            // Gh #630: the approval records the kind it was given for, against
            // the store as it is now - so a read approval cannot later approve
            // a write or a command (`ScopedRule`), a refusal that landed during
            // the modal wins, and a duplicate prompt's answer is dropped.
            let recorded = {
                let mut guard = lock(store);
                record_always(&mut guard, project_dir, action, &pattern)?
            };
            match recorded {
                Recorded::Refused => Outcome {
                    allowed: false,
                    prompted: true,
                    reviewed,
                    stored_pattern: None,
                    denied_by_rule: true,
                    allowed_by_rule: false,
                    yolo: false,
                    auto_approved: false,
                },
                Recorded::Written | Recorded::AlreadyGranted => Outcome {
                    allowed: true,
                    prompted: true,
                    reviewed,
                    stored_pattern: Some(pattern),
                    denied_by_rule: false,
                    allowed_by_rule: false,
                    yolo: false,
                    auto_approved: false,
                },
            }
        }
    };
    lca_debug::permissions::event(
        if outcome.allowed {
            "prompt.allow"
        } else {
            "prompt.deny"
        },
        &action.display(),
    );
    Ok(outcome)
}

/// A write below the project folder that needs no answer: not a credential file.
/// `path` is resolved already.
fn ordinary_project_write(path: &Path, project_dir: &Path) -> bool {
    let root = std::fs::canonicalize(project_dir).unwrap_or_else(|_| project_dir.to_path_buf());
    path.starts_with(&root)
        && !sensitive::is_sensitive(path)
        && !sensitive::is_project_settings(path, &root)
}
