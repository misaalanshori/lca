//! Real-terminal row for gh #671: `/rename` and `/name` refresh the visible
//! tab's title on the next frame while another tab keeps its own title.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
mod common;

#[cfg(unix)]
use common::*;

#[cfg(unix)]
#[test]
fn renaming_the_active_session_updates_the_tab_bar_title_immediately() {
    if !tmux_available() {
        eprintln!("skip: tmux is not installed (real-terminal tests are Unix-only)");
        return;
    }
    let sandbox = sandbox("rename-tab-671");
    let store = lca_session::SessionStore::new(sandbox.state_dir());
    let seeded = store
        .create_session_with_id(&sandbox.project(), "rename-671", "Start")
        .expect("seed a titled session");
    store
        .append(
            &seeded,
            lca_protocol::Record::User {
                v: lca_protocol::FORMAT_VERSION,
                ts: 1,
                id: "u1".to_string(),
                parent: None,
                content: "seed".to_string(),
                attachments: Vec::new(),
                queue: None,
            },
        )
        .expect("listable session");
    let session = Tmux::new("rename-tab-671");
    session.spawn(&sandbox, None, false, &[], &["--resume", "rename-671"]);
    session.wait_for("no model", std::time::Duration::from_secs(20));
    session.wait_for_input_ready(std::time::Duration::from_secs(15));

    // Two tabs so the bar paints titles; return to tab 1.
    session.send(&["C-t"]);
    let opened = session.wait_for(
        "Switched to Session: untitled",
        std::time::Duration::from_secs(15),
    );
    assert!(
        opened.contains("Start") && opened.contains("untitled"),
        "{opened}"
    );
    session.send(&["M-1"]);
    session.wait_for(
        "Switched to Session: Start",
        std::time::Duration::from_secs(15),
    );

    session.send(&["/rename", "Enter"]);
    // `/rename` with no argument refuses with the existing rule before any write.
    session.wait_for("cannot be empty", std::time::Duration::from_secs(15));

    session.send(&["/rename Feature work", "Enter"]);
    let renamed = session.wait_for(
        "renamed to 'Feature work'",
        std::time::Duration::from_secs(20),
    );
    let bar = renamed
        .lines()
        .find(|line| line.contains("1. Feature work"))
        .unwrap_or_default();
    assert!(
        bar.contains("Feature work") && bar.contains("untitled"),
        "the active tab chip changed immediately and the other tab kept its title:\n{renamed}"
    );
    assert!(
        bar.contains("1. Feature work") && bar.contains("2. untitled"),
        "the active tab is tab 1 with the new title:\n{renamed}"
    );
    assert!(!bar.contains("Start"), "the old title is gone:\n{renamed}");

    session.send(&["/name Another name", "Enter"]);
    let renamed = session.wait_for(
        "renamed to 'Another name'",
        std::time::Duration::from_secs(20),
    );
    let bar = renamed
        .lines()
        .find(|line| line.contains("1. Another name"))
        .unwrap_or_default();
    assert!(bar.contains("Another name"), "{renamed}");
    assert!(
        !bar.contains("Feature work") && bar.contains("untitled"),
        "the alias takes the same refresh path:\n{renamed}"
    );

    session.send(&["/exit", "Enter"]);
    wait_for_pane_end(&session, std::time::Duration::from_secs(15));
}
