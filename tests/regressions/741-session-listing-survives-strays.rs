//! Gh #741: a folder that is not a session cannot break listing or forking.
//!
//! Verifies: gh #741 - listing, id enumeration, fork, rename and gc all work
//! beside stray folders such as `x copy` and `.stversions`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_protocol::{FORMAT_VERSION, Record};
use lca_session::SessionStore;

fn user(id: &str, content: &str) -> Record {
    Record::User {
        v: FORMAT_VERSION,
        ts: 1,
        id: id.to_string(),
        parent: None,
        content: content.to_string(),
        attachments: Vec::new(),
        queue: None,
    }
}

// Verifies: gh #741 - a stray folder beside a real session is ignored by the
// listing, the id list, fork, rename and gc.
#[test]
fn a_directory_that_is_not_a_session_does_not_break_the_listing() {
    let store = SessionStore::new(lca_testkit::scratch_path("reg741-strays-store"));
    let project = lca_testkit::scratch_path("reg741-strays-project");
    std::fs::create_dir_all(&project).expect("mkdir project");
    let session = store.create_session(&project, "real").expect("create");
    store.append(&session, user("r1", "hello")).expect("append");
    let project_dir = session.dir().parent().expect("project key dir");
    std::fs::create_dir_all(project_dir.join("x copy")).expect("mkdir stray copy");
    std::fs::create_dir_all(project_dir.join(".stversions")).expect("mkdir stray sync");

    let listed = store
        .list_sessions(&project)
        .expect("listing survives strays");
    assert_eq!(
        listed.len(),
        1,
        "only the real session is listed: {listed:?}"
    );
    assert_eq!(listed[0].id, session.id());
    let ids = store.session_ids(&project).expect("ids survive strays");
    assert_eq!(ids, vec![session.id().to_string()]);

    let child = store.fork(&session, "r1").expect("fork survives strays");
    assert!(child.dir().is_dir());
    store
        .rename(&session, "renamed")
        .expect("rename survives strays");
    let deleted = store.gc(&session).expect("gc survives strays");
    assert!(deleted.is_empty(), "nothing to collect: {deleted:?}");
}
