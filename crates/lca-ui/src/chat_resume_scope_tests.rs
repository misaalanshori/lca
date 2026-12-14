//! Gh #395 slice 4: `Tab` widens `/resume` from this folder to every project.
//!
//! The scope is a property of the **listing**, so the rows here are about three
//! things and nothing else: the header says which scope is up, a row in the
//! `all` scope names its project, and a scope switch - which empties the list and
//! refills it from another enumeration - puts the reader back on their session,
//! or falls back to the top **and says so**.
//!
//! The batch machinery these rows lean on is slice 3's (`chat_resume_stream_tests.rs`):
//! a snapshot at a time, two anchors, and an id that survives a rebuild. What is
//! new is that the rebuild now crosses a **scope** boundary, where the anchor
//! cannot be resolved at the moment the key is pressed.

use super::*;
use crate::chat::tests_support::options;
use crate::resume::{ResumePicker, ResumeScope, SessionBatch, SessionEntry};
use std::sync::{Arc, Mutex};

/// One listing row, with the only fields these rows read.
fn entry(id: &str, title: &str, project: Option<&str>) -> SessionEntry {
    SessionEntry {
        id: id.to_string(),
        title: title.to_string(),
        messages: 1,
        age: "now".to_string(),
        labels: Vec::new(),
        modified_ms: 0,
        parent: None,
        project: project.map(str::to_string),
    }
}

/// A finished snapshot of `entries`.
fn batch(entries: Vec<SessionEntry>) -> SessionBatch {
    let total = entries.len();
    SessionBatch {
        total,
        processed: total,
        entries,
        done: true,
        texts: Vec::new(),
        index: false,
    }
}

/// The picker's frame, as text.
fn painted(chat: &mut Chat) -> String {
    lca_tui::engine::text::strip_terminal_sequences(&chat.viewport(120, 30, 0).join("\n"))
}

/// A chat whose `/resume` listing answers per scope, recording what was asked.
fn scoped_chat(
    listed: impl Fn(ResumeScope) -> Vec<SessionEntry> + Send + Sync + 'static,
) -> (Chat, Arc<Mutex<Vec<ResumeScope>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let mut opts = options();
    opts.plain = true;
    opts.hooks.session_list = Some(Arc::new(move |scope: ResumeScope| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(scope);
        listed(scope)
    }));
    let chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    (chat, asked)
}

/// Open `/resume` on `chat`.
fn open_resume(chat: &mut Chat) {
    for c in "/resume".chars() {
        chat.handle_key(&c.to_string());
    }
    chat.handle_key("\r");
}

// Verifies: gh #395 slice 4 - **`Tab` widens the list and the header says
// which scope is up.** The two scopes list different sessions, so a reader
// cannot infer the scope from the rows; the header names it in words, and the
// host is asked for the new scope rather than the old one again.
#[test]
fn tab_widens_the_scope_and_the_header_says_which() {
    let (mut chat, asked) = scoped_chat(|scope| match scope {
        ResumeScope::Current => vec![entry("a", "Only here", None)],
        ResumeScope::All => vec![
            entry("a", "Only here", Some("~/projects/lca")),
            entry("b", "Elsewhere", Some("~/projects/pi")),
        ],
    });
    open_resume(&mut chat);
    let frame = painted(&mut chat);
    assert!(
        frame.contains("scope: current folder"),
        "the header names the narrow scope:\n{frame}"
    );
    assert!(frame.contains("Only here"), "{frame}");
    assert!(
        !frame.contains("Elsewhere"),
        "the narrow scope lists this folder only:\n{frame}"
    );

    chat.handle_key("\t");
    let frame = painted(&mut chat);
    assert!(
        frame.contains("scope: all projects"),
        "the header follows the toggle:\n{frame}"
    );
    assert!(
        frame.contains("Elsewhere"),
        "the wide scope lists another project's sessions:\n{frame}"
    );
    assert_eq!(
        *asked
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        vec![ResumeScope::Current, ResumeScope::All],
        "the host is asked for each scope the reader switches to"
    );
}

// Verifies: gh #395 slice 4 - **a row in the `all` scope names its project**, so
// two sessions with the same name are distinguishable; and the project column is
// capped from the left, because the row's right-hand fields never truncate and a
// whole path would leave the title nothing.
#[test]
fn a_row_in_all_scope_names_its_project() {
    let (mut chat, _) = scoped_chat(|scope| match scope {
        ResumeScope::Current => vec![entry("a", "Same name", None)],
        ResumeScope::All => vec![
            entry("a", "Same name", Some("~/projects/lca")),
            entry(
                "b",
                "Same name",
                Some("~/work/a/very/long/directory/name/pi-2"),
            ),
        ],
    });
    open_resume(&mut chat);
    chat.handle_key("\t");
    let frame = painted(&mut chat);
    assert!(
        frame.contains("~/projects/lca (1 messages"),
        "the row carries its project beside the fields:\n{frame}"
    );
    assert!(
        frame.contains("…") && frame.contains("name/pi-2 (1 messages"),
        "a deep path keeps its tail and marks the cut:\n{frame}"
    );
    assert!(
        !frame.contains("very/long/directory"),
        "the head of the path is what gives way:\n{frame}"
    );
}

// Verifies: gh #395 slice 4 - **a scope switch keeps a touched anchor that is
// still in scope**, even though the new list arrives in pieces: the cursor waits
// at the top of the new list, then jumps to the session the moment a snapshot
// delivers it, and no notice is printed (nothing went wrong).
#[test]
fn a_scope_switch_keeps_a_touched_anchor_that_is_still_in_scope() {
    let mut picker = ResumePicker::new(vec![entry("a", "Alpha", None), entry("b", "Bravo", None)]);
    picker.touch();
    picker.selected = 1;
    assert_eq!(
        picker.selected_entry().map(|entry| entry.id.as_str()),
        Some("b")
    );

    picker.switch_scope(ResumeScope::All);
    assert!(picker.entries.is_empty(), "the switch empties the list");
    assert_eq!(picker.scope, ResumeScope::All);

    // A partial snapshot that does not carry the session yet.
    picker.apply_batch(SessionBatch {
        total: 3,
        processed: 1,
        entries: vec![entry("z", "Zulu", Some("~/pi"))],
        done: false,
        texts: Vec::new(),
        index: false,
    });
    assert_eq!(picker.selected, 0, "the cursor waits at the top");

    // The session arrives, at a different row than it had before.
    picker.apply_batch(SessionBatch {
        total: 3,
        processed: 3,
        entries: vec![
            entry("z", "Zulu", Some("~/pi")),
            entry("b", "Bravo", Some("~/lca")),
            entry("a", "Alpha", Some("~/lca")),
        ],
        done: true,
        texts: Vec::new(),
        index: false,
    });
    assert_eq!(
        picker.selected_entry().map(|entry| entry.id.as_str()),
        Some("b"),
        "the switch landed back on the session the reader was on"
    );
    assert_eq!(
        picker.status, None,
        "nothing to report: the selection survived the switch"
    );
}

// Verifies: gh #395 slice 4 - **a scope switch to a list without the anchor
// falls back to the top of the new list and says so.** The fallback is the top,
// not a batch's nearest neighbour: the reader asked for a different list, so its
// newest row is the predictable answer - and a silent jump would look like the
// picker lost their place.
#[test]
fn a_scope_switch_to_a_list_without_the_anchor_says_it_fell_back() {
    let mut picker = ResumePicker::new(vec![entry("a", "Alpha", None), entry("b", "Bravo", None)]);
    picker.touch();
    picker.selected = 1;
    picker.switch_scope(ResumeScope::All);
    picker.apply_batch(SessionBatch {
        total: 2,
        processed: 2,
        entries: vec![
            entry("c", "Charlie", Some("~/pi")),
            entry("d", "Delta", Some("~/pi")),
        ],
        done: true,
        texts: Vec::new(),
        index: false,
    });
    assert_eq!(picker.selected, 0, "the top of the new list");
    let status = picker.status.as_deref().expect("the fallback says so");
    assert!(
        status.contains("Bravo") && status.contains("all projects"),
        "the notice names the session and the scope: {status}"
    );
}

// Verifies: gh #395 slice 4 - **the query survives a scope switch**. A scope is
// a widening of the same question, so retyping the filter to see it across
// projects would make `Tab` useless on a filtered list; a pending delete
// confirmation, by contrast, is dropped - its row is not on screen any more.
#[test]
fn a_scope_switch_keeps_the_query_and_drops_a_pending_confirm() {
    let mut picker = ResumePicker::new(vec![
        entry("a", "parser fix", None),
        entry("b", "docs pass", None),
    ]);
    picker.query = "parser".to_string();
    picker.refilter();
    picker.confirming = Some("a".to_string());

    picker.switch_scope(ResumeScope::All);
    assert_eq!(picker.query, "parser", "the query is still the question");
    assert_eq!(picker.confirming, None, "no question outlives its row");

    picker.apply_batch(batch(vec![
        entry("a", "parser fix", Some("~/lca")),
        entry("b", "docs pass", Some("~/lca")),
    ]));
    assert_eq!(
        picker.matches.len(),
        1,
        "the filter still applies in the new scope"
    );
}

// Verifies: gh #395 slice 4 - **the reader moving the cursor settles the scope
// switch.** A snapshot that lands after the move must not jump to the session
// they were on before it: they have chosen a row in the new list, and the
// fallback notice retires with the view it explained.
#[test]
fn a_cursor_move_settles_the_scope_switch() {
    let mut picker = ResumePicker::new(vec![entry("a", "Alpha", None), entry("b", "Bravo", None)]);
    picker.touch();
    picker.selected = 1;
    picker.switch_scope(ResumeScope::All);
    picker.apply_batch(SessionBatch {
        total: 3,
        processed: 1,
        entries: vec![entry("z", "Zulu", Some("~/pi"))],
        done: false,
        texts: Vec::new(),
        index: false,
    });
    // The reader picks a row in the new list before the rest arrives.
    picker.touch();
    picker.apply_batch(batch(vec![
        entry("z", "Zulu", Some("~/pi")),
        entry("b", "Bravo", Some("~/lca")),
    ]));
    assert_eq!(
        picker.selected_entry().map(|entry| entry.id.as_str()),
        Some("z"),
        "the row the reader chose wins over the session they left behind"
    );
    assert_eq!(picker.status, None);
}

// Verifies: gh #395 slice 4 - **a session from another project is not switched
// in place.** This run's workspace root, trust decision, permission store and
// shell are one folder's, so replaying another project's session here would
// point its tools at the wrong tree; the host names the command that opens it
// where it lives instead of leaving a row that does nothing.
#[test]
fn a_session_from_another_project_is_not_opened_and_the_command_is_named() {
    let mut opts = options();
    opts.plain = true;
    opts.hooks.session_list = Some(Arc::new(|scope: ResumeScope| match scope {
        ResumeScope::Current => vec![entry("a", "Here", None)],
        ResumeScope::All => vec![entry("b", "Elsewhere", Some("~/projects/pi"))],
    }));
    opts.hooks.switch_session = Some(Arc::new(|_id: &str| None));
    opts.hooks.resume_elsewhere = Some(Arc::new(|id: &str| {
        Some(format!(
            "'Elsewhere' belongs to ~/projects/pi - open it there with: lca --session '/data/sessions/pi-{id}'"
        ))
    }));
    let mut chat = Chat::new(
        opts,
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    open_resume(&mut chat);
    chat.handle_key("\t");
    chat.handle_key("\r");
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("belongs to ~/projects/pi") && notice.contains("lca --session"),
        "the refusal names where it lives and how to open it: {notice:?}"
    );
}

// Verifies: gh #395 slice 4 - **the empty state names the widening key.** An empty
// list with `Tab` in the picker has an answer one key away, so the copy says which
// key and what it does - in both scopes, and for a query that matches nothing
// (pi's rule; the backlog's "actionable empties" row).
#[test]
fn the_empty_state_names_the_widening_key() {
    let (mut chat, _) = scoped_chat(|_| Vec::new());
    // A current folder with nothing in it: the picker still opens (the host
    // answered, it just has no rows), and the copy points at the wide scope.
    chat.world.overlays.set(ResumePicker::new(Vec::new()));
    let frame = painted(&mut chat);
    assert!(
        frame.contains("tab for all projects"),
        "the empty narrow scope names the key:\n{frame}"
    );

    chat.handle_key("\t");
    let frame = painted(&mut chat);
    assert!(
        frame.contains("no sessions in any project"),
        "the wide scope says there is nowhere else to look:\n{frame}"
    );

    // A query that matches nothing still has the widening answer in the narrow
    // scope.
    chat.handle_key("\t");
    let mut picker = ResumePicker::new(vec![entry("a", "Alpha", None)]);
    picker.query = "zzz".to_string();
    picker.refilter();
    chat.world.overlays.set(picker);
    let frame = painted(&mut chat);
    assert!(
        frame.contains("no matches here - tab to search all projects"),
        "a filtered empty list names the key too:\n{frame}"
    );
}

// Verifies: gh #395 slice 4 - **a click and a wheel move touch the selection.**
// The slice-3 rule was written for keys; the pointer reaches the same list (in the
// fullscreen renderer, where the app owns the mouse), and a clicked row that was
// not marked touched was snapped back to the top by the next batch - the cursor
// moving under the reader's pointer with no key pressed.
#[test]
fn a_click_or_a_wheel_move_touches_the_selection() {
    let mut chat = Chat::new(
        {
            let mut opts = options();
            opts.plain = true;
            opts
        },
        Arc::new(lca_tui::engine::keybindings::KeybindingsManager::new()),
    );
    for (set, item) in [("click", 2usize), ("wheel", 1usize)] {
        chat.world.overlays.set(ResumePicker::new(vec![
            entry("a", "Alpha", None),
            entry("b", "Bravo", None),
            entry("c", "Charlie", None),
        ]));
        match set {
            "click" => chat.select_picker_item(item),
            _ => chat.wheel_picker(1),
        }
        let picker = chat.world.overlays.get::<ResumePicker>().expect("open");
        assert!(
            picker.touched,
            "a {set} is a choice: the selection is touched"
        );
        let anchored = picker
            .selected_entry()
            .map(|entry| entry.id.clone())
            .expect("a row");

        // A batch that lands *above* the chosen row must keep the cursor on it.
        chat.world
            .overlays
            .get_mut::<ResumePicker>()
            .expect("open")
            .apply_batch(SessionBatch {
                total: 4,
                processed: 4,
                entries: vec![
                    entry("z", "Zulu", None),
                    entry("a", "Alpha", None),
                    entry("b", "Bravo", None),
                    entry("c", "Charlie", None),
                ],
                done: true,
                texts: Vec::new(),
                index: false,
            });
        assert_eq!(
            chat.world
                .overlays
                .get::<ResumePicker>()
                .and_then(|picker| picker.selected_entry().map(|entry| entry.id.clone())),
            Some(anchored.clone()),
            "the {set}ed session is still the cursor's, not the top row"
        );
    }
}
