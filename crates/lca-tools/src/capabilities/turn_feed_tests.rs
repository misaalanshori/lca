//! The session-turn feed's **host-side bound** (gh #354, ADR-0052): what a guest
//! may ask for, what it gets, and what happens when no feed is installed.
//!
//! The subect here is the engine, not the source: the rows install scripted
//! sources precisely so the clamps are exercised on data whose size is known.

use std::sync::Arc;

use lca_permissions::{Decision, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::ChatMessage;

use super::{Capabilities, CapabilityGrants, MAX_FEED_TEXT, MAX_TURN_TEXT, MAX_TURNS};
use super::{SharedTurns, TurnMessage, TurnSource};

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn engine(name: &str) -> Capabilities {
    let root = lca_testkit::scratch_path(&format!("lca-turns-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Capabilities::new(
        "handoff",
        CapabilityGrants::default(),
        ScopeRoots {
            workspace: root.join("project"),
            private: root.join("private"),
            home_config: root.join("config"),
            temp: root.join("tmp"),
            state_dir: root.join("data"),
        },
        Arc::new(std::sync::Mutex::new(Allow)),
        Arc::new(std::sync::Mutex::new(
            lca_permissions::GrantStore::open(&root.join("grants.json")).expect("store"),
        )),
        root.join("project"),
        None,
    )
}

/// A source that reports what it was asked and answers `turns`, so a row can
/// tell "the engine clamped the request" from "the source happened to stop".
struct Scripted {
    turns: usize,
    asked: std::sync::Mutex<Vec<usize>>,
}

impl Scripted {
    fn new(turns: usize) -> Arc<Scripted> {
        Arc::new(Scripted {
            turns,
            asked: std::sync::Mutex::new(Vec::new()),
        })
    }
}

fn message(text: &str) -> TurnMessage {
    TurnMessage {
        role: lca_protocol::MessageRole::User,
        text: text.to_string(),
        ..Default::default()
    }
}

impl TurnSource for Scripted {
    fn recent_turns(&self, max_turns: usize) -> Vec<Vec<TurnMessage>> {
        self.asked
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(max_turns);
        (0..self.turns)
            .map(|turn| vec![message(&format!("turn {turn}"))])
            .collect()
    }
}

// Verifies: gh #354 row 3 - a guest asking for `u32::MAX` gets the host's cap,
// and the source never even sees the inflated number.
#[test]
fn a_guest_asking_for_everything_gets_the_host_cap() {
    let cap = engine("cap-max");
    let source = Scripted::new(1_000);
    cap.set_turn_source(source.clone());
    let feed = cap.recent_turns(u32::MAX);
    assert_eq!(feed.len(), MAX_TURNS as usize, "clamped to the cap");
    assert_eq!(
        *source.asked.lock().unwrap(),
        vec![MAX_TURNS as usize],
        "the source was asked for the clamped number, not the guest's"
    );
}

// Verifies: gh #354 row 3 - `0` answers nothing, and the source is not asked at
// all (a guest's zero is not a request for "everything").
#[test]
fn zero_turns_answers_nothing() {
    let cap = engine("cap-zero");
    let source = Scripted::new(5);
    cap.set_turn_source(source.clone());
    assert!(cap.recent_turns(0).is_empty());
    assert!(
        source.asked.lock().unwrap().is_empty(),
        "a zero request never reaches the source"
    );
}

// Verifies: gh #354 - with no feed installed the import answers empty rather than
// failing: a host with no session has nothing to hand off.
#[test]
fn a_host_with_no_feed_installed_answers_empty() {
    let cap = engine("cap-none");
    assert!(cap.recent_turns(u32::MAX).is_empty());
}

// Verifies: gh #354 - one message's text is cut head and tail to the ceiling, so
// a single giant tool result cannot occupy the whole feed.
#[test]
fn a_huge_message_is_cut_to_the_per_message_ceiling() {
    struct Huge;
    impl TurnSource for Huge {
        fn recent_turns(&self, _max: usize) -> Vec<Vec<TurnMessage>> {
            vec![vec![TurnMessage {
                role: lca_protocol::MessageRole::Tool,
                text: format!("HEAD{}TAIL", "x".repeat(MAX_TURN_TEXT * 4)),
                ..Default::default()
            }]]
        }
    }
    let cap = engine("cap-huge");
    cap.set_turn_source(Arc::new(Huge));
    let feed = cap.recent_turns(1);
    assert_eq!(feed.len(), 1);
    assert!(
        feed[0].text.len() <= MAX_TURN_TEXT,
        "{} > {MAX_TURN_TEXT}",
        feed[0].text.len()
    );
    assert!(feed[0].text.starts_with("HEAD"), "the opening survives");
    assert!(feed[0].text.ends_with("TAIL"), "and the conclusion");
}

// Verifies: gh #354 - the byte budget is spent from the **newest** end and keeps
// whole turns: a 200-turn answer whose text would exceed `MAX_FEED_TEXT` keeps
// the most recent turns entire, and never begins inside a turn.
#[test]
fn the_byte_budget_keeps_whole_turns_from_the_newest_end() {
    struct Wide;
    impl TurnSource for Wide {
        fn recent_turns(&self, max_turns: usize) -> Vec<Vec<TurnMessage>> {
            (0..max_turns)
                .map(|turn| {
                    vec![
                        TurnMessage {
                            role: lca_protocol::MessageRole::User,
                            text: format!("q{turn}"),
                            ..Default::default()
                        },
                        // 8 KiB per turn, twice MAX_TURN_TEXT split over two
                        // messages, so 200 turns are far over the budget.
                        TurnMessage {
                            role: lca_protocol::MessageRole::Tool,
                            text: format!("a{turn}{}", "y".repeat(8 * 1024)),
                            ..Default::default()
                        },
                    ]
                })
                .collect()
        }
    }
    let cap = engine("cap-budget");
    cap.set_turn_source(Arc::new(Wide));
    let feed = cap.recent_turns(MAX_TURNS);
    let text: usize = feed.iter().map(|m| m.text.len()).sum();
    assert!(
        text <= MAX_FEED_TEXT,
        "{text} bytes must stay inside the {MAX_FEED_TEXT} budget"
    );
    assert!(!feed.is_empty(), "the budget never answers nothing");
    // Whole turns: the feed starts at a `user` message, never at the `tool`
    // result whose question was cut away.
    assert_eq!(
        feed[0].role,
        lca_protocol::MessageRole::User,
        "the feed begins at a turn boundary"
    );
    // Newest end: the last message is the newest turn's.
    assert!(
        feed.iter()
            .any(|m| m.text.starts_with(&format!("q{}", MAX_TURNS - 1))),
        "the newest turn is in the answer"
    );
    assert!(
        !feed.iter().any(|m| m.text.starts_with("q0")),
        "and the oldest is not: the budget was spent from the new end"
    );
    // A pair per turn, so a whole-turn answer is always even.
    assert_eq!(feed.len() % 2, 0, "turns survive as pairs: {}", feed.len());
}

// Verifies: gh #354 - a single turn larger than the whole budget still answers
// its newest messages rather than nothing, so a reader sees where the
// conversation ended.
#[test]
fn a_turn_larger_than_the_budget_answers_its_newest_messages() {
    struct OneBig;
    impl TurnSource for OneBig {
        fn recent_turns(&self, _max: usize) -> Vec<Vec<TurnMessage>> {
            vec![
                (0..200)
                    .map(|i| TurnMessage {
                        role: lca_protocol::MessageRole::Tool,
                        text: format!("{i}{}", "z".repeat(MAX_TURN_TEXT - 8)),
                        ..Default::default()
                    })
                    .collect(),
            ]
        }
    }
    let cap = engine("cap-one-big");
    cap.set_turn_source(Arc::new(OneBig));
    let feed = cap.recent_turns(1);
    assert!(!feed.is_empty());
    let text: usize = feed.iter().map(|m| m.text.len()).sum();
    assert!(text <= MAX_FEED_TEXT, "{text} > {MAX_FEED_TEXT}");
    assert!(
        feed.last().unwrap().text.starts_with("199"),
        "the newest message is present: {:?}",
        feed.last().map(|m| &m.text[..4.min(m.text.len())])
    );
}

// Verifies: gh #354 - the engine keeps one source per extension, and installing a
// new one replaces it (a `/resume` swaps the session under a live handle).
#[test]
fn installing_a_new_source_replaces_the_old_one() {
    let cap = engine("cap-replace");
    cap.set_turn_source(Scripted::new(3));
    assert_eq!(cap.recent_turns(10).len(), 3);
    cap.set_turn_source(Scripted::new(1));
    assert_eq!(cap.recent_turns(10).len(), 1);
}

// A carry-check: `SharedTurns` is what crosses the type-free boundary, so the
// downcast must find the source back.
#[test]
fn the_shared_carrier_round_trips_its_source() {
    let carrier: Arc<dyn std::any::Any + Send + Sync> =
        Arc::new(SharedTurns(Scripted::new(2) as Arc<dyn TurnSource>));
    let shared = carrier
        .clone()
        .downcast::<SharedTurns>()
        .expect("the carrier downcasts back");
    assert_eq!(shared.0.recent_turns(5).len(), 2);
    let _ = ChatMessage::text(lca_protocol::MessageRole::User, "unused");
}
