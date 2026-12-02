#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[test]
fn probe_live_tree() {
    let store = lca_session::SessionStore::new(std::path::PathBuf::from("/tmp/p625c/home/.lca"));
    let cwd = std::path::PathBuf::from("/tmp/p625c/proj");
    let session = store
        .session(&cwd, "1796233817645-e37011ab")
        .expect("session");
    for row in store.entry_tree(&session).expect("tree") {
        println!(
            "depth={} kind={:?} id={} text={}",
            row.depth, row.kind, row.id, row.text
        );
    }
    let audit = store
        .resolved(&session, lca_session::ViewMode::Audit)
        .expect("audit");
    for r in &audit.records {
        println!(
            "  rec {:?} id={:?} parent={:?}",
            r.kind(),
            r.id(),
            r.parent()
        );
    }
}
