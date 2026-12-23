//! The branch-scoped UI state over the **real store** (gh #407 §4.7): what the
//! `ui` capability writes into the session log, what it reads back for the active
//! branch after a `/tree` jump, and what it answers with nothing stored.
//!
//! The engine's own clamps and the protocol fold have their rows too; these
//! drive [`lca_core::StoreUiState`] - the source the registry installs on every
//! handle - over `SessionStore` and a live session cell.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};

use lca_protocol::{FORMAT_VERSION, Record};
use lca_session::{Session, SessionStore};
use lca_tools::UiStateSource;

fn session(name: &str) -> (Arc<SessionStore>, Arc<Mutex<Session>>) {
    let root = lca_testkit::scratch_path(name);
    let _ = std::fs::remove_dir_all(&root);
    let store = Arc::new(SessionStore::new(root.join("data")));
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let session = store.create_session(&project, "test").expect("create");
    (store, Arc::new(Mutex::new(session)))
}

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

// Verifies: gh #407 §4.7 - **a widget's state reconstructs for the branch after
// a `/tree` jump**, through the source the registry installs: a write on one
// branch reads back after jumping away and back, the other branch's write is
// invisible while the reader is on this one, a clear is a tombstone, and another
// extension's key of the same name is its own. Each write is one `ui-state`
// `custom` record on the session log.
#[test]
fn a_widgets_state_reconstructs_for_the_branch_after_a_tree_jump() {
    let (store, cell) = session("ui-state-branches");
    let source = lca_core::StoreUiState::new(store.clone(), cell.clone());
    let session = cell.lock().unwrap().clone();

    store.append(&session, user("r1", "first")).expect("r1");
    source
        .write("todo", "todos", Some("alpha"))
        .expect("write on branch A");
    store.append(&session, user("r3", "branch A")).expect("r3");
    assert_eq!(source.read("todo", "todos").as_deref(), Some("alpha"));
    assert_eq!(
        source.read("other", "todos"),
        None,
        "another extension's same-named key is not this one's"
    );

    // `/tree` back to r1: the abandoned branch's state is not on this branch.
    store.branch_at(&session, "r1").expect("branch");
    assert_eq!(
        source.read("todo", "todos"),
        None,
        "a fresh branch starts empty, not with the abandoned branch's state"
    );
    source
        .write("todo", "todos", Some("beta"))
        .expect("write on branch B");
    assert_eq!(source.read("todo", "todos").as_deref(), Some("beta"));
    // A second key on the same branch keeps its own value.
    source
        .write("todo", "mode", Some("focus"))
        .expect("second key");
    assert_eq!(source.read("todo", "mode").as_deref(), Some("focus"));
    assert_eq!(source.read("todo", "todos").as_deref(), Some("beta"));

    // Jump back to branch A (at its own record, still in the file): its state is
    // what it had, unaffected by B's writes.
    store.branch_at(&session, "r3").expect("branch back to A");
    assert_eq!(
        source.read("todo", "todos").as_deref(),
        Some("alpha"),
        "the widget time-travels with the branch"
    );

    // Clearing is a tombstone on the active branch, not a rewrite: the log only
    // grew, and the key reads as absent.
    let before = store.read(&session).expect("read").records.len();
    source.write("todo", "todos", None).expect("clear");
    let after = store.read(&session).expect("read").records.len();
    assert_eq!(after, before + 1, "a clear appends one record");
    assert_eq!(
        source.read("todo", "todos"),
        None,
        "the cleared key is absent"
    );
}

// Verifies: gh #407 §4.7 - a widget with no record **starts empty, not failed**:
// a brand-new session, and a session whose log holds no `ui-state` record for
// this extension, both read `None`.
#[test]
fn a_widget_with_no_record_starts_empty_not_failed() {
    let (store, cell) = session("ui-state-empty");
    let source = lca_core::StoreUiState::new(store.clone(), cell.clone());
    assert_eq!(source.read("todo", "todos"), None);
    let session = cell.lock().unwrap().clone();
    store.append(&session, user("r1", "hello")).expect("r1");
    assert_eq!(source.read("todo", "todos"), None, "still nothing stored");
}

// Verifies: gh #661 - a scoped UI-state call resolves its pinned session, not
// the visible session cell: a background turn's write lands in its own log and
// its read sees that log, while the visible session stays untouched.
#[test]
fn a_turn_scoped_ui_state_write_lands_in_the_pinned_session_not_the_visible_cell() {
    let root = lca_testkit::scratch_path("ui-state-scoped");
    let _ = std::fs::remove_dir_all(&root);
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let store = Arc::new(SessionStore::new(root.join("data")));
    let visible = store.create_session(&project, "visible").expect("visible");
    let owner = store.create_session(&project, "owner").expect("owner");
    store
        .append(&visible, user("v1", "visible prompt"))
        .expect("visible record");
    store
        .append(&owner, user("o1", "owner prompt"))
        .expect("owner record");
    let source = lca_core::StoreUiState::new(store.clone(), Arc::new(Mutex::new(visible.clone())));

    lca_tools::with_session_scope(Some(owner.id()), || {
        source
            .write("ext", "draft", Some("owner-only"))
            .expect("scoped write");
        assert_eq!(
            source.read("ext", "draft").as_deref(),
            Some("owner-only"),
            "the scoped read answers from the owner session"
        );
    });

    let visible_records = store.branch_records(&visible).expect("visible records");
    let owner_records = store.branch_records(&owner).expect("owner records");
    assert!(
        !visible_records.iter().any(|record| matches!(
            record,
            Record::Custom { custom_type, .. } if custom_type == lca_protocol::ui_state::UI_STATE_RECORD
        )),
        "the visible session received no ui-state write"
    );
    assert!(
        owner_records.iter().any(|record| matches!(
            record,
            Record::Custom { custom_type, .. } if custom_type == lca_protocol::ui_state::UI_STATE_RECORD
        )),
        "the pinned owner session received the ui-state write"
    );
    assert_eq!(
        source.read("ext", "draft"),
        None,
        "unscoped read follows the visible cell"
    );
}
