//! A copy of the rules that decide reads in one project (gh #759).

use std::collections::BTreeSet;
use std::path::Path;

use crate::ActionKind;
use crate::rules::{self, RuleMatch, ScopedRule};
use crate::sensitive;

/// A copy of the rules that decide reads in one project. Owned, so a search
/// holds no lock on the store.
#[derive(Debug, Clone, Default)]
pub struct ReadFilter {
    /// Session-scoped rules.
    pub(crate) session: rules::RuleSet,
    /// Project-scoped rules.
    pub(crate) project: rules::RuleSet,
    /// Global rules.
    pub(crate) global: rules::RuleSet,
    /// Paths approved with "Always".
    pub(crate) patterns: BTreeSet<ScopedRule>,
    /// Patterns of an approved proposal set.
    pub(crate) proposals: BTreeSet<String>,
}

/// What `read` would do with a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadVerdict {
    /// It runs without a question.
    Allowed,
    /// It asks first: a credential file name that nothing approved.
    NeedsApproval,
    /// A deny rule refuses it.
    Denied,
}

impl ReadFilter {
    /// The verdict for one resolved path.
    #[must_use]
    pub fn verdict(&self, path: &Path) -> ReadVerdict {
        let kind = ActionKind::ReadPath;
        let value = path.display().to_string(); // what `Action::ReadPath` compares
        match rules::decide(
            kind,
            &value,
            &self.session,
            Some(&self.project),
            &self.global,
        ) {
            RuleMatch::Deny => return ReadVerdict::Denied,
            RuleMatch::Allow => return ReadVerdict::Allowed,
            RuleMatch::None => {}
        }
        if !sensitive::is_sensitive(path)
            || rules::approves(&self.patterns, &self.proposals, kind, &value)
        {
            ReadVerdict::Allowed
        } else {
            ReadVerdict::NeedsApproval
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule_entry::RuleVerb;
    use crate::{GrantStore, RuleDecision, RuleScope};

    // Verifies: gh #759 - a deny rule beats an approval, and a credential name
    // needs approval until an "Always" covers it.
    #[test]
    fn a_deny_rule_beats_an_approval_and_a_credential_name_needs_one() {
        let root = lca_testkit::scratch_path("lca-read-filter-test");
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("mkdir");
        let store_path = root.join("grants.json");
        let mut store = GrantStore::open(&store_path).expect("open");
        let secret = std::fs::canonicalize(&project)
            .expect("canonical")
            .join(".env");
        let ordinary = project.join("notes.txt");
        store
            .approve_pattern(
                &project,
                ScopedRule::new(RuleVerb::Read, secret.display().to_string()),
            )
            .expect("approve");
        let filter = store.read_filter(&project);
        assert_eq!(filter.verdict(&secret), ReadVerdict::Allowed);
        assert_eq!(filter.verdict(&ordinary), ReadVerdict::Allowed);

        store
            .add_rule(
                &project,
                RuleScope::Project,
                RuleDecision::Deny,
                ScopedRule::new(RuleVerb::Read, format!("*{}", ".env")),
            )
            .expect("deny");
        let filter = store.read_filter(&project);
        assert_eq!(
            filter.verdict(&secret),
            ReadVerdict::Denied,
            "a deny rule beats the approval"
        );

        let mut fresh = GrantStore::open(&root.join("fresh.json")).expect("open fresh");
        fresh
            .add_rule(
                &project,
                RuleScope::Session,
                RuleDecision::Allow,
                ScopedRule::new(RuleVerb::Read, "*notes.txt"),
            )
            .expect("allow");
        let filter = fresh.read_filter(&project);
        assert_eq!(filter.verdict(&secret), ReadVerdict::NeedsApproval);
        assert_eq!(filter.verdict(&ordinary), ReadVerdict::Allowed);
    }
}
