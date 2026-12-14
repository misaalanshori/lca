//! Session transcript export (gh #57): the HTML sibling of the JSON
//! export. Pi's shape (sidebar, hidden-message toggle), self-contained
//! (inline style, script, and images), offline by construction.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use lca_protocol::Record;
use lca_session::SessionStore;
use lca_session::export_html::HtmlView;
use std::collections::{BTreeMap, BTreeSet};

fn fixture_records() -> Vec<Record> {
    vec![
        Record::SessionStart {
            v: 1,
            ts: 1,
            agent_version: "0.6.0".to_string(),
            abi_version: "0.6".to_string(),
            working_dir: "/tmp".to_string(),
        },
        Record::User {
            v: 1,
            ts: 2,
            id: "u1".to_string(),
            parent: None,
            content: "look at <shot.png> & tell me".to_string(),
            attachments: vec!["hash-a".to_string()],
            queue: None,
        },
        Record::Assistant {
            v: 1,
            ts: 3,
            id: "a1".to_string(),
            parent: None,
            content: vec![lca_protocol::ContentBlock::Text {
                text: "here it is".to_string(),
            }],
            reasoning: None,
            reasoning_signature: None,
            provider_thinking_level: None,
            model: None,
            provider: None,
            usage: None,
        },
        Record::ToolResult {
            v: 1,
            ts: 3,
            id: "r1".to_string(),
            parent: None,
            call_id: "call-1".to_string(),
            status: lca_protocol::ToolResultStatus::Ok,
            content: Some("[image image/png, 4 bytes]".to_string()),
            attachment: None,
            truncated: false,
            duration_ms: None,
            exit_code: None,
            nested: Vec::new(),
            full_output_path: None,
            images: vec!["hash-a".to_string()],
        },
        Record::CustomMessage {
            v: 1,
            ts: 4,
            id: "c1".to_string(),
            parent: None,
            custom_type: "settle-append".to_string(),
            content: "a hidden note".to_string(),
            display: false,
            details: None,
        },
    ]
}

/// Two tool calls with their outcomes: `shell` succeeded (and the reader left it
/// collapsed), `read` failed (and the reader had it open).
fn card_records() -> Vec<Record> {
    let call = |id: &str, ts: u64, name: &str, arguments: &str| Record::ToolCall {
        v: 1,
        ts,
        id: id.to_string(),
        parent: None,
        call_id: format!("c-{id}"),
        name: name.to_string(),
        arguments: arguments.to_string(),
        source: lca_protocol::ToolSource::Builtin,
    };
    let result = |id: &str, ts: u64, content: &str, status: lca_protocol::ToolResultStatus| {
        Record::ToolResult {
            v: 1,
            ts,
            id: id.to_string(),
            parent: None,
            call_id: format!("c-{id}"),
            status,
            content: Some(content.to_string()),
            attachment: None,
            truncated: false,
            duration_ms: Some(1250),
            exit_code: Some(0),
            nested: Vec::new(),
            full_output_path: None,
            images: Vec::new(),
        }
    };
    vec![
        call("t1", 10, "shell", "{\"command\":\"cargo test\"}"),
        result(
            "t1",
            11,
            "running 42 tests\nall 42 passed",
            lca_protocol::ToolResultStatus::Ok,
        ),
        call("t2", 12, "read", "{\"file\":\"missing.rs\"}"),
        result(
            "t2",
            13,
            "no such file: missing.rs",
            lca_protocol::ToolResultStatus::Error,
        ),
    ]
}

fn render(records: &[Record], view: &HtmlView) -> String {
    lca_session::export_html::render_html("shot", records, &BTreeMap::new(), view)
}

/// Whether the card whose summary names `tool` carries the `open` attribute.
fn card_is_open(html: &str, tool: &str) -> bool {
    html.split("<details ")
        .skip(1)
        .find(|chunk| chunk.contains(&format!("<span class=\"tool-name\">{tool}</span>")))
        .map(|chunk| {
            chunk
                .split('>')
                .next()
                .unwrap_or_default()
                .contains(" open")
        })
        .expect("the card exists")
}

// Verifies: gh #57 - the HTML export renders every record's text
// (the text content equals the transcript), inlines attachments,
// and marks display-false records hidden behind the toggle.
#[test]
fn html_export_renders_text_images_and_hidden() {
    let mut attachments = BTreeMap::new();
    attachments.insert(
        "hash-a".to_string(),
        lca_session::export_html::HtmlImage {
            media_type: "image/png".to_string(),
            bytes: vec![0x89, b'P', b'N', b'G'],
        },
    );
    let html = lca_session::export_html::render_html(
        "shot",
        &fixture_records(),
        &attachments,
        &HtmlView::default(),
    );
    for text in [
        "look at &lt;shot.png&gt; &amp; tell me",
        "[image image/png, 4 bytes]",
        "a hidden note",
        "data:image/png;base64",
        "toggle-hidden",
        "sidebar",
    ] {
        assert!(html.contains(text), "export carries {text:?}");
    }
    assert!(
        html.contains("message-hidden"),
        "display-false records hide behind the toggle"
    );
}

// Verifies: gh #57 - `export --html` writes the self-contained file
// next to the JSON export, through the same store path the command
// uses.
#[test]
fn html_export_writes_beside_the_json_export() {
    let root = lca_testkit::scratch_path("lca-export-html");
    let store = SessionStore::new(root.join("data"));
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let session = store.create_session(&project, "shot").expect("session");
    for record in fixture_records().into_iter().skip(1) {
        store.append(&session, record).expect("append");
    }
    let path = store
        .export_html(
            &session,
            lca_session::ExportOptions { audit: false },
            &HtmlView::default(),
        )
        .expect("export");
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some("export.html")
    );
    let html = std::fs::read_to_string(&path).expect("read");
    assert!(
        html.contains("look at &lt;shot.png&gt;"),
        "the transcript made it"
    );
}

// Verifies: gh #312 - the `<article>`'s class list is well formed. The
// template used `class="message{} {}"` while `row.class` is already
// `"message-user"` / `"message-assistant"`, so every exported transcript
// carried `class="messagemessage-user "` - a single unknown CSS class that
// matches none of the stylesheet's `.message-*` selectors, plus a stray
// trailing space. A reader sees an unstyled page and would have to guess why.
#[test]
fn article_classes_are_space_separated_and_well_formed() {
    let html = render(&fixture_records(), &HtmlView::default());
    assert!(
        !html.contains("messagemessage"),
        "the class list must not concatenate two class names"
    );
    for class in [
        "class=\"message message-user\"",
        "class=\"message message-assistant\"",
    ] {
        assert!(html.contains(class), "well-formed class list {class:?}");
    }
    // No class attribute may end with a space before the quote.
    assert!(
        !html.contains(" \"\u{3e}") && !html.contains(" \" "),
        "no class attribute ends with a dangling space"
    );
}

// Verifies: gh #312 - a hidden record carries both the base marker and the
// hidden marker as separate classes, so the toggle's CSS applies.
#[test]
fn a_hidden_record_carries_both_markers_as_separate_classes() {
    let html = render(&fixture_records(), &HtmlView::default());
    assert!(
        html.contains("message-hidden"),
        "the hidden marker is present"
    );
    assert!(
        !html.contains("message-custommessage-hidden"),
        "the two class names must not be concatenated"
    );
    // The custom (hidden) record's article: base marker, then hidden marker.
    // Scoped to `<main>`: the sidebar carries the same class on its link, and
    // this row is about the article.
    let main = html.split("<main>").nth(1).expect("the main element");
    let article = main
        .split("<article ")
        .find(|chunk| chunk.contains("message-custom"))
        .expect("the custom record's article");
    let class = article
        .split("class=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next());
    let class = class.expect("a class attribute");
    let parts: Vec<&str> = class.split_whitespace().collect();
    assert_eq!(
        parts,
        vec!["message", "message-custom", "message-hidden"],
        "the class list is exactly the three tokens, no empties: {class:?}"
    );
}

// Verifies: gh #312 - the image's `media_type` is escaped before it lands in
// a `data:` URI. An unescaped value is an injection point into the attribute
// (the same class as the escaped text the rest of the exporter already
// handles), and it is untrusted: a media type comes from an attachment's own
// file, not from the exporter.
#[test]
fn an_image_media_type_is_escaped_in_the_data_uri() {
    let mut attachments = BTreeMap::new();
    // `hash-a` is the hash the fixture's user and tool-result records
    // reference, so the image is actually rendered.
    attachments.insert(
        "hash-a".to_string(),
        lca_session::export_html::HtmlImage {
            // A quote would close the `src` attribute if it were raw.
            media_type: "image/png\" onerror=\"alert(1)".to_string(),
            bytes: vec![1, 2, 3],
        },
    );
    let html = lca_session::export_html::render_html(
        "shot",
        &fixture_records(),
        &attachments,
        &HtmlView::default(),
    );
    assert!(
        !html.contains("image/png\" onerror"),
        "a raw quote must not reach the attribute"
    );
    // The `src` attribute is still one attribute: read it back and require the
    // escaped form inside it. (`escape` turns `"` into `&quot;`, which ends
    // nothing.)
    let src = html
        .split("src=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the img src attribute");
    assert!(
        src.starts_with("data:image/png&quot; onerror=&quot;alert(1);base64,"),
        "the media type is escaped inside the data URI: {src:?}"
    );
}

// Verifies: gh #312 - the row's `id` and the sidebar's `href` name the
// same anchor. Row ids are synthesized by the exporter (`m<index>`), not taken
// from the record, so this row pins the shape both sides must agree on; the
// escaping is defensive on top of that (a synthesized id is safe by
// construction, but the interpolation point should never rely on it).
#[test]
fn the_article_id_and_the_sidebar_href_agree() {
    let html = render(&fixture_records(), &HtmlView::default());
    let mut anchors: Vec<String> = html
        .split("<a href=\"#")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_string)
        .collect();
    let mut ids: Vec<String> = html
        .split("<article id=\"")
        .skip(1)
        .chain(html.split("<details id=\"").skip(1))
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_string)
        .collect();
    assert!(
        !anchors.is_empty() && !ids.is_empty(),
        "both sides rendered"
    );
    anchors.sort();
    ids.sort();
    assert_eq!(anchors, ids, "every sidebar link targets a rendered row");
}

// Verifies: gh #404 slice 1 - every tool card carries **both** views, and opens
// in the state the interface had at export time: the reader left `shell`
// collapsed and had `read` open, so exactly that card renders `open` while both
// cards still carry the collapsed and the expanded body.
#[test]
fn an_exported_card_carries_both_views_and_opens_in_the_state_it_had() {
    let view = HtmlView {
        expanded: BTreeSet::from(["c-t2".to_string()]),
        ..HtmlView::default()
    };
    let html = render(&card_records(), &view);
    assert_eq!(
        html.matches("<details ").count(),
        2,
        "one card per call, not one row per call and one per result"
    );
    assert_eq!(
        html.matches("view view-collapsed").count(),
        2,
        "each card carries its collapsed body"
    );
    assert_eq!(
        html.matches("view view-expanded").count(),
        2,
        "each card carries its expanded body, open or not"
    );
    assert!(!card_is_open(&html, "shell"), "shell was collapsed");
    assert!(card_is_open(&html, "read"), "read was open at export time");
    // The collapsed body is the one-line head; the expanded body has the whole
    // text - so a reader of the closed card still learns the outcome.
    assert!(
        html.contains("running 42 tests (1 more line)"),
        "the collapsed view summarises the result"
    );
    assert!(
        html.contains("all 42 passed"),
        "the expanded view carries the whole text"
    );
    // The state is on the card, both as a class the stylesheet colours and as a
    // word the reader parses.
    assert!(html.contains("message-tool tool-ok"), "the ok card");
    assert!(html.contains("message-tool tool-error"), "the failed card");
    assert!(
        html.contains("<span class=\"tool-state tool-error\">error</span>"),
        "the state word is printed, not only coloured"
    );
    assert!(
        html.contains("{&quot;command&quot;:&quot;cargo test&quot;}"),
        "the call's arguments are in the expanded view, escaped"
    );
}

// Verifies: gh #404 slice 1 - a call whose turn ended before its result was
// written is a card that **says so**, in the summary, the collapsed body, and
// the sidebar label, instead of looking like a tool that produced nothing.
#[test]
fn a_card_that_never_finished_says_so() {
    let records = vec![Record::ToolCall {
        v: 1,
        ts: 5,
        id: "t9".to_string(),
        parent: None,
        call_id: "c-t9".to_string(),
        name: "shell".to_string(),
        arguments: "{\"command\":\"sleep 900\"}".to_string(),
        source: lca_protocol::ToolSource::Builtin,
    }];
    let html = render(&records, &HtmlView::default());
    assert!(
        html.contains("<span class=\"tool-state tool-running\">running</span>"),
        "the summary says the call never settled"
    );
    assert!(
        html.contains("running - no result was written"),
        "the collapsed view says what is missing"
    );
    assert!(
        html.contains(">tool: shell (running)<"),
        "the sidebar label says it too"
    );
}

// Verifies: gh #404 slice 1 - the page carries the theme's colours as CSS custom
// properties when the interface handed them over, and falls back to the
// stylesheet's own literals (a readable dark page) when it did not. The
// luminance rule that produces the values is `lca_ui`'s (`theme::export`).
#[test]
fn an_exported_page_carries_the_themes_colours_as_variables() {
    let vars = vec![
        ("pageBg".to_string(), "#101014".to_string()),
        ("text".to_string(), "#f0f0f0".to_string()),
    ];
    let html = render(
        &card_records(),
        &HtmlView {
            theme_vars: vars,
            ..HtmlView::default()
        },
    );
    assert!(
        html.contains(":root{--pageBg:#101014;--text:#f0f0f0;}"),
        "the theme's colours are written into a root block"
    );
    // The defaults are the same promise, one layer down: every colour the
    // stylesheet spends is a `var()` whose fallback is the dark, readable pair.
    let bare = render(&card_records(), &HtmlView::default());
    assert!(
        !bare.contains(":root{"),
        "a caller with no theme writes no root block"
    );
    assert!(
        bare.contains("background:var(--pageBg,#18181e)"),
        "the stylesheet's own fallback is a readable dark page"
    );
}

// Verifies: gh #404 slice 1 - the page is self-contained: no external request
// of any kind, so a reader can open it on a machine with no network and the
// browser makes no call out. The card toggle needs no script (`<details>`), and
// the one script the page does carry is inline.
#[test]
fn an_export_is_self_contained() {
    let mut attachments = BTreeMap::new();
    attachments.insert(
        "hash-a".to_string(),
        lca_session::export_html::HtmlImage {
            media_type: "image/png".to_string(),
            bytes: vec![0x89, b'P', b'N', b'G'],
        },
    );
    // A URL in the transcript is text, not a request: it must not become an
    // attribute the browser fetches. (That is why the scan below is over
    // attribute values, not over the whole page: a session that *discusses* a
    // URL is normal, and this fixture does exactly that.)
    let mut records = fixture_records();
    if let Some(Record::User { content, .. }) = records.get_mut(1) {
        content.push_str(" see https://example.invalid/x.png");
    }
    let html =
        lca_session::export_html::render_html("shot", &records, &attachments, &HtmlView::default());
    for forbidden in ["<link", "@import", "url(", "<iframe", "<object", "<embed"] {
        assert!(
            !html.contains(forbidden),
            "the export makes no external request: found {forbidden:?}"
        );
    }
    for attribute in ["src=\"", "href=\""] {
        for value in html.split(attribute).skip(1) {
            let value = value.split('"').next().unwrap_or_default();
            assert!(
                value.starts_with("data:") || value.starts_with("#"),
                "{attribute} points inside the page, got {value:?}"
            );
        }
    }
    assert!(
        html.contains("see https://example.invalid/x.png"),
        "a URL in the transcript stays text"
    );
    assert!(
        !html.contains("<script src"),
        "the page's one script is inline"
    );
    // ... and that one script is the hidden-message toggle only: the card
    // toggle is `<details>`, which needs no script at all.
    assert_eq!(
        html.matches("addEventListener('change'").count(),
        1,
        "one inline listener, for the hidden-message toggle"
    );
}

// Verifies: gh #404 slice 1 - everything the page prints is escaped, so a
// session whose text contains markup cannot execute it, and the text itself
// survives byte for byte (the exporter walked `bytes()` before this slice, so
// every non-ASCII character was exported as mojibake).
#[test]
fn a_session_containing_markup_is_escaped() {
    let hostile = "<script>alert(1)</script> héllo 世界 🎉";
    let attribute = "quote \" and <b>bold</b>";
    let records = vec![
        Record::User {
            v: 1,
            ts: 1,
            id: "u1".to_string(),
            parent: None,
            content: hostile.to_string(),
            attachments: Vec::new(),
            queue: None,
        },
        Record::ToolCall {
            v: 1,
            ts: 2,
            id: "t1".to_string(),
            parent: None,
            call_id: "c-t1".to_string(),
            name: "shell".to_string(),
            arguments: attribute.to_string(),
            source: lca_protocol::ToolSource::Builtin,
        },
        Record::CustomMessage {
            v: 1,
            ts: 3,
            id: "c1".to_string(),
            parent: None,
            custom_type: "<script>type</script>".to_string(),
            content: hostile.to_string(),
            display: true,
            details: None,
        },
    ];
    let html = render(&records, &HtmlView::default());
    assert!(
        !html.contains("<script>alert"),
        "a session's script tag never becomes an element"
    );
    assert!(
        !html.contains("<b>bold"),
        "no record text becomes an element"
    );
    assert!(
        html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "the markup is present, escaped"
    );
    assert!(
        !html.contains("<img"),
        "no attribute escaped its way into a tag"
    );
    // The characters themselves are not the escaping's business: UTF-8 text
    // round-trips exactly (this is the mojibake regression row).
    assert!(
        html.contains("héllo 世界 🎉"),
        "non-ASCII text is exported as itself"
    );
    // ... and the title, which is interpolated twice, is escaped both times.
    let titled = lca_session::export_html::render_html(
        "<script>t</script>",
        &records,
        &BTreeMap::new(),
        &HtmlView::default(),
    );
    assert!(
        !titled.contains("<script>t</script>"),
        "the title is escaped in <title> and <h1>"
    );
    assert_eq!(
        titled.matches("&lt;script&gt;t&lt;/script&gt;").count(),
        2,
        "both interpolations are escaped"
    );
}
