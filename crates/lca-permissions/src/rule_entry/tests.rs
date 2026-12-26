//! gh #261: what a user types compiles into a rule that actually matches.
//!
//! The rows split three ways: the compile step in isolation, the end-to-end
//! journey the issue filed (a deny rule stops the read), and the two neighbours
//! that must not move (the old workaround keeps working; deny still beats allow).

use std::path::PathBuf;

use super::{RuleRejection, RuleVerb, compile};
use crate::{Action, RuleDecision, RuleScope, wildcard_match};

/// A project root, absolute-shaped.
///
/// The compile step only uses it for documentation (`compile` deliberately does
/// not bake the project directory into a rule), so the literal is inert. It is
/// written Unix-shaped because the *pattern* rules are platform-independent by
/// design (see `an_absolute_path_is_not_prefixed`); a platform-shaped fixture
/// would suggest otherwise.
fn project() -> PathBuf {
    PathBuf::from("/home/me/proj")
}

/// The path a `read` action carries for `name` under the project.
///
/// Built with `join`, so the separator is whatever the platform uses — the
/// pattern side must match it without the fixture pretending to be Unix.
fn under_project(name: &str) -> PathBuf {
    project().join(name)
}

// ---------------------------------------------------------------- compiling

// Verifies: gh #261 - a relative path becomes a pattern that spans the
// directory, because the action's match value is an absolute path.
#[test]
fn a_relative_path_gains_a_leading_wildcard() {
    let rule = compile("read muffin-recipe.txt", &project()).expect("compiles");
    assert_eq!(rule.verb, Some(RuleVerb::Read));
    assert_eq!(rule.pattern, "*muffin-recipe.txt");
    // And it matches what the action actually carries.
    let action = Action::ReadPath {
        path: under_project("muffin-recipe.txt"),
    };
    assert!(
        wildcard_match(&rule.pattern, &action.match_value()),
        "the compiled pattern must match the resolved path: {}",
        action.match_value()
    );
}

// Verifies: gh #762 - without a home folder a `~/` rule is left as typed
// instead of being rewritten to `*~/...` with an invented home.
#[test]
fn a_tilde_without_a_home_folder_is_left_alone() {
    let pattern = super::compile_path("~/x", &project(), None, RuleVerb::Read).expect("compiles");
    assert_eq!(pattern, "*~/x");
}

// Verifies: gh #261 design point 2 - the same for a write rule.
#[test]
fn a_relative_write_path_gains_a_leading_wildcard() {
    let rule = compile("write out/report.txt", &project()).expect("compiles");
    assert_eq!(rule.verb, Some(RuleVerb::Write), "write is its own verb");
    assert_eq!(rule.pattern, "*out/report.txt");
    let action = Action::WritePath {
        path: under_project("out/report.txt"),
    };
    assert!(wildcard_match(&rule.pattern, &action.match_value()));
}

// Verifies: gh #261 design point 6 - the `*muffin-recipe.txt` workaround keeps
// working byte-for-byte. An anchored pattern is not rewritten.
#[test]
fn an_already_anchored_glob_passes_through_untouched() {
    // `read /nonexistent-762/*` is the case that went red on Windows: a
    // leading `/` is absolute-shaped to the user on every platform, so it must
    // pass through as typed. `Path::is_absolute` alone said otherwise on
    // Windows. The path does not exist so no platform's symlinked `/etc`
    // rewrites it (gh #762 resolves links in the fixed part).
    for typed in [
        "read *muffin-recipe.txt",
        "read /nonexistent-762/*",
        "write /nonexistent-762/**/*.log",
    ] {
        let rule = compile(typed, &project()).expect("compiles");
        let expected = typed.split_once(' ').expect("verb and path").1;
        assert_eq!(
            rule.pattern, expected,
            "`{typed}` must store its path unchanged"
        );
    }
}

// Verifies: gh #261 design point 2 - an absolute path is compared as written.
#[test]
fn an_absolute_path_is_not_prefixed() {
    // The rule is platform-independent on purpose: an anchored pattern is stored
    // as typed, and it matches the path an action carries however that platform
    // spells an absolute path. This row asserts both halves without a `cfg!`
    // branch, because branching on the platform would have hidden exactly the
    // defect the Windows leg found.
    let rule = compile("read /nonexistent-762/hostname", &project()).expect("compiles");
    assert_eq!(rule.pattern, "/nonexistent-762/hostname");
    let action = Action::ReadPath {
        path: PathBuf::from("/nonexistent-762/hostname"),
    };
    assert!(
        wildcard_match(&rule.pattern, &action.match_value()),
        "the anchored rule matches the absolute path the action carries: {} vs {}",
        rule.pattern,
        action.match_value()
    );

    // And a relative rule still spans to an absolute match value, built with the
    // platform's own separator.
    let relative = compile("read muffin-recipe.txt", &project()).expect("compiles");
    let resolved = Action::ReadPath {
        path: under_project("muffin-recipe.txt"),
    };
    assert!(
        wildcard_match(&relative.pattern, &resolved.match_value()),
        "a relative rule matches the resolved path on this platform: {} vs {}",
        relative.pattern,
        resolved.match_value()
    );
}

// Verifies: gh #261 (the same regression, other direction) - a Windows drive
// path is anchored on every platform too, so a rule written on Windows keeps its
// meaning when the tree is read elsewhere.
#[test]
fn a_windows_drive_pattern_is_anchored_on_every_platform() {
    let rule = compile(r"read C:\Windows\hosts", &project()).expect("compiles");
    assert_eq!(rule.pattern, r"C:\Windows\hosts");
    // And a relative rule spans a Windows-shaped value too: `*` crosses `\`, so
    // `*muffin-recipe.txt` matches `C:\Users\me\proj\muffin-recipe.txt`. This is
    // the property that makes the relative rule portable without the compile step
    // needing to know the platform - asserted on any host, because it is a fact
    // about the matcher, not about the machine running the test.
    let relative = compile("read muffin-recipe.txt", &project()).expect("compiles");
    assert!(
        wildcard_match(&relative.pattern, r"C:\Users\me\proj\muffin-recipe.txt"),
        "a relative rule matches a Windows-shaped absolute path: {}",
        relative.pattern
    );
}

// Verifies: gh #261 - a bare glob (no verb) is unchanged: shell and net rules
// keep the exact semantics ADR-0039 and the threat model rely on.
#[test]
fn a_bare_glob_is_not_rewritten() {
    for typed in ["git push*", "npm run *", "example.com", "git status"] {
        let rule = compile(typed, &project()).expect("compiles");
        assert_eq!(rule.verb, None, "`{typed}` names no action kind");
        assert_eq!(rule.pattern, typed, "and its pattern is what was typed");
    }
}

// Verifies: gh #261 design point 1 - the confirmation can state both what was
// typed and what will be matched, so the line is unambiguous.
#[test]
fn the_compiled_rule_carries_what_was_typed() {
    let rule = compile("read muffin-recipe.txt", &project()).expect("compiles");
    assert_eq!(rule.typed, "read muffin-recipe.txt");
    assert_eq!(rule.pattern, "*muffin-recipe.txt");
    assert_ne!(
        rule.typed, rule.pattern,
        "when the two differ the confirmation must be able to say so"
    );
}

// ---------------------------------------------------------------- refusing

// Verifies: gh #261 design point 5 - a verb that names no action kind is
// refused with the accepted forms, rather than stored as a dead pattern.
#[test]
fn an_unknown_verb_is_refused() {
    let error = compile("raed muffin-recipe.txt", &project()).expect_err("not a verb");
    match &error {
        RuleRejection::UnknownVerb(word, suggestion) => {
            assert_eq!(word, "raed", "the refusal names what was typed");
            assert_eq!(suggestion, "read", "and what was probably meant");
        }
        // gh #261: a typo'd verb would today be stored as a *bare glob* and
        // never match a read. It must be refused instead.
        other => panic!("expected UnknownVerb, got {other:?}"),
    }
    let text = error.to_string();
    for expected in ["raed", "did you mean `read`", "write", "bare glob"] {
        assert!(
            text.contains(expected),
            "the refusal names `{expected}`: {text}"
        );
    }
}

// Verifies: gh #261 - a verb with nothing after it is refused.
#[test]
fn a_verb_without_a_path_is_refused() {
    let error = compile("read", &project()).expect_err("no path");
    assert!(
        matches!(error, RuleRejection::EmptyPattern(RuleVerb::Read)),
        "got {error:?}"
    );
    assert!(error.to_string().contains("needs a path"), "{error}");
}

// Verifies: gh #261 - a rule that matches everything is refused: it is not a
// rule about anything, and it is the widest possible deny dressed as a targeted
// one.
#[test]
fn a_pattern_of_only_wildcards_is_refused() {
    for typed in ["read *", "read **", "write *"] {
        let error = compile(typed, &project()).expect_err("matches everything");
        assert!(
            matches!(error, RuleRejection::MatchesEverything(_)),
            "`{typed}`: got {error:?}"
        );
        assert!(error.to_string().contains("every file"), "{error}");
    }
}

// Verifies: gh #261 - an empty payload is refused rather than storing `""`.
#[test]
fn an_empty_payload_is_refused() {
    assert!(compile("", &project()).is_err());
    assert!(compile("   ", &project()).is_err());
}

// ------------------------------------------------------------ end to end

/// A store in a scratch project, so the rows below exercise the real authorize
/// flow rather than a matcher in isolation.
fn scratch_store(tag: &str) -> (std::sync::Mutex<crate::GrantStore>, PathBuf, PathBuf) {
    let root = lca_testkit::scratch_path(&format!("lca-rule-entry-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store =
        std::sync::Mutex::new(crate::GrantStore::open(&root.join("grants.json")).expect("open"));
    (store, root, project)
}

struct NoPrompt;
impl crate::PermissionPrompt for NoPrompt {
    fn ask(&mut self, _action: &crate::Action) -> crate::Decision {
        crate::Decision::Denied
    }
    fn review_proposals(&mut self, _diff: &crate::ProposalDiff) -> bool {
        false
    }
}

// Verifies: gh #261 - **the issue's own journey.** `/permissions deny read
// muffin-recipe.txt` compiles to a rule, and a read of that file is refused.
//
// This is the row the brief calls the acceptance criterion: "typing the literal
// command makes the read stop", not "the glob form works".
#[test]
fn the_literal_read_command_stops_the_read() {
    let (store, root, project) = scratch_store("literal-read");
    let compiled = compile("read muffin-recipe.txt", &project).expect("compiles");
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            compiled.pattern.clone(),
        )
        .expect("add");

    let read = Action::ReadPath {
        path: project.join("muffin-recipe.txt"),
    };
    let mut prompt = NoPrompt;
    let outcome =
        crate::authorize(&store, &project, &read, None, &mut prompt, None).expect("authorize");
    assert!(
        !outcome.allowed(),
        "the deny rule must refuse the read of {}",
        read.match_value()
    );
    assert!(outcome.denied_by_rule, "and say it was a rule");
    assert!(!outcome.prompted, "a deny never prompts");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #261 - the same journey for a write.
#[test]
fn the_literal_write_command_stops_the_write() {
    let (store, root, project) = scratch_store("literal-write");
    let compiled = compile("write out/report.txt", &project).expect("compiles");
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            compiled.pattern.clone(),
        )
        .expect("add");
    let write = Action::WritePath {
        path: project.join("out/report.txt"),
    };
    let mut prompt = NoPrompt;
    let outcome =
        crate::authorize(&store, &project, &write, None, &mut prompt, None).expect("authorize");
    assert!(!outcome.allowed(), "the write is refused");
    assert!(outcome.denied_by_rule);
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #261 design point 6 - a rule stored in the old workaround form
// still matches after the fix. People learned `*muffin-recipe.txt` from this bug.
#[test]
fn the_old_workaround_form_still_matches() {
    let (store, root, project) = scratch_store("compat");
    // Stored literally, as a user would have typed it before this cycle.
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            "*muffin-recipe.txt",
        )
        .expect("add");
    let read = Action::ReadPath {
        path: project.join("muffin-recipe.txt"),
    };
    let mut prompt = NoPrompt;
    let outcome =
        crate::authorize(&store, &project, &read, None, &mut prompt, None).expect("authorize");
    assert!(!outcome.allowed(), "the workaround keeps working");
    assert!(outcome.denied_by_rule);
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #261 design point 4 - ADR-0039 precedence is untouched: a
// compiled deny still beats an allow for the same path.
#[test]
fn a_compiled_deny_still_beats_an_allow() {
    let (store, root, project) = scratch_store("precedence");
    let deny = compile("read muffin-recipe.txt", &project).expect("compiles");
    let allow = compile("read muffin-recipe.txt", &project).expect("compiles");
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Allow,
            allow.pattern.clone(),
        )
        .expect("allow");
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            deny.pattern.clone(),
        )
        .expect("deny");
    let read = Action::ReadPath {
        path: project.join("muffin-recipe.txt"),
    };
    let mut prompt = NoPrompt;
    let outcome =
        crate::authorize(&store, &project, &read, None, &mut prompt, None).expect("authorize");
    assert!(
        !outcome.allowed(),
        "deny beats allow for the same path, even when both were compiled from the \
         literal command"
    );
    assert!(outcome.denied_by_rule);
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #261 - and an allow compiled from the literal command actually
// allows, so the fix did not accidentally produce a pattern that matches
// nothing (which would look like "deny works" for the wrong reason).
#[test]
fn a_compiled_allow_actually_allows() {
    let (store, root, project) = scratch_store("allow");
    let allow = compile("read muffin-recipe.txt", &project).expect("compiles");
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Allow,
            allow.pattern,
        )
        .expect("allow");
    let read = Action::ReadPath {
        path: project.join("muffin-recipe.txt"),
    };
    let mut prompt = NoPrompt;
    let outcome =
        crate::authorize(&store, &project, &read, None, &mut prompt, None).expect("authorize");
    assert!(outcome.allowed(), "the allow rule allows");
    assert!(outcome.allowed_by_rule, "and says it was a rule");
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #261 - a rule about one file does not silently deny its
// neighbours. The leading `*` spans directories, not filenames.
#[test]
fn a_rule_does_not_capture_a_neighbouring_file() {
    let (store, root, project) = scratch_store("neighbour");
    let compiled = compile("read muffin-recipe.txt", &project).expect("compiles");
    store
        .lock()
        .unwrap()
        .add_rule(
            &project,
            RuleScope::Project,
            RuleDecision::Deny,
            compiled.pattern,
        )
        .expect("add");
    let other = Action::ReadPath {
        path: project.join("banana-bread.txt"),
    };
    let mut prompt = NoPrompt;
    let outcome =
        crate::authorize(&store, &project, &other, None, &mut prompt, None).expect("authorize");
    assert!(
        outcome.allowed(),
        "a rule about muffin-recipe.txt must not deny banana-bread.txt"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// Verifies: gh #261 - the near-miss refusal does not capture real shell rules.
//
// The typo *check* is deliberately narrow (one edit from `read` or `write`), and
// this row is the reason it has to be: refusing a legitimate command would block
// work the user meant to allow, which is worse than storing a rule that does not
// match. Anything that is not one slip from a verb stays a bare glob.
#[test]
fn a_real_command_is_not_mistaken_for_a_typo() {
    for typed in [
        "git push*",
        "npm run build",
        "cargo test",
        "rm -rf target", // `rm` is two edits from `read`
        "bread --toast", // contains but is not one edit from `read`
        "writer",        // singular-word, no space: not verb+path
        "go test ./...",
        "make install",
        "wget example.com", // `wget` is three edits from `write`
    ] {
        let rule = compile(typed, &project())
            .unwrap_or_else(|err| panic!("`{typed}` is a real command, refused: {err}"));
        assert_eq!(
            rule.verb, None,
            "`{typed}` names no action kind and must stay a bare glob"
        );
        assert_eq!(rule.pattern, typed);
    }
}

// Verifies: gh #261 - the verb is case-insensitive.
//
// `Read secrets.txt` is the same intent as `read secrets.txt`, and treating it as
// a bare glob would store a rule that matches nothing a read action carries - the
// silent no-op again, from a shift key. Found by this file's own near-miss row
// going red in the other direction.
#[test]
fn the_verb_is_case_insensitive() {
    for typed in ["Read secrets.txt", "READ secrets.txt", "Write out.txt"] {
        let rule = compile(typed, &project()).expect("a real verb, any case");
        assert!(
            rule.verb.is_some(),
            "`{typed}` names an action kind regardless of case"
        );
    }
    assert_eq!(
        compile("Read secrets.txt", &project())
            .expect("compiles")
            .pattern,
        "*secrets.txt",
        "and compiles exactly as the lower-case form does"
    );
}

// Verifies: gh #261 - a single typo in either verb is caught, and the
// suggestion is the verb the user meant.
#[test]
fn each_common_typo_shape_is_caught() {
    for (typed, expected) in [
        ("raed secrets.txt", "read"),   // transposition
        ("red secrets.txt", "read"),    // deletion
        ("reaad secrets.txt", "read"),  // insertion
        ("wrote secrets.txt", "write"), // substitution
        ("wite secrets.txt", "write"),  // deletion
    ] {
        match compile(typed, &project()) {
            Err(RuleRejection::UnknownVerb(_, suggestion)) => assert_eq!(
                suggestion, expected,
                "`{typed}` should suggest `{expected}`, suggested `{suggestion}`"
            ),
            other => panic!("`{typed}` must be refused as a near-miss, got {other:?}"),
        }
    }
}

// Verifies: gh #415 - "only wildcards" means *only* wildcards: a pattern of
// `* *` or `*?` matches every path just as `*` does, and the guard's `||` chain
// was mutable into `&&` (which no character can satisfy, so nothing was
// refused). The one-word cases were already pinned; these are the shapes that
// need the chain, not just its first clause.
#[test]
fn a_pattern_of_several_wildcards_is_still_just_wildcards() {
    for typed in ["read * *", "read *?", "write ? *"] {
        let error = compile(typed, &project()).expect_err("matches everything");
        assert!(
            matches!(error, RuleRejection::MatchesEverything(_)),
            "`{typed}`: got {error:?}"
        );
    }
    // A wildcard next to a real component is a rule about that component.
    assert_eq!(
        compile("read **/x", &project()).expect("anchored").pattern,
        "**/x"
    );
}

// Verifies: gh #415 - an absolute pattern is compared as written, whatever
// spelling the platform uses. A UNC path (`\\server\share\x`) starts with a
// backslash and is *not* `Path::is_absolute()` on Unix; the three-way guard on
// the absolute check had each `||` mutable, and any of those mutations sends
// the pattern to the `*`-anchoring branch, where it matches nothing.
#[test]
fn a_unc_path_is_kept_as_written() {
    let rule = compile(r"read \\server\share\x", &project()).expect("compiles");
    assert_eq!(
        rule.pattern, r"\\server\share\x",
        "a UNC path is absolute on every platform that reads the rule"
    );
}

// Verifies: gh #415 - `is_one_edit`'s transposition test is a *swap*: both
// characters must exchange places. `ab`→`bc` differs in two positions but is
// not a transposition, and a one-sided match is not one either.
#[test]
fn a_transposition_swaps_both_characters() {
    let one = |a: &str, b: &str| super::is_one_edit(&chars(a), &chars(b));
    assert!(one("ab", "ba"), "a real transposition");
    assert!(!one("ab", "bc"), "two substitutions, not a swap");
    assert!(!one("abc", "cba"), "two swaps are not one");
    assert!(one("abc", "bac"), "swapping the first pair is one");
    assert!(one("abc", "acb"), "and so is the last pair");
}

// Verifies: gh #415 - one insertion or one deletion, at either end: the walk's
// bound is `i < shorter.len() && j < longer.len()`, and a trailing insertion
// (`ab` → `abc`) is the shape that reaches the bounds.
#[test]
fn one_insertion_or_deletion_at_either_end() {
    let one = |a: &str, b: &str| super::is_one_edit(&chars(a), &chars(b));
    assert!(one("ab", "abc"), "appended");
    assert!(one("ab", "xab"), "prepended");
    assert!(one("ab", "axb"), "inserted in the middle");
    assert!(one("abc", "ab"), "deleted at the end");
    assert!(one("xab", "ab"), "deleted at the start");
    assert!(!one("ab", "abcd"), "two insertions");
    assert!(!one("ab", "abcd"), "and not one");
    assert!(!one("ab", "ab"), "identical words are not one edit apart");
}

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}
