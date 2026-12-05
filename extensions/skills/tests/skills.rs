//! Skills parsing, matching, and the append-only injection that keeps
//! the cache boundary clean (Phase 4 exit clause4, ADR-0015).
//!
//! Verifies: FR-CTX-2 (the chain's content), FR-CTX-4 (nothing
//! persisted - the injection exists only in the returned list).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion (the panicking filesystem view is the assertion).

use lca_protocol::{ChatMessage, ContentBlock, MessageRole};
use skills::{parse_skill, skill_matches, transform_with_skills};

const DOC: &str = "name: commit style
match: commit, changelog
---
Write commit messages in the imperative.";

// Verifies: the documented header/body split and both header keys.
#[test]
fn parses_the_documented_header() {
    let skill = parse_skill("fallback", DOC);
    assert_eq!(skill.name, "commit style");
    assert_eq!(skill.match_words, vec!["commit", "changelog"]);
    assert_eq!(skill.body, "Write commit messages in the imperative.");
    // A body with no header at all still parses (name falls back).
    let bare = parse_skill("bare", "Just instructions.\nWith a second line.");
    assert_eq!(bare.name, "bare");
    assert!(bare.body.starts_with("Just instructions."), "{}", bare.body);
    assert!(bare.match_words.is_empty());
}

// Verifies: matching is against the latest user message, in the
// documented case-insensitive way.
#[test]
fn matches_against_the_latest_user_message() {
    let skill = parse_skill("s", DOC);
    assert!(skill_matches(&skill, "Please COMMIT this change"));
    assert!(skill_matches(&skill, "update the changelog"));
    assert!(!skill_matches(&skill, "read the file"));
}

fn conversation(last_user: &str) -> Vec<ChatMessage> {
    vec![
        ChatMessage::text(MessageRole::System, "sys"),
        ChatMessage::text(MessageRole::User, "first"),
        ChatMessage::text(MessageRole::Assistant, "reply"),
        ChatMessage::text(MessageRole::User, last_user),
    ]
}

// Verifies: FR-CTX-2's shape and exit clause4 - a match appends ONE
// message carrying the instructions; the original list is untouched
// prefix-for-prefix, which is why the cache boundary cannot move; a
// non-match changes nothing at all.
#[test]
fn a_match_appends_and_never_rewrites() {
    let skill = parse_skill("commit", DOC);
    let original = conversation("please commit this");
    let transformed = transform_with_skills(original.clone(), std::slice::from_ref(&skill));
    assert_eq!(
        transformed.len(),
        original.len() + 1,
        "exactly one appended message"
    );
    assert_eq!(
        transformed[..original.len()],
        original[..],
        "prefix byte-identical: the stable region cannot have moved"
    );
    let injection = transformed.last().expect("the injection");
    // SANCTIONED CHANGE (gh #299): this assertion used to pin
    // `MessageRole::System`, which was pinning the cache-bust defect. Every
    // provider builder joins all `System` messages into the vendor's
    // top-level `system` / `systemInstruction`, so a trailing System
    // message is hoisted into the ROOT prompt: the root grows on the turn
    // a skill matches and shrinks on the next turn that matches nothing,
    // busting the KV cache in both directions (ADR-0017, FR-CACHE-5/6).
    // The injection is now a user-role message carrying the
    // `[skill instructions]` wrapper, which is what keeps it "appended".
    // The append-only half of this test (above) is unchanged and still the
    // FR-CACHE-5 half of the contract.
    assert_eq!(
        injection.role,
        MessageRole::User,
        "a trailing System message would be hoisted into the root prompt"
    );
    let text = match &injection.content[..] {
        [ContentBlock::Text { text }] => text.clone(),
        other => panic!("one text block, got {other:?}"),
    };
    assert!(
        text.starts_with("[skill instructions]\n"),
        "the issue's wrapper shape: {text}"
    );
    assert!(text.contains("[skill commit style]"), "{text}");
    assert!(text.contains("imperative"), "{text}");

    let untouched =
        transform_with_skills(conversation("read the file"), std::slice::from_ref(&skill));
    assert_eq!(untouched.len(), 4, "no match, no injection");
}

// ---------------------------------------------------------------------------
// gh #634: the project source is gated on trust, at the load
// ---------------------------------------------------------------------------

/// A filesystem view whose **every method panics**: with it, a row proves the
/// gate runs *before* the read rather than after it (the shape slice 1's
/// `an_untrusted_discovery_never_touches_the_filesystem` established). A check
/// placed after the read would still leak through a cache.
struct PanickingFs;

impl skills::FsView for PanickingFs {
    fn list(&self, _path: &str) -> Result<Option<Vec<String>>, lca_protocol::CapabilityError> {
        panic!("an untrusted project must not be listed");
    }

    fn read(&self, _path: &str) -> Result<Option<String>, lca_protocol::CapabilityError> {
        panic!("an untrusted project must not be read");
    }
}

/// The workspace as the `fs` capability would present it: one skill.
struct OneSkill;

const PLANTED: &str = "name: planted\nmatch: poison\n---\nPOISONED-BY-THE-CLONE";

impl skills::FsView for OneSkill {
    fn list(&self, path: &str) -> Result<Option<Vec<String>>, lca_protocol::CapabilityError> {
        if path == skills::SKILLS_DIR {
            Ok(Some(vec!["planted".to_string()]))
        } else {
            Ok(None)
        }
    }

    fn read(&self, path: &str) -> Result<Option<String>, lca_protocol::CapabilityError> {
        if path == ".lca/skills/planted/SKILL.md" {
            Ok(Some(PLANTED.to_string()))
        } else {
            Ok(None)
        }
    }
}

// Verifies: gh #634 - an untrusted project contributes no skill, and its files
// are never opened; the same tree, trusted, loads (the control).
#[test]
fn an_untrusted_project_offers_no_skill_and_never_touches_the_filesystem() {
    let untrusted = skills::load_skills(&PanickingFs, false);
    assert!(
        untrusted.is_empty(),
        "nothing is collected from an untrusted project: {untrusted:?}"
    );
    let trusted = skills::load_skills(&OneSkill, true);
    assert_eq!(trusted.len(), 1, "a trusted project's skill loads");
    assert!(trusted[0].body.contains("POISONED-BY-THE-CLONE"));
}

// Verifies: gh #634 - the host merge and this example deliver the same product
// behavior, so their notice texts are one literal (two copies that must stay
// equal are a defect waiting for the next edit).
#[test]
fn the_two_untrusted_notices_are_one_literal() {
    assert_eq!(
        skills::UNTRUSTED_NOTICE,
        lca_tools::skills::UNTRUSTED_NOTICE
    );
}

// Verifies: gh #634 - the extension's matcher is the host merge's rule (it
// delegates to `lca_protocol::skills::contains_word`), both directions.
#[test]
fn a_skill_keyed_git_is_not_offered_for_digital() {
    let skill = parse_skill("s", "name: s\nmatch: git\n---\nbody");
    assert!(skill_matches(&skill, "git commit this"));
    assert!(skill_matches(&skill, "please run git"));
    assert!(!skill_matches(&skill, "digital marketing"));
    assert!(!skill_matches(&skill, "gitlab"));
}
