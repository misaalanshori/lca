//! Saved permission rules: one listing and removal surface for `/permissions`,
//! `/grants`, and `lca permissions` (gh #751).

use std::path::Path;

use lca_permissions::rule_entry::RuleVerb;
use lca_permissions::{GrantStore, RuleDecision, RuleScope, RuleView, ScopedRule};

/// Remove one rule that was named by the user but could not be found or saved.
#[derive(Debug)]
pub(crate) enum RemoveError {
    /// No rule matches; the text says what exists instead.
    NotFound(String),
    /// The store could not be written; its text says nothing was changed.
    Store(lca_permissions::Error),
}

impl std::fmt::Display for RemoveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RemoveError::NotFound(text) => f.write_str(text),
            RemoveError::Store(err) => write!(f, "could not remove the rule: {err}"),
        }
    }
}

/// The word `/permissions` and `/grants` show for a rule's scope.
pub(crate) fn scope_word(scope: RuleScope) -> &'static str {
    match scope {
        RuleScope::Session => "session",
        RuleScope::Project => "project",
        RuleScope::Global => "global",
    }
}

/// The word the interface shows for a rule's decision.
pub(crate) fn decision_word(decision: RuleDecision) -> &'static str {
    match decision {
        RuleDecision::Allow => "allow",
        RuleDecision::Deny => "deny",
    }
}

/// `[global] deny shell git push*`, one per rule, in the store's order.
pub(crate) fn lines(store: &GrantStore, cwd: &Path) -> Vec<String> {
    store
        .rules(cwd)
        .into_iter()
        .map(|rule| {
            format!(
                "[{}] {} {}",
                scope_word(rule.scope),
                decision_word(rule.decision),
                rule.label()
            )
        })
        .collect()
}

fn listed_rule(text: &str) -> (Option<RuleVerb>, String) {
    let trimmed = text
        .strip_suffix(" (legacy: reads only)")
        .unwrap_or(text)
        .trim();
    let mut words = trimmed.splitn(2, char::is_whitespace);
    let first = words.next().unwrap_or("");
    let rest = words.next().unwrap_or("").trim();
    let verb = match first.to_ascii_lowercase().as_str() {
        "read" => Some(RuleVerb::Read),
        "write" => Some(RuleVerb::Write),
        "shell" => Some(RuleVerb::Shell),
        _ => None,
    };
    match verb {
        Some(verb) => (Some(verb), rest.to_string()),
        None => (None, trimmed.to_string()),
    }
}

fn removed_text(scope: RuleScope, decision: RuleDecision, rule: &RuleView) -> String {
    let label = rule.label();
    let scope = scope_word(scope);
    let decision_word = decision_word(decision);
    if decision == RuleDecision::Allow && rule.verb.is_none() {
        format!("removed the {scope} rule: {decision_word} {label} - it cannot be added again")
    } else {
        format!(
            "removed the {scope} rule: {decision_word} {label}. To add it back: \
             /permissions {scope} {decision_word} {label}"
        )
    }
}

fn not_found_text(
    store: &GrantStore,
    cwd: &Path,
    scope: RuleScope,
    decision: RuleDecision,
    typed: &str,
) -> String {
    let start = format!(
        "no {} rule matches: {} {typed}",
        scope_word(scope),
        decision_word(decision)
    );
    let all = lines(store, cwd);
    if all.is_empty() {
        format!("{start}. There are no permission rules.")
    } else {
        format!("{start}. These rules exist:\n{}", all.join("\n"))
    }
}

/// Remove one rule that the user named. `Ok` and `Err` are both text for the
/// user.
///
/// The rule is matched first as the list shows it, then as the user typed it
/// (`rule_entry::compile`, verb included). A pattern is never expanded.
pub(crate) fn remove(
    store: &mut GrantStore,
    cwd: &Path,
    scope: RuleScope,
    decision: RuleDecision,
    typed: &str,
) -> Result<String, RemoveError> {
    let typed = typed.trim();
    let mut candidates = vec![listed_rule(typed)];
    if let Ok(compiled) = lca_permissions::rule_entry::compile(typed, cwd) {
        candidates.push((compiled.verb, compiled.pattern));
    }
    let rules = store.rules(cwd);
    for (verb, pattern) in candidates {
        let Some(rule) = rules.iter().find(|rule| {
            rule.scope == scope
                && rule.decision == decision
                && rule.verb == verb
                && rule.pattern == pattern
        }) else {
            continue;
        };
        let target = ScopedRule {
            verb: rule.verb,
            pattern: rule.pattern.clone(),
        };
        return match store.remove_rule(cwd, scope, decision, target) {
            Ok(true) => Ok(removed_text(scope, decision, rule)),
            Ok(false) => Err(RemoveError::NotFound(not_found_text(
                store, cwd, scope, decision, typed,
            ))),
            Err(err) => Err(RemoveError::Store(err)),
        };
    }
    Err(RemoveError::NotFound(not_found_text(
        store, cwd, scope, decision, typed,
    )))
}

/// Remove one rule row from `/grants`, exactly the rule the row stands for.
pub(crate) fn remove_row(store: &mut GrantStore, cwd: &Path, rule: &RuleView) -> String {
    let target = ScopedRule {
        verb: rule.verb,
        pattern: rule.pattern.clone(),
    };
    match store.remove_rule(cwd, rule.scope, rule.decision, target) {
        Ok(true) => removed_text(rule.scope, rule.decision, rule),
        Ok(false) => "that rule was already gone".to_string(),
        Err(err) => format!("could not remove the rule: {err}"),
    }
}

/// `lca permissions list` / `lca permissions remove ...`.
pub(crate) fn run(data: &Path, cwd: &Path, cmd: &crate::cli_args::PermissionsCmd) -> i32 {
    use crate::cli_args::{DecisionArg, PermissionsCmd, StoredScope};
    let mut store = match GrantStore::open(&data.join("grants.json")) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("error: {err}");
            return crate::exit::INTERNAL;
        }
    };
    match cmd {
        PermissionsCmd::List => {
            let lines = lines(&store, cwd);
            if lines.is_empty() {
                println!("no permission rules");
            } else {
                for line in lines {
                    println!("{line}");
                }
            }
            crate::exit::OK
        }
        PermissionsCmd::Remove {
            scope,
            decision,
            rule,
        } => {
            let scope = match scope {
                StoredScope::Project => RuleScope::Project,
                StoredScope::Global => RuleScope::Global,
            };
            let decision = match decision {
                DecisionArg::Allow => RuleDecision::Allow,
                DecisionArg::Deny => RuleDecision::Deny,
            };
            let typed = rule.join(" ");
            match remove(&mut store, cwd, scope, decision, &typed) {
                Ok(text) => {
                    println!("{text}");
                    crate::exit::OK
                }
                Err(err @ RemoveError::NotFound(_)) => {
                    eprintln!("{err}");
                    crate::exit::USAGE
                }
                Err(err) => {
                    eprintln!("{err}");
                    crate::exit::INTERNAL
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> (std::path::PathBuf, std::path::PathBuf, GrantStore) {
        let root = lca_testkit::scratch_path(&format!("lca-permission-rules-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("project");
        std::fs::create_dir_all(&project).expect("mkdir");
        let store = GrantStore::open(&root.join("grants.json")).expect("open");
        (root, project, store)
    }

    // Verifies: gh #751 - a rule is found as listed and as it was typed,
    // including a verb in any case and a bare glob.
    #[test]
    fn a_rule_is_found_as_listed_and_as_typed() {
        let (root, project, mut store) = scratch("found");
        for text in ["shell git push*", "read secrets.txt", "*.env"] {
            let rule = lca_permissions::rule_entry::compile(text, &project).unwrap_or_else(|_| {
                lca_permissions::rule_entry::CompiledRule {
                    verb: None,
                    pattern: text.to_string(),
                    typed: text.to_string(),
                }
            });
            store
                .add_rule(&project, RuleScope::Project, RuleDecision::Deny, rule)
                .expect("add");
        }
        let listed = lines(&store, &project);
        assert!(
            listed
                .iter()
                .any(|line| line == "[project] deny shell git push*"),
            "listed form: {listed:?}"
        );
        // As typed, with the verb case-folded.
        remove(
            &mut store,
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            "Shell git push*",
        )
        .expect("removed shell");
        // As typed, a path compiled to the stored pattern.
        remove(
            &mut store,
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            "read secrets.txt",
        )
        .expect("removed read");
        // As listed, a bare deny.
        remove(
            &mut store,
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            "*.env",
        )
        .expect("removed bare");
        assert!(store.rules(&project).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #751 - removing one rule leaves the others in order.
    #[test]
    fn removing_one_rule_keeps_the_order_of_the_rest() {
        let (root, project, mut store) = scratch("order");
        for pattern in ["a*", "b*", "c*"] {
            store
                .add_rule(
                    &project,
                    RuleScope::Project,
                    RuleDecision::Deny,
                    ScopedRule::untyped(pattern),
                )
                .expect("add");
        }
        let before = lines(&store, &project);
        remove(
            &mut store,
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            "b*",
        )
        .expect("removed middle");
        let after = lines(&store, &project);
        let expected: Vec<String> = before
            .into_iter()
            .filter(|line| !line.ends_with(" b*"))
            .collect();
        assert_eq!(after, expected);
        let text = remove(
            &mut store,
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            "missing",
        )
        .expect_err("nothing matches")
        .to_string();
        assert!(text.contains("These rules exist:"), "{text}");
        assert!(text.contains("[project] deny a*"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies: gh #751 - a row removes exactly the rule it stands for, even
    // when another rule differs only in the verb.
    #[test]
    fn a_row_removes_exactly_the_rule_it_stands_for() {
        let (root, project, mut store) = scratch("row");
        for verb in [RuleVerb::Read, RuleVerb::Write] {
            store
                .add_rule(
                    &project,
                    RuleScope::Project,
                    RuleDecision::Allow,
                    ScopedRule::new(verb, "out/*.txt"),
                )
                .expect("add");
        }
        let rules = store.rules(&project);
        let read = rules
            .iter()
            .find(|rule| rule.verb == Some(RuleVerb::Read))
            .expect("read row");
        let report = remove_row(&mut store, &project, read);
        assert!(
            report.starts_with("removed the project rule: allow read"),
            "{report}"
        );
        let left = store.rules(&project);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].verb, Some(RuleVerb::Write));
        let _ = std::fs::remove_dir_all(&root);
    }
}
