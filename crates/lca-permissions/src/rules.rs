//! The allow/deny rules engine (ADR-0039): the rule types, glob matching,
//! and the session/project/global precedence order. Extracted from `lib.rs`
//! to keep the crate root under the house line ceiling; the behavior is
//! unchanged and `tests/rules.rs` proves the move.

use std::borrow::Cow;
use std::collections::BTreeSet;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ActionKind;
use crate::path_text::comparable;
use crate::rule_entry::RuleVerb;

/// An allow/deny rule's decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleDecision {
    /// Never run a matching action (no prompt).
    Allow,
    /// Always refuse a matching action (no prompt).
    Deny,
}

/// Where a rule lives (permission-UX plan §3.2): a session rule is gone on
/// exit, a project rule is scoped to one repository, a global rule is the
/// user's default across every project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleScope {
    /// In-memory only, this run.
    Session,
    /// Stored for this project.
    Project,
    /// Stored for every project (the global defaults).
    Global,
}

/// One stored rule: the glob **and the action kind it was written for**
/// (gh #630).
///
/// `verb: None` is a rule written before verbs existed - a version-1 store's
/// bare pattern. It keeps the meaning it had in the one direction that cannot
/// escalate: see [`ScopedRule::admits`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScopedRule {
    /// The action kind named by the verb, or `None` for a rule stored before
    /// verbs existed.
    pub verb: Option<RuleVerb>,
    /// The glob that will be matched, in the form the matcher compares.
    pub pattern: String,
}

impl ScopedRule {
    /// A rule about one action kind.
    #[must_use]
    pub fn new(verb: RuleVerb, pattern: impl Into<String>) -> ScopedRule {
        ScopedRule {
            verb: Some(verb),
            pattern: pattern.into(),
        }
    }

    /// A rule with no verb: every action kind, as rules meant before verbs
    /// existed (see `docs/security.md`).
    #[must_use]
    pub fn untyped(pattern: impl Into<String>) -> ScopedRule {
        ScopedRule {
            verb: None,
            pattern: pattern.into(),
        }
    }

    /// Whether this rule is about actions of `kind`.
    ///
    /// A verb is a bound: `read` admits reads and nothing else, so a `read`
    /// rule can no longer approve a write to the same path or a command whose
    /// text happens to end in the same suffix.
    ///
    /// A rule with **no** verb is a version-1 rule. It is admitted where its
    /// meaning cannot escalate and refused where it could have been an
    /// accident:
    ///
    /// * **deny** stays as broad as it was. Every kind. Narrowing a refusal is
    ///   a security regression, and a refusal that fires on something the user
    ///   did not name costs a prompt, not a breach.
    /// * **allow** is a read. The pattern recorded no kind, so the approval it
    ///   came from could have been a read (harmless), a write (prompt again -
    ///   the user learns the verb), or a command (prompt again). Never a
    ///   write-through, never a command.
    #[must_use]
    pub fn admits(&self, kind: ActionKind, decision: RuleDecision) -> bool {
        match self.verb {
            Some(verb) => verb.admits(kind),
            None => match decision {
                RuleDecision::Deny => true,
                RuleDecision::Allow => kind == ActionKind::ReadPath,
            },
        }
    }

    /// The rule as the interface shows it: `read *.py`, or the bare pattern with
    /// the fact that it predates verbs.
    #[must_use]
    pub fn label(&self) -> String {
        match self.verb {
            Some(verb) => format!("{verb} {}", self.pattern),
            None => format!("{} (legacy: reads only)", self.pattern),
        }
    }
}

impl From<&str> for ScopedRule {
    /// A bare string is a rule with no verb - the documented shape of a shell
    /// rule (`/permissions deny git push*`) and of every rule in a version-1
    /// store.
    fn from(pattern: &str) -> ScopedRule {
        ScopedRule::untyped(pattern)
    }
}

impl From<String> for ScopedRule {
    fn from(pattern: String) -> ScopedRule {
        ScopedRule::untyped(pattern)
    }
}

impl From<crate::rule_entry::CompiledRule> for ScopedRule {
    /// What `/permissions` and the prompt compiled, verb included. This is the
    /// conversion whose absence was the defect: the command path used to take
    /// `compiled.pattern` and leave the verb behind.
    fn from(compiled: crate::rule_entry::CompiledRule) -> ScopedRule {
        ScopedRule {
            verb: compiled.verb,
            pattern: compiled.pattern,
        }
    }
}

impl Serialize for ScopedRule {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.verb {
            // A verbless rule is written exactly as it always was - a bare
            // string - so a version-1 store round-trips unchanged and the file
            // shows the shape it always had.
            None => serializer.serialize_str(&self.pattern),
            Some(verb) => {
                use serde::ser::SerializeStruct as _;
                let mut rule = serializer.serialize_struct("rule", 2)?;
                rule.serialize_field("verb", &verb)?;
                rule.serialize_field("pattern", &self.pattern)?;
                rule.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for ScopedRule {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ScopedRule, D::Error> {
        /// A stored rule, old shape or new.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Stored {
            /// Written before verbs existed (version-1 store).
            Bare(String),
            /// Written with a verb.
            Typed {
                /// The action kind.
                verb: RuleVerb,
                /// The glob.
                pattern: String,
            },
        }
        Ok(match Stored::deserialize(deserializer)? {
            Stored::Bare(pattern) => ScopedRule::untyped(pattern),
            Stored::Typed { verb, pattern } => ScopedRule::new(verb, pattern),
        })
    }
}

/// One rule as shown by the interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleView {
    /// Where the rule lives.
    pub scope: RuleScope,
    /// Allow or deny.
    pub decision: RuleDecision,
    /// The glob it matches.
    pub pattern: String,
    /// The action kind it is about; `None` for a rule that predates verbs.
    pub verb: Option<RuleVerb>,
}

impl RuleView {
    /// The rule as the interface shows it (gh #630: the list says which kind
    /// each rule is about, so a `read` rule cannot be mistaken for a broad one).
    #[must_use]
    pub fn label(&self) -> String {
        match (self.verb, self.decision) {
            // A bare deny covers every kind (`ScopedRule::admits`), so it has no
            // limit to name.
            (None, RuleDecision::Deny) => self.pattern.clone(),
            _ => ScopedRule {
                verb: self.verb,
                pattern: self.pattern.clone(),
            }
            .label(),
        }
    }
}

/// A set of allow/deny rules (global or per-project).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct RuleSet {
    /// Rules that auto-approve a matching action.
    #[serde(default)]
    pub allow: BTreeSet<ScopedRule>,
    /// Rules that refuse a matching action.
    #[serde(default)]
    pub deny: BTreeSet<ScopedRule>,
}

/// What a rule set says about one action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuleMatch {
    /// A deny rule matched; refuse without prompting.
    Deny,
    /// An allow rule matched; run without prompting.
    Allow,
    /// No rule matched.
    None,
}

/// The rule decision for one action value: deny first, then allow, across
/// session, project, and global scopes (ADR-0039). A deny rule at any scope
/// beats every allow rule.
pub(crate) fn decide(
    kind: ActionKind,
    value: &str,
    session: &RuleSet,
    project: Option<&RuleSet>,
    global: &RuleSet,
) -> RuleMatch {
    let value = Compared::new(kind, value);
    let matches_any = |set: &BTreeSet<ScopedRule>, decision: RuleDecision| {
        set.iter()
            .any(|rule| rule.admits(kind, decision) && value.matches(&rule.pattern))
    };
    if matches_any(&session.deny, RuleDecision::Deny)
        || project.is_some_and(|rules| matches_any(&rules.deny, RuleDecision::Deny))
        || matches_any(&global.deny, RuleDecision::Deny)
    {
        return RuleMatch::Deny;
    }
    if matches_any(&session.allow, RuleDecision::Allow)
        || project.is_some_and(|rules| matches_any(&rules.allow, RuleDecision::Allow))
        || matches_any(&global.allow, RuleDecision::Allow)
    {
        return RuleMatch::Allow;
    }
    RuleMatch::None
}

/// An action's value, ready to be compared with patterns. A path is compared
/// in one spelling per file; a command and a host are compared as they are.
pub(crate) struct Compared<'a> {
    is_path: bool,
    value: Cow<'a, str>,
}

impl<'a> Compared<'a> {
    /// Normalise `value` for the kind of action it belongs to.
    pub(crate) fn new(kind: ActionKind, value: &'a str) -> Compared<'a> {
        let is_path = matches!(kind, ActionKind::ReadPath | ActionKind::WritePath);
        let value = if is_path {
            comparable(value)
        } else {
            Cow::Borrowed(value)
        };
        Compared { is_path, value }
    }

    /// Whether `pattern` matches this value.
    pub(crate) fn matches(&self, pattern: &str) -> bool {
        if self.is_path {
            wildcard_match(comparable(pattern).as_ref(), self.value.as_ref())
        } else {
            wildcard_match(pattern, self.value.as_ref())
        }
    }
}

/// Whether a stored approval, or an approved proposal set, covers this value.
pub(crate) fn approves(
    patterns: &BTreeSet<ScopedRule>,
    proposals: &BTreeSet<String>,
    kind: ActionKind,
    value: &str,
) -> bool {
    let compared = Compared::new(kind, value);
    // gh #630: an approval is about the kind it was approved for.
    // `Always` on a read stores a read rule, so the same path can no
    // longer be written, and no command whose text ends in it runs.
    // The user approved this text, not a pattern: a `*` in it is a `*` (gh #757).
    let approved = patterns
        .iter()
        .any(|rule| rule.admits(kind, RuleDecision::Allow) && rule.pattern == value);
    // A proposal set is approved as a set, notes and all: it keeps
    // the broad meaning it has always had (see the field's docs).
    approved || proposals.iter().any(|pattern| compared.matches(pattern))
}

/// Shell-style matching: `*` matches any run of characters, everything else
/// is exact. Exact patterns stay exact, so `git status` never becomes
/// `git push` (threat model: broad patterns are the weak point).
pub fn wildcard_match(pattern: &str, value: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let v: Vec<char> = value.chars().collect();
    let (mut pi, mut vi) = (0usize, 0usize);
    let (mut star, mut backtrack) = (None, 0usize);
    while vi < v.len() {
        if pi < p.len() && (p[pi] == v[vi]) {
            pi += 1;
            vi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            backtrack = vi;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            backtrack += 1;
            vi = backtrack;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}
