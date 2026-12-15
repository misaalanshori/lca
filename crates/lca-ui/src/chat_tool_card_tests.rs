//! The declarative tool-card override on the transcript (gh #407 §4.4): the
//! host pulls a guest's rows, lays them out in the card's state band, asks
//! again while a result grows, follows the reader's expand toggle, falls back
//! to the generic card when the renderer breaks, and snapshots the override
//! rows for the HTML export.
//!
//! The rows drive the real `Transcript` render and `Chat::dispatch_command`,
//! never a private helper, because the contract is what reaches the frame and
//! the export.

use std::sync::{Arc, Mutex};

use super::{options, strip};
use crate::chat::Chat;
use crate::state::ToolCardRenderer;
use crate::theme::Theme;
use crate::transcript::{Entry, ToolStatus, Transcript};
use lca_protocol::{TextStyle, ToolCard, Widget, WidgetTree};
use lca_tui::engine::keybindings::KeybindingsManager;

fn renderer(
    f: impl Fn(&ToolCard) -> Vec<(String, Result<WidgetTree, String>)> + Send + Sync + 'static,
) -> ToolCardRenderer {
    Arc::new(f)
}

fn text_lines(lines: &[String]) -> WidgetTree {
    let mut nodes = vec![Widget::Column((1..=lines.len() as u32).collect())];
    nodes.extend(lines.iter().map(|line| Widget::Text {
        content: line.clone(),
        role: "default".to_string(),
    }));
    WidgetTree { nodes }
}

fn tool_index(transcript: &Transcript) -> usize {
    transcript
        .entries()
        .iter()
        .position(|entry| matches!(entry, Entry::Tool { .. }))
        .expect("a tool card entry")
}

// Verifies: gh #407 §4.4 - a guest's tree is drawn in the transcript using
// the region widget vocabulary, and its SGR survives through the transcript's
// late paint against the live theme. The guest gets the exact inputs the seam
// promises, and its rows replace the generic header/preview.
#[test]
fn a_guest_renders_its_tools_card_in_the_transcript() {
    let asked = Arc::new(Mutex::new(Vec::<ToolCard>::new()));
    let seen = asked.clone();
    let render = renderer(move |card| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(card.clone());
        let style = TextStyle {
            fg: Some("accent".to_string()),
            bold: true,
            ..Default::default()
        };
        let tree = WidgetTree {
            nodes: vec![
                Widget::Column(vec![1, 2]),
                Widget::StyledText {
                    content: "HIT one".to_string(),
                    style,
                },
                Widget::Table {
                    headers: vec!["rank".to_string(), "path".to_string()],
                    rows: vec![vec!["1".to_string(), "src/lib.rs".to_string()]],
                },
            ],
        };
        vec![("search-ext".to_string(), Ok(tree))]
    });
    let mut t = Transcript::new();
    t.set_tool_card_renderer(Some(render));
    t.start_tool("search", r#"{"q":"hit"}"#);
    t.finish_tool(ToolStatus::Ok, Some("HIT one\nsrc/lib.rs".to_string()));

    let theme = Theme::colored();
    let rows = t.render(80, &theme);
    let plain = strip(&rows).join("\n");
    assert!(
        plain.contains("HIT one"),
        "the override row lands:\n{plain}"
    );
    assert!(
        plain.contains("rank") && plain.contains("src/lib.rs"),
        "the table widget is laid out by the host:\n{plain}"
    );
    assert!(
        !plain.contains("> search"),
        "the override replaces the generic header, not layers over it:\n{plain}"
    );
    let raw = rows.join("\n");
    let expected = theme.style_text(
        "HIT one",
        &TextStyle {
            fg: Some("accent".to_string()),
            bold: true,
            ..Default::default()
        },
    );
    assert!(
        raw.contains(&expected),
        "the accent SGR reaches the transcript exactly as the region vocabulary paints it: {raw:?}"
    );

    let asked = asked
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(asked.len(), 1, "one pull for one settled render");
    assert_eq!(asked[0].tool_name, "search");
    assert_eq!(asked[0].arguments, r#"{"q":"hit"}"#);
    assert_eq!(asked[0].content.as_deref(), Some("HIT one\nsrc/lib.rs"));
    assert!(!asked[0].expanded);
    assert!(!asked[0].is_partial);
}

// Verifies: gh #407 §4.4 - streaming works through `is_partial`: while the
// call runs the guest is asked with whatever content exists, and the host asks
// again on the settle with `is_partial: false`. The preview grows with each
// chunk instead of blanking until done.
#[test]
fn a_partial_result_asks_with_is_partial_and_grows() {
    let asked = Arc::new(Mutex::new(Vec::<ToolCard>::new()));
    let seen = asked.clone();
    let render = renderer(move |card| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(card.clone());
        let mut lines = vec![format!(
            "state: {}",
            if card.is_partial {
                "partial"
            } else {
                "settled"
            }
        )];
        match &card.content {
            Some(content) if !content.is_empty() => {
                for line in content.lines() {
                    lines.push(format!("content: {line}"));
                }
            }
            _ => lines.push("content: (none)".to_string()),
        }
        vec![("grow".to_string(), Ok(text_lines(&lines)))]
    });
    let mut t = Transcript::new();
    t.set_tool_card_renderer(Some(render));
    t.start_tool("search", r#"{"q":"hit"}"#);

    let paint = |t: &Transcript| strip(&t.render(80, &Theme::plain())).join("\n");
    let first = paint(&t);
    assert!(first.contains("state: partial"), "{first}");
    assert!(first.contains("content: (none)"), "{first}");

    t.append_tool_output("line one");
    let second = paint(&t);
    assert!(
        second.contains("state: partial") && second.contains("content: line one"),
        "the first chunk reaches the card while it is still partial:\n{second}"
    );

    t.append_tool_output("\nline two");
    let third = paint(&t);
    assert!(
        third.contains("content: line one") && third.contains("content: line two"),
        "the preview grows on the next chunk:\n{third}"
    );

    t.finish_tool(
        ToolStatus::Ok,
        Some("line one\nline two\nline three".to_string()),
    );
    let settled = paint(&t);
    assert!(settled.contains("state: settled"), "{settled}");
    assert!(
        settled.contains("content: line three"),
        "the settle asks again with the whole result:\n{settled}"
    );

    let asked = asked
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let flags: Vec<bool> = asked.iter().map(|card| card.is_partial).collect();
    assert_eq!(
        flags,
        vec![true, true, true, false],
        "partial on the start and both chunks, false on settle: {asked:?}"
    );
    assert_eq!(asked[0].content, None);
    assert_eq!(asked[1].content.as_deref(), Some("line one"));
    assert_eq!(asked[2].content.as_deref(), Some("line one\nline two"));
    assert_eq!(
        asked[3].content.as_deref(),
        Some("line one\nline two\nline three")
    );
}

// Verifies: the invalid-row rule itself (gh #407 §4.4): an empty arena, a
// dangling child index and a cycle are all refused by `WidgetTree::validate`,
// while a well-formed tree passes - the same predicate the host and the
// interface use on a guest answer.
#[test]
fn the_arena_validator_refuses_empty_dangling_and_cyclic_trees() {
    assert!(
        WidgetTree { nodes: Vec::new() }
            .validate()
            .expect_err("empty")
            .contains("root")
    );
    assert!(
        WidgetTree {
            nodes: vec![Widget::Column(vec![1])]
        }
        .validate()
        .expect_err("dangling")
        .contains("out of range")
    );
    assert!(
        WidgetTree {
            nodes: vec![Widget::Row(vec![0])]
        }
        .validate()
        .expect_err("cycle")
        .contains("cycle")
    );
    WidgetTree {
        nodes: vec![
            Widget::Column(vec![1, 2]),
            Widget::Text {
                content: "a".to_string(),
                role: "default".to_string(),
            },
            Widget::Row(vec![3]),
            Widget::Text {
                content: "b".to_string(),
                role: "default".to_string(),
            },
        ],
    }
    .validate()
    .expect("a well-formed arena passes");
}

// Verifies: gh #407 §4.4 - a renderer that throws/refuses or returns an
// invalid row falls back to the generic card per card, never failing the
// transcript, and the notice names the tool once per `(extension, tool)` even
// across repeated cards and cache invalidations. Both failure shapes are
// exercised: an error naming a trap and a tree with a dangling child index.
#[test]
fn a_broken_renderer_falls_back_to_the_generic_card() {
    let render = renderer(|card| match card.tool_name.as_str() {
        "shell" => vec![(
            "broken".to_string(),
            Err("`broken` crashed while running".to_string()),
        )],
        "grep" => vec![(
            "dangling".to_string(),
            Ok(WidgetTree {
                nodes: vec![Widget::Boxed {
                    title: None,
                    border: None,
                    background: None,
                    child: 99,
                }],
            }),
        )],
        _ => Vec::new(),
    });
    let mut t = Transcript::new();
    t.set_tool_card_renderer(Some(render));
    t.push_user("keep the transcript usable");
    t.start_tool("shell", "");
    t.finish_tool(ToolStatus::Ok, Some("generic trap result".to_string()));
    t.start_tool("shell", "");
    t.finish_tool(ToolStatus::Ok, Some("second trap result".to_string()));
    t.start_tool("grep", "");
    t.finish_tool(ToolStatus::Ok, Some("generic invalid result".to_string()));

    let render_once = |t: &Transcript| strip(&t.render(80, &Theme::plain())).join("\n");
    let frame = render_once(&t);
    assert!(
        frame.contains("keep the transcript usable"),
        "the transcript still renders:\n{frame}"
    );
    assert!(
        frame.contains("> shell ... ok") && frame.contains("generic trap result"),
        "the generic card is drawn for the refused renderer:\n{frame}"
    );
    assert!(
        frame.contains("> grep ... ok") && frame.contains("generic invalid result"),
        "the generic card is drawn for the invalid row:\n{frame}"
    );
    assert!(
        frame.contains("`shell` failed") && frame.contains("`grep` failed"),
        "both failures are named:\n{frame}"
    );
    assert!(
        frame.contains("invalid row"),
        "the invalid-row reason reaches the notice:\n{frame}"
    );
    assert_eq!(
        frame.matches("renderer for `shell` failed").count(),
        1,
        "two broken cards of the same tool earn one notice:\n{frame}"
    );

    // A repaint (cache dropped) keeps the notice on its card and never repeats
    // it on the sibling: one notice per `(extension, tool)`.
    t.invalidate();
    let again = render_once(&t);
    assert_eq!(
        again.matches("renderer for `shell` failed").count(),
        1,
        "the notice stays once after a re-render:\n{again}"
    );
    assert_eq!(
        again.matches("renderer for `grep` failed").count(),
        1,
        "the other tool keeps its own single notice:\n{again}"
    );
}

// Verifies: gh #407 §4.4 - the host owns collapse/expand: the guest sees the
// reader's effective state on every ask (Ctrl+O global and the per-card click
// both reach it), and the card's rows change with it.
#[test]
fn the_expanded_flag_follows_the_readers_toggle() {
    let asked = Arc::new(Mutex::new(Vec::<bool>::new()));
    let seen = asked.clone();
    let render = renderer(move |card| {
        seen.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(card.expanded);
        let row = if card.expanded {
            "view: expanded"
        } else {
            "view: collapsed"
        };
        vec![("views".to_string(), Ok(text_lines(&[row.to_string()])))]
    });
    let mut t = Transcript::new();
    t.set_tool_card_renderer(Some(render));
    t.start_tool("search", "{}");
    t.finish_tool(ToolStatus::Ok, Some("out".to_string()));
    let index = tool_index(&t);
    let paint = |t: &Transcript| strip(&t.render(80, &Theme::plain())).join("\n");

    let frame = paint(&t);
    assert!(frame.contains("view: collapsed"), "{frame}");

    // Ctrl+O opens every card: the next pull sees `expanded: true`.
    t.toggle_tools_expanded();
    let frame = paint(&t);
    assert!(frame.contains("view: expanded"), "{frame}");

    // A per-card click closes it again even while the global stays expanded.
    assert!(t.toggle_entry_tool(index), "the card toggles");
    let frame = paint(&t);
    assert!(frame.contains("view: collapsed"), "{frame}");

    assert!(t.toggle_entry_tool(index), "the card toggles back");
    let frame = paint(&t);
    assert!(frame.contains("view: expanded"), "{frame}");

    let asked = asked
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(*asked, vec![false, true, false, true]);
}

// Verifies: gh #407 §4.4 - `/export` snapshots the overridden card's rows in
// both states (not only the on-screen render), so the page the host writes
// carries what the reader saw.
#[test]
fn an_exported_transcript_carries_the_overridden_card() {
    let render = renderer(|card| {
        let rows = if card.expanded {
            vec!["EXPANDED OVERRIDE".to_string()]
        } else {
            vec!["COLLAPSED OVERRIDE".to_string()]
        };
        vec![("export-ext".to_string(), Ok(text_lines(&rows)))]
    });
    let mut opts = options();
    opts.slash_commands = vec!["/export".to_string()];
    opts.tool_cards = Some(render);
    let mut chat = Chat::new(opts, Arc::new(KeybindingsManager::new()));
    chat.transcript
        .start_tool_with_id("search", "{}", None, Some("call-1".to_string()));
    chat.transcript
        .finish_tool(ToolStatus::Ok, Some("hit".to_string()));

    chat.dispatch_command("/export");
    let view = chat
        .world
        .options
        .export_view
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let card = view
        .cards
        .get("call-1")
        .expect("the override snapshot is keyed by call id");
    assert!(
        card.collapsed
            .iter()
            .any(|line| line.contains("COLLAPSED OVERRIDE")),
        "the collapsed view carries the override rows: {:?}",
        card.collapsed
    );
    assert!(
        card.expanded
            .iter()
            .any(|line| line.contains("EXPANDED OVERRIDE")),
        "the expanded view carries the override rows: {:?}",
        card.expanded
    );
    assert!(
        card.collapsed.iter().all(|line| !line.contains('\u{1b}')),
        "export rows are plain text, not terminal SGR: {:?}",
        card.collapsed
    );
}
