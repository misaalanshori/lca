//! The session-query capability engine's own bounds (gh #5): grant gating, the
//! recorded refusal, source-answer clamps, and the shared turn-feed ceiling.
//!
//! These rows install scripted sources so the engine's clamps are exercised on
//! data whose size is known; the store-backed projection rows live in
//! `lca-core/tests/session_archive_5.rs` and the WIT delivery rows in
//! `extensions/session-query/tests/session_query.rs`.

use std::sync::Arc;

use lca_permissions::{Decision, PermissionPrompt, ProposalDiff, ScopeRoots};
use lca_protocol::{CapabilityError, MessageRole};

use super::{
    ArchiveHit, ArchiveSession, Capabilities, CapabilityGrants, MAX_ARCHIVE_HITS, MAX_ARCHIVE_LIST,
    MAX_ARCHIVE_QUERY_CHARS, MAX_ARCHIVE_SNIPPET_CHARS, MAX_ARCHIVE_TITLE_CHARS, MAX_FEED_TEXT,
    MAX_TURN_TEXT, MAX_TURNS, SessionArchiveSource, TurnMessage,
};

struct Allow;
impl PermissionPrompt for Allow {
    fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
        Decision::Always
    }
    fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
        false
    }
}

fn engine(name: &str, granted: bool) -> Capabilities {
    let root = lca_testkit::scratch_path(&format!("lca-session-query-{name}"));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["project", "private", "config", "data", "tmp"] {
        std::fs::create_dir_all(root.join(dir)).expect("mkdir");
    }
    Capabilities::new(
        "session-query",
        CapabilityGrants {
            session_query: granted,
            ..Default::default()
        },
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

struct Scripted {
    listed: std::sync::Mutex<Vec<usize>>,
    read_asked: std::sync::Mutex<Vec<(String, usize)>>,
    search_asked: std::sync::Mutex<Vec<(String, usize)>>,
}

impl Scripted {
    fn new() -> Arc<Scripted> {
        Arc::new(Scripted {
            listed: std::sync::Mutex::new(Vec::new()),
            read_asked: std::sync::Mutex::new(Vec::new()),
            search_asked: std::sync::Mutex::new(Vec::new()),
        })
    }
}

impl SessionArchiveSource for Scripted {
    fn list(&self, limit: usize) -> Vec<ArchiveSession> {
        self.listed.lock().unwrap().push(limit);
        (0..limit + 3)
            .map(|i| ArchiveSession {
                id: format!("id-{i}"),
                title: format!("line\nwith\tcontrol\u{1b}[31m {}", "x".repeat(200)),
                updated_ms: 1_700_000_000_000,
                messages: 2,
            })
            .collect()
    }

    fn read_turns(
        &self,
        session_id: &str,
        max_turns: usize,
    ) -> Result<Vec<Vec<TurnMessage>>, CapabilityError> {
        self.read_asked
            .lock()
            .unwrap()
            .push((session_id.to_string(), max_turns));
        Ok((0..max_turns)
            .map(|turn| {
                vec![
                    TurnMessage {
                        role: MessageRole::User,
                        text: format!("q{turn}"),
                        ..Default::default()
                    },
                    TurnMessage {
                        role: MessageRole::Tool,
                        text: format!("HEAD{turn}{}TAIL", "y".repeat(MAX_TURN_TEXT * 4)),
                        ..Default::default()
                    },
                ]
            })
            .collect())
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<ArchiveHit>, CapabilityError> {
        self.search_asked
            .lock()
            .unwrap()
            .push((query.to_string(), limit));
        Ok((0..limit + 3)
            .map(|i| ArchiveHit {
                session_id: format!("id-{i}"),
                role: MessageRole::Assistant,
                turn: i as u32 + 1,
                snippet: format!("snip\n\t\u{1b}[31m {}", "z".repeat(400)),
            })
            .collect())
    }
}

// Verifies: gh #5 row 6 - an ungranted call is a recorded `not-granted`
// refusal and never data: list answers empty, read/search answer NotGranted.
#[test]
fn an_ungranted_session_query_call_is_a_recorded_not_granted_refusal() {
    let cap = engine("ungranted", false);
    cap.set_session_archive_source(Scripted::new());
    assert!(cap.session_archive_list(10).is_empty());
    let read = cap
        .session_archive_read("id-0", 10)
        .expect_err("ungranted read");
    assert!(matches!(read, CapabilityError::NotGranted(_)), "{read:?}");
    assert!(read.to_string().contains("session-query"));
    let search = cap
        .session_archive_search("needle", 10)
        .expect_err("ungranted search");
    assert!(matches!(search, CapabilityError::NotGranted(_)));
    let denials = cap.denials();
    assert!(
        denials
            .iter()
            .all(|denial| denial.capability == "session-query"),
        "every refusal is recorded under the capability: {denials:?}"
    );
    assert!(denials.len() >= 3, "all three calls were recorded");
    assert!(!cap.session_query_granted());
}

// Verifies: gh #5 - the engine clamps what the source is asked for and what it
// answers back: the list cap, title/snippet bounds, read turns and feed budget,
// and hit count.
#[test]
fn the_engine_clamps_the_sources_answers_and_names_the_caps() {
    let cap = engine("clamps", true);
    let source = Scripted::new();
    cap.set_session_archive_source(source.clone());

    let rows = cap.session_archive_list(u32::MAX);
    assert_eq!(rows.len(), MAX_ARCHIVE_LIST as usize);
    assert_eq!(
        *source.listed.lock().unwrap(),
        vec![MAX_ARCHIVE_LIST as usize],
        "the source was asked for the clamped cap"
    );
    for row in &rows {
        assert!(
            row.title.chars().count() <= MAX_ARCHIVE_TITLE_CHARS,
            "title bound: {:?}",
            row.title
        );
        assert!(
            !row.title.chars().any(char::is_control),
            "control-free title: {:?}",
            row.title
        );
    }

    let feed = cap.session_archive_read("id-0", u32::MAX).expect("read");
    assert_eq!(
        source.read_asked.lock().unwrap().as_slice(),
        &[("id-0".to_string(), MAX_TURNS as usize)],
        "the source was asked for the turn cap"
    );
    let total: usize = feed.iter().map(|message| message.text.len()).sum();
    assert!(total <= MAX_FEED_TEXT, "{total} bytes > {MAX_FEED_TEXT}");
    assert!(
        feed.iter()
            .all(|message| message.text.len() <= MAX_TURN_TEXT),
        "each message is inside the text ceiling"
    );
    assert_eq!(feed.first().map(|m| m.role), Some(MessageRole::User));
    assert_eq!(
        feed.last().map(|m| m.role),
        Some(MessageRole::Tool),
        "the newest turn is kept"
    );

    let hits = cap
        .session_archive_search("needle", u32::MAX)
        .expect("search");
    assert_eq!(hits.len(), MAX_ARCHIVE_HITS as usize);
    assert_eq!(
        source.search_asked.lock().unwrap().as_slice(),
        &[("needle".to_string(), MAX_ARCHIVE_HITS as usize)]
    );
    for hit in &hits {
        assert!(hit.snippet.chars().count() <= MAX_ARCHIVE_SNIPPET_CHARS);
        assert!(!hit.snippet.chars().any(char::is_control));
    }

    // Empty and oversized queries are refused by name, naming the cap.
    let empty = cap
        .session_archive_search("   ", 5)
        .expect_err("empty query");
    assert!(matches!(empty, CapabilityError::Invalid(_)));
    assert!(empty.to_string().contains("query is required"));
    let long = "q".repeat(MAX_ARCHIVE_QUERY_CHARS + 1);
    let too_long = cap
        .session_archive_search(&long, 5)
        .expect_err("oversized query");
    assert!(
        too_long
            .to_string()
            .contains(&MAX_ARCHIVE_QUERY_CHARS.to_string())
    );
    // Zero asks for nothing and never reaches the source.
    let before = source.search_asked.lock().unwrap().len();
    assert!(cap.session_archive_search("needle", 0).unwrap().is_empty());
    assert!(cap.session_archive_read("id-0", 0).unwrap().is_empty());
    assert!(cap.session_archive_list(0).is_empty());
    assert_eq!(
        source.search_asked.lock().unwrap().len(),
        before,
        "a zero limit never reaches the source"
    );
}

// Verifies: gh #5 - with no archive source installed, read/search answer an
// honest io refusal and list answers empty (a host with no session).
#[test]
fn a_host_with_no_archive_source_answers_empty_and_refuses_reads() {
    let cap = engine("no-source", true);
    assert!(cap.session_archive_list(10).is_empty());
    assert!(matches!(
        cap.session_archive_read("id-0", 10),
        Err(CapabilityError::Io(_))
    ));
    assert!(matches!(
        cap.session_archive_search("needle", 10),
        Err(CapabilityError::Io(_))
    ));
}

// A carry-check: `SharedSessionArchive` is what crosses the type-free dispatch
// boundary, so the downcast must find the source back.
#[test]
fn the_shared_session_archive_carrier_round_trips() {
    use super::SharedSessionArchive;
    let source = Scripted::new();
    let carrier: Arc<dyn std::any::Any + Send + Sync> = Arc::new(SharedSessionArchive(
        source.clone() as Arc<dyn SessionArchiveSource>,
    ));
    let shared = carrier
        .clone()
        .downcast::<SharedSessionArchive>()
        .expect("carrier downcasts back");
    assert_eq!(shared.0.list(1).len(), 4);
}
