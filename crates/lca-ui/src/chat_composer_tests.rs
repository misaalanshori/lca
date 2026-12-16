//! The declarative composer-row override (gh #407 §4.4): a declared
//! `editor-component` draws the composer body rows, the host keeps every key
//! (autocomplete, Escape, paste tiers), a broken guest falls back to the app
//! editor per frame, and headless mounts none.
//!
//! The rows drive the real `Chat::viewport`, `handle_key` and `submit_text`,
//! never a private helper, because the contract is what reaches the frame.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::{options, strip};
use crate::chat::Chat;
use crate::state::EditorComponentRenderer;
use lca_protocol::{Composer, TextStyle, Widget, WidgetTree};
use lca_tui::engine::keybindings::KeybindingsManager;

fn renderer(
    f: impl Fn(&Composer) -> Vec<(String, Result<WidgetTree, String>)> + Send + Sync + 'static,
) -> EditorComponentRenderer {
    Arc::new(f)
}

fn override_tree(text: &str) -> WidgetTree {
    let draft = text.replace('\n', "⏎");
    let mut nodes = vec![Widget::Column(vec![1, 2, 3])];
    nodes.push(Widget::Text {
        content: format!("draft: {draft}"),
        role: "default".to_string(),
    });
    nodes.push(Widget::StyledText {
        content: "OVERRIDE COMPOSER".to_string(),
        style: TextStyle {
            fg: Some("accent".to_string()),
            bold: true,
            ..Default::default()
        },
    });
    nodes.push(Widget::KeyValue(vec![(
        "source".to_string(),
        "override".to_string(),
    )]));
    WidgetTree { nodes }
}

fn chat_with_editor(render: EditorComponentRenderer) -> Chat {
    let mut opts = options();
    opts.editor_component = Some(render);
    Chat::new(opts, Arc::new(KeybindingsManager::new()))
}

fn frame(chat: &mut Chat) -> String {
    strip(&chat.viewport(100, 30, 0)).join("\n")
}

// Verifies: gh #407 §4.4 - a declared editor-component draws the composer:
// the guest receives the draft snapshot and the host lays its widget rows out
// where the app editor's rows would be, inside the host's frame.
#[test]
fn a_declared_editor_override_draws_the_composer() {
    let seen = Arc::new(Mutex::new(Vec::<Composer>::new()));
    let record = seen.clone();
    let render = renderer(move |composer| {
        record
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(composer.clone());
        vec![("probe".to_string(), Ok(override_tree(&composer.text)))]
    });
    let mut chat = chat_with_editor(render);
    for ch in "hello".chars() {
        chat.handle_key(&ch.to_string());
    }
    let frame = frame(&mut chat);
    for needle in [
        "OVERRIDE COMPOSER",
        "draft: hello",
        "source: override",
        "╭",
        "╰",
    ] {
        assert!(frame.contains(needle), "{needle:?} missing from:\n{frame}");
    }
    let seen = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let last = seen.last().expect("the guest was asked");
    assert_eq!(last.text, "hello");
    assert!(last.focused, "the composer owns the keyboard");
    assert_eq!(last.cursor_row, 0);
    assert_eq!(last.cursor_col, 5, "the caret column crosses the ABI");
    assert_eq!(last.width, 99, "the inner editor width");
    assert!(last.max_rows >= 5, "the visible-row cap crosses the ABI");
}

// Verifies: gh #407 §4.4 - the host keeps every key under the override:
// autocomplete still opens and inserts, Escape pops only the popup, a large
// bracketed paste still becomes a chip, and Enter still submits the expanded
// bytes. The guest is a renderer; keys never leave the host.
#[test]
fn a_host_keys_still_work_under_an_override() {
    let render =
        renderer(|composer| vec![("probe".to_string(), Ok(override_tree(&composer.text)))]);
    let mut chat = chat_with_editor(render);

    // Autocomplete: typing `/mo` opens the popup that floats above the
    // override rows, and Tab inserts the completion.
    for ch in "/mo".chars() {
        chat.handle_key(&ch.to_string());
    }
    assert!(chat.editor.suggestions().is_some(), "autocomplete is open");
    let top = frame(&mut chat);
    assert!(
        top.contains("/model") && top.contains("draft: /mo"),
        "the popup and the override row compose:\n{top}"
    );
    chat.handle_key("\t");
    assert_eq!(chat.editor.text(), "/model ", "Tab inserted the completion");

    // Escape: with a running turn and the popup open, the first Escape closes
    // only the popup; it does not reach the override or cancel the turn.
    chat.editor.set_text("/m");
    chat.handle_key("o");
    assert!(chat.editor.suggestions().is_some(), "popup open again");
    chat.turn_running = true;
    assert_eq!(
        chat.handle_key("\x1b"),
        crate::state::Action::Continue,
        "Escape closes the popup, not the turn"
    );
    assert!(chat.editor.suggestions().is_none(), "popup closed");
    assert_eq!(chat.editor.text(), "/mo", "the draft survived Escape");
    chat.turn_running = false;

    // Paste tier: a large paste still becomes a chip in the editor, and
    // submitting sends the expanded bytes rather than the chip marker.
    chat.editor.set_text("");
    let big: String = (0..12)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    chat.handle_key(&format!("\x1b[200~{big}\x1b[201~"));
    assert_eq!(chat.editor.text(), "[paste #1 +12 lines]");
    let pasted = frame(&mut chat);
    assert!(
        pasted.contains("draft: [paste #1 +12 lines]"),
        "the override sees the chip marker:\n{pasted}"
    );
    assert_eq!(chat.handle_key("\r"), crate::state::Action::Submit);
    let submitted = chat.take_submitted().expect("the submit left the composer");
    assert_eq!(submitted.text, big, "the paste tier expanded on submit");
}

// Verifies: gh #407 §4.4 - a guest that refuses, returns an invalid arena
// (empty or dangling child), or is not installed falls back to the app editor
// for that frame only; the next good frame is overridden again, so one broken
// answer never disables the composer or the extension.
#[test]
fn an_editor_override_falls_back_to_the_app_editor_when_broken() {
    for (label, answer) in [
        (
            "refusal",
            (Err("refused this composer".to_string()) as Result<WidgetTree, String>),
        ),
        (
            "invalid arena",
            Ok(WidgetTree {
                nodes: vec![Widget::Boxed {
                    title: Some("broken row".to_string()),
                    border: None,
                    background: None,
                    child: 99,
                }],
            }),
        ),
        ("empty tree", Ok(WidgetTree::empty())),
    ] {
        let broken = answer.clone();
        let render = renderer(move |_| vec![("bad".to_string(), broken.clone())]);
        let mut chat = chat_with_editor(render);
        for ch in "typed".chars() {
            chat.handle_key(&ch.to_string());
        }
        let text = frame(&mut chat);
        assert!(
            text.contains("typed"),
            "{label}: the app editor draws the draft:\n{text}"
        );
        assert!(
            !text.contains("OVERRIDE COMPOSER"),
            "{label}: the override row is not painted:\n{text}"
        );
    }

    // Per-call fallback: a bad frame then a good frame on the same chat, with
    // the extension still alive in between.
    let good = Arc::new(AtomicBool::new(false));
    let flag = good.clone();
    let render = renderer(move |composer| {
        if flag.load(Ordering::SeqCst) {
            vec![("probe".to_string(), Ok(override_tree(&composer.text)))]
        } else {
            vec![("probe".to_string(), Err("not yet".to_string()))]
        }
    });
    let mut chat = chat_with_editor(render);
    for ch in "typed".chars() {
        chat.handle_key(&ch.to_string());
    }
    let broken = frame(&mut chat);
    assert!(
        broken.contains("typed") && !broken.contains("OVERRIDE COMPOSER"),
        "the broken frame falls back:\n{broken}"
    );
    good.store(true, Ordering::SeqCst);
    let recovered = frame(&mut chat);
    assert!(
        recovered.contains("OVERRIDE COMPOSER") && recovered.contains("draft: typed"),
        "the next good frame overrides again (per-call fallback):\n{recovered}"
    );
}

// Verifies: gh #407 §4.4 - the headless fence: headless/print/JSON never
// build `Chat` or ask an editor override, and their sources name no composer
// renderer. The interactive adapter is the one pull site.
#[test]
fn a_headless_run_mounts_no_editor_override() {
    for (name, source) in [
        ("headless.rs", include_str!("../../lca-cli/src/headless.rs")),
        ("rpc.rs", include_str!("../../lca-cli/src/rpc.rs")),
    ] {
        assert!(
            !source.contains("editor_component")
                && !source.contains("render_editor")
                && !source.contains("EditorComponentRenderer"),
            "{name} must not mount a composer override"
        );
    }
    assert!(
        include_str!("../../lca-cli/src/tui/open.rs").contains("editor_component_renderer"),
        "the interface's registry adapter is the one pull site"
    );
    let mut opts = options();
    assert!(
        opts.editor_component.is_none(),
        "the default options mount no override"
    );
    opts.editor_component = None;
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    for ch in "plain".chars() {
        chat.handle_key(&ch.to_string());
    }
    // Without an override the app editor's own row carries the draft and no
    // guest row appears.
    assert!(frame(&mut chat).contains("plain"));
}

// Verifies: gh #407 §4.4 + §4.9 - the override does not bypass IME caret
// ownership: while the composer owns the keyboard the frame carries exactly
// one marker (on an override row); with an overlay owning a field, the
// override emits none and the overlay's own marker is the only one.
#[test]
fn an_editor_override_keeps_the_caret_marker_with_its_owner() {
    let render =
        renderer(|composer| vec![("probe".to_string(), Ok(override_tree(&composer.text)))]);
    let mut opts = options();
    opts.plain = false;
    opts.theme = "dark".to_string();
    opts.editor_component = Some(render);
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    for ch in "abc".chars() {
        chat.handle_key(&ch.to_string());
    }
    let marker = lca_tui::engine::core::CURSOR_MARKER;
    let owned = chat.viewport(100, 30, 0);
    let hits: Vec<_> = owned.iter().filter(|row| row.contains(marker)).collect();
    assert_eq!(hits.len(), 1, "one marker for the owner: {owned:#?}");
    assert!(
        hits[0].replace(marker, "").contains("draft: abc"),
        "the marker rides the override's composer row: {:?}",
        hits[0]
    );

    // A picker with no text field answers Composer (the existing gh #371
    // rule); a picker with a search field owns the marker instead.
    chat.world.overlays.set(crate::state::SecretPrompt {
        provider: "p".to_string(),
        label: "key".to_string(),
        masked: true,
        input: "secret".to_string(),
    });
    let overlay = chat.viewport(100, 30, 0);
    let hits: Vec<_> = overlay.iter().filter(|row| row.contains(marker)).collect();
    assert_eq!(hits.len(), 1, "still exactly one marker: {overlay:#?}");
    assert!(
        !hits[0].replace(marker, "").contains("draft: abc"),
        "the overlay owns the caret, not the override composer: {:?}",
        hits[0]
    );
}

// Verifies: gh #407 §4.4 - the autocomplete menu and Tab insertion stay the
// host's under an override.
#[test]
fn autocomplete_still_works_under_an_editor_override() {
    let render =
        renderer(|composer| vec![("probe".to_string(), Ok(override_tree(&composer.text)))]);
    let mut chat = chat_with_editor(render);
    for ch in "/mo".chars() {
        chat.handle_key(&ch.to_string());
    }
    assert!(chat.editor.suggestions().is_some(), "autocomplete is open");
    let text = frame(&mut chat);
    assert!(
        text.contains("/model") && text.contains("draft: /mo"),
        "the popup and the override row compose:\n{text}"
    );
    chat.handle_key("\t");
    assert_eq!(chat.editor.text(), "/model ", "Tab inserted the completion");
}

// Verifies: gh #407 §4.4 - Escape with the popup open closes only the popup
// under an override; it never reaches the turn cancel or clears the draft.
#[test]
fn escape_still_closes_the_autocomplete_popup_under_an_editor_override() {
    let render =
        renderer(|composer| vec![("probe".to_string(), Ok(override_tree(&composer.text)))]);
    let mut chat = chat_with_editor(render);
    for ch in "/mo".chars() {
        chat.handle_key(&ch.to_string());
    }
    assert!(chat.editor.suggestions().is_some(), "the popup is open");
    chat.turn_running = true;
    assert_eq!(
        chat.handle_key("\x1b"),
        crate::state::Action::Continue,
        "the first Escape closes the popup, not the turn"
    );
    assert!(chat.editor.suggestions().is_none(), "popup closed");
    assert_eq!(chat.editor.text(), "/mo", "the draft survived Escape");
}

// Verifies: gh #407 §4.4 - the paste tier is still the host's under an
// override: a large bracketed paste becomes a chip in the editor and on the
// override row, and submitting expands it to the pasted bytes.
#[test]
fn a_large_paste_still_becomes_a_chip_under_an_editor_override() {
    let render =
        renderer(|composer| vec![("probe".to_string(), Ok(override_tree(&composer.text)))]);
    let mut chat = chat_with_editor(render);
    let big: String = (0..12)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    chat.handle_key(&format!("\x1b[200~{big}\x1b[201~"));
    assert_eq!(chat.editor.text(), "[paste #1 +12 lines]");
    let text = frame(&mut chat);
    assert!(
        text.contains("draft: [paste #1 +12 lines]"),
        "the override sees the chip marker:\n{text}"
    );
    assert_eq!(chat.handle_key("\r"), crate::state::Action::Submit);
    let submitted = chat.take_submitted().expect("the submit left the composer");
    assert_eq!(submitted.text, big, "the paste expanded on submit");
}

// Verifies: gh #407 §4.4 - the host's geometry follows the rows the override
// actually drew: a three-row override on a one-row draft keeps `editor_rect`
// covering every composer body row and anchors an open picker above them, so
// click-to-focus and the picker never land on the wrong rows.
#[test]
fn an_editor_override_keeps_the_composer_geometry_on_its_drawn_rows() {
    use crate::chat_pickers::TreeFilter;
    use crate::chat_tree::TreePicker;
    let render =
        renderer(|composer| vec![("probe".to_string(), Ok(override_tree(&composer.text)))]);
    let mut chat = chat_with_editor(render);
    for ch in "hi".chars() {
        chat.handle_key(&ch.to_string());
    }
    let (w, h) = (80u16, 24u16);
    let frame = chat.viewport(w, h, 0);
    let plain = strip(&frame);
    let top_cap = plain
        .iter()
        .rposition(|row| row.contains('╭'))
        .expect("the composer's top cap");
    let first_override = plain
        .iter()
        .position(|row| row.contains("draft: hi"))
        .expect("the override's first row");
    assert_eq!(
        first_override,
        top_cap + 1,
        "the override paints directly under the top cap:\n{}",
        plain.join("\n")
    );
    let (top, len) = chat.editor_rect(w, h).expect("the composer is on screen");
    assert_eq!(
        top as usize,
        first_override,
        "editor_rect opens on the override's first row:\n{}",
        plain.join("\n")
    );
    assert_eq!(
        len,
        3,
        "editor_rect covers all three drawn override rows:\n{}",
        plain.join("\n")
    );
    assert!(
        chat.place_editor_caret(3, top, w, h),
        "a click on the override's first row still focuses the composer"
    );

    // The autocomplete popup hit-box follows the same drawn height: its
    // rect's top is the row the popup actually paints.
    chat.editor.set_text("");
    for ch in "/mo".chars() {
        chat.handle_key(&ch.to_string());
    }
    let frame = chat.viewport(w, h, 0);
    let plain = strip(&frame);
    let popup_top = plain
        .iter()
        .position(|row| row.contains("/model"))
        .expect("the popup paints");
    let (rect_top, rect_len) = chat.popup_rect(w, h).expect("the popup rect");
    assert_eq!(
        rect_top as usize,
        popup_top,
        "popup_rect opens on the popup's first painted row:\n{}",
        plain.join("\n")
    );
    assert!(rect_len >= 1);
    chat.handle_key("\x1b");
    for _ in 0..3 {
        chat.handle_key("\x7f");
    }

    chat.world.overlays.set(TreePicker::new(
        vec![super::tree_row("u1", 0, "first prompt")],
        TreeFilter::Default,
    ));
    let frame = chat.viewport(w, h, 0);
    let plain = strip(&frame);
    let top_cap = plain
        .iter()
        .rposition(|row| row.contains('╭'))
        .expect("the composer's top cap");
    let (rect, _) = chat.picker_layout(w, h).expect("the picker box maps");
    assert!(
        (rect.row as usize + rect.height as usize) <= top_cap,
        "the picker bottom ({}) stays above the composer's top cap ({top_cap}):\n{}",
        rect.row as usize + rect.height as usize,
        plain.join("\n")
    );
}

// Verifies: gh #407 §4.4 - a second frame after an edit keeps the override's
// rows in place: the header row does not vanish and no stale draft row is
// left between the draft and the summary. This is the pane shape the WIP
// receipt caught after typing (a settled frame, not a transient).
#[test]
fn a_frame_after_typing_keeps_the_override_rows_in_place() {
    let render =
        renderer(|composer| vec![("probe".to_string(), Ok(override_tree(&composer.text)))]);
    let mut chat = chat_with_editor(render);
    chat.handle_key("h");
    let first = frame(&mut chat);
    assert!(first.contains("OVERRIDE COMPOSER"), "{first}");
    chat.handle_key("i");
    let second = frame(&mut chat);
    assert!(
        second.contains("OVERRIDE COMPOSER") && second.contains("draft: hi"),
        "the second frame keeps the override's header and draft:\n{second}"
    );
    let body: Vec<&str> = second
        .lines()
        .filter(|line| line.contains("draft:") || line.contains("OVERRIDE COMPOSER"))
        .collect();
    assert_eq!(
        body.len(),
        2,
        "exactly one draft row plus the header, no stale row:\n{second}"
    );
}

#[test]
fn conformance_like_override_rows_survive_a_second_frame() {
    fn tree(text: &str) -> WidgetTree {
        let mut nodes = vec![Widget::Column(vec![1, 2, 3])];
        nodes.push(Widget::StyledText {
            content: "override composer [focused]".to_string(),
            style: TextStyle {
                fg: Some("accent".to_string()),
                bold: true,
                ..Default::default()
            },
        });
        nodes.push(Widget::Text {
            content: format!("draft: {text}"),
            role: "default".to_string(),
        });
        nodes.push(Widget::KeyValue(vec![
            ("width".to_string(), "40".to_string()),
            ("rows".to_string(), "5".to_string()),
        ]));
        WidgetTree { nodes }
    }
    let render = renderer(move |composer| vec![("probe".to_string(), Ok(tree(&composer.text)))]);
    let mut chat = chat_with_editor(render);
    chat.handle_key("h");
    let first = frame(&mut chat);
    assert!(first.contains("override composer [focused]"), "{first}");
    chat.handle_key("i");
    let second = frame(&mut chat);
    assert!(
        second.contains("override composer [focused]"),
        "header missing after edit:\n{second}"
    );
    assert!(second.contains("draft: hi"), "{second}");
    let lines: Vec<&str> = second
        .lines()
        .filter(|l| {
            l.contains("override")
                || l.contains("draft:")
                || l.contains("width")
                || l.contains("rows:")
        })
        .collect();
    assert_eq!(
        lines,
        vec![
            " override composer [focused]",
            " draft: hi",
            " width: 40",
            " rows: 5"
        ],
        "frame:\n{second}"
    );
}
