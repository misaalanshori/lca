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
    // No class attribute may carry an empty token or a dangling space. Scanned
    // per attribute value rather than over the whole page: the inline script has
    // plenty of `" "` in it and is not a class list.
    for chunk in html.split("class=\"").skip(1) {
        let value = chunk.split('"').next().unwrap_or_default();
        assert!(
            !value.is_empty() && !value.starts_with(' ') && !value.ends_with(' '),
            "a class attribute is a list of non-empty tokens: {value:?}"
        );
        assert!(
            !value.contains("  "),
            "a class attribute has no empty token: {value:?}"
        );
    }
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
    let main = html.split("<main").nth(1).expect("the main element");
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
    // Gh #404 slice 2: a branch link may name a row the index also names, so
    // anchors can repeat; every target must exist, and every row must be
    // reachable.
    for anchor in &anchors {
        assert!(
            ids.binary_search(anchor).is_ok(),
            "the link #{anchor} names a rendered row"
        );
    }
    for id in &ids {
        assert!(
            anchors.binary_search(id).is_ok(),
            "the row #{id} is reachable from the sidebar"
        );
    }
}

// Verifies: gh #407 §4.4 - the exported page carries an overridden card's
// rows in both views (the interface's `HtmlView::cards` snapshot), keyed by
// call id; a card with no override keeps the generic card.
#[test]
fn the_exported_page_carries_an_overridden_card_in_both_views() {
    let view = HtmlView {
        cards: BTreeMap::from([(
            "c-t1".to_string(),
            lca_protocol::ToolCardViews {
                collapsed: vec!["COLLAPSED OVERRIDE".to_string()],
                expanded: vec!["EXPANDED OVERRIDE".to_string(), "second row".to_string()],
            },
        )]),
        ..HtmlView::default()
    };
    let html = render(&card_records(), &view);
    assert!(
        html.contains("COLLAPSED OVERRIDE"),
        "the collapsed override rows reach the page"
    );
    assert!(
        html.contains("EXPANDED OVERRIDE\nsecond row"),
        "the expanded override rows reach the page, joined as lines"
    );
    assert_eq!(
        html.matches("view view-collapsed").count(),
        2,
        "both cards keep a collapsed view"
    );
    assert_eq!(
        html.matches("view view-expanded").count(),
        2,
        "both cards keep an expanded view"
    );
    assert!(
        html.contains("no such file: missing.rs"),
        "the un-overridden card keeps its generic body"
    );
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
    // ... and the card toggle is still `<details>`, which needs no script at
    // all: the hidden-message binding is the one the header's checkbox owns.
    assert!(
        html.contains("getElementById(\"toggle-hidden\").addEventListener(\"change\""),
        "the hidden-message checkbox is wired"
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

// ---------------------------------------------------------------------------
// gh #404 slice 2: the page can be navigated - roles, search, expand-all,
// branches, and the progressive-enhancement rule that shapes all four.
// ---------------------------------------------------------------------------

/// One user record, as a log writes it.
fn user(id: &str, text: &str) -> Record {
    Record::User {
        v: 1,
        ts: 1,
        id: id.to_string(),
        parent: None,
        content: text.to_string(),
        attachments: Vec::new(),
        queue: None,
    }
}

/// A fixture with a row of every role the filter offers: a typed message, a model
/// answer, a tool card, and the shaping records the page prints as `system`.
fn role_records() -> Vec<Record> {
    let mut records = vec![
        user("r1", "ask the model"),
        Record::Assistant {
            v: 1,
            ts: 2,
            id: "r2".to_string(),
            parent: None,
            content: vec![lca_protocol::ContentBlock::Text {
                text: "the model answered".to_string(),
            }],
            reasoning: None,
            reasoning_signature: None,
            provider_thinking_level: None,
            model: None,
            provider: None,
            usage: None,
        },
    ];
    records.extend(card_records().into_iter().take(2));
    records.push(Record::Compaction {
        v: 1,
        ts: 20,
        id: "k1".to_string(),
        parent: None,
        replaced_from: "r1".to_string(),
        replaced_to: "r2".to_string(),
        first_kept_id: "r2".to_string(),
        summary: "a compaction summary".to_string(),
        strategy: "default".to_string(),
        usage: None,
        read_files: Vec::new(),
        modified_files: Vec::new(),
        system_prompt: None,
    });
    records.push(Record::CustomMessage {
        v: 1,
        ts: 21,
        id: "c9".to_string(),
        parent: None,
        custom_type: "notes".to_string(),
        content: "an extension's note".to_string(),
        display: true,
        details: None,
    });
    records.push(Record::BranchSummary {
        v: 1,
        ts: 22,
        id: "b1".to_string(),
        parent: None,
        from_id: Some("r2".to_string()),
        summary: "the abandoned path taught us this".to_string(),
        usage: None,
    });
    records
}

// Verifies: gh #404 slice 2 - every row carries the role the filter reads, the
// template's four roles plus the filter's `all` are exactly the `<select>`'s
// options, and the script filters on `data-role`. The option list is asserted
// against the page's own rows as well as the fixed vocabulary, so a new role in
// the markup without a filter choice (or the reverse) fails here.
#[test]
fn an_exported_page_filters_by_role() {
    let html = render(&role_records(), &HtmlView::default());
    let mut roles: BTreeSet<String> = BTreeSet::new();
    for chunk in html.split("data-role=\"").skip(1) {
        roles.insert(chunk.split('"').next().expect("a role value").to_string());
    }
    for role in ["user", "assistant", "tool", "system"] {
        assert!(
            roles.contains(role),
            "the fixture has a {role} row and it is tagged: {roles:?}"
        );
    }
    assert_eq!(
        roles,
        BTreeSet::from([
            "user".to_string(),
            "assistant".to_string(),
            "tool".to_string(),
            "system".to_string(),
        ]),
        "no row carries a role outside the vocabulary"
    );
    let select = html
        .split("<select id=\"role-filter\">")
        .nth(1)
        .and_then(|rest| rest.split("</select>").next())
        .expect("the role filter");
    let options: Vec<&str> = select
        .split("<option value=\"")
        .skip(1)
        .filter_map(|chunk| chunk.split('"').next())
        .collect();
    assert_eq!(
        options,
        vec!["all", "user", "assistant", "tool", "system"],
        "the filter offers the four roles and `all`"
    );
    // The filter's rule, in the page's own words: a row is hidden when a role is
    // chosen and it is not that role.
    assert!(
        html.contains("function showRole(rows, role){rows.forEach(function(row){row.hidden = role !== \"all\" && row.dataset.role !== role;});}"),
        "the filter hides rows by data-role"
    );
}

// Verifies: gh #404 slice 2 - the search composes with the filter: the match set
// is taken over the rows the filter leaves visible, and changing the role
// recomputes it. Search reads each row's own text, which includes both card
// views, so the assertion that a closed card's output is in the DOM is the
// server-side half of "a collapsed card is searchable".
#[test]
fn the_role_filter_and_the_search_compose() {
    let html = render(&card_records(), &HtmlView::default());
    assert!(
        html.contains("hits = matchingRows(visibleRows(rows, role.value), needle);"),
        "the match set is the visible rows, so a hidden row cannot be a hit"
    );
    assert!(
        html.contains(
            "role.addEventListener(\"change\", function(){showRole(rows, role.value); refresh();});"
        ),
        "a role change recomputes the search"
    );
    assert!(
        html.contains("function searchText(row){return (row.textContent || \"\").toLowerCase().replace(/\\s+/g, \" \");}"),
        "search reads the row's text"
    );
    // The card is closed, and its result text is still in the page: that is what
    // makes a query match inside a collapsed card at all.
    assert!(!card_is_open(&html, "shell"), "shell starts collapsed");
    assert!(
        html.contains("running 42 tests") && html.contains("all 42 passed"),
        "both the collapsed head and the expanded text are in the DOM"
    );
}

// Verifies: gh #404 slice 2 - a hit inside a closed card is made **reachable**:
// stepping to it opens the card (`row.open = true`) and scrolls it into view.
// The rule is pinned here, in both halves of the page that have to agree: the
// card's text is in the DOM while closed (above), and the jump opens it.
#[test]
fn a_search_match_inside_a_collapsed_card_is_reachable() {
    let html = render(&card_records(), &HtmlView::default());
    assert!(
        html.contains(
            "function revealRow(row){if (row.tagName === \"DETAILS\") row.open = true; row.classList.add(\"search-current\"); row.scrollIntoView({block: \"center\"});}"
        ),
        "a jump opens the card it lands in and scrolls to it"
    );
    assert!(
        html.contains("current = (current + direction + hits.length) % hits.length;"),
        "next/prev wrap around the match list"
    );
    assert!(
        html.contains("status.textContent = query.value.trim()"),
        "the count is shown while a query is typed"
    );
}

// Verifies: gh #404 slice 2 - expand-all is **not persisted**. The script writes
// `open` on the DOM and touches no storage, so reloading the file restores the
// exported state (the `<details open>` attributes the interface chose), not
// "everything expanded". The last assertions are that state itself: the
// expanded card exports open, the collapsed one does not.
#[test]
fn expand_all_then_reload_returns_to_the_exported_state() {
    let html = render(&card_records(), &HtmlView::default());
    assert!(
        html.contains("function setAllOpen(rows, open){rows.forEach(function(row){if (row.tagName === \"DETAILS\") row.open = open;});}"),
        "expand/collapse all writes the element's own open flag"
    );
    for forbidden in [
        "localStorage",
        "sessionStorage",
        "document.cookie",
        "indexedDB",
        "history.replaceState",
        "history.pushState",
    ] {
        assert!(
            !html.contains(forbidden),
            "nothing about the card state is persisted: found {forbidden:?}"
        );
    }
    let view = HtmlView {
        expanded: BTreeSet::from(["c-t2".to_string()]),
        ..HtmlView::default()
    };
    let exported = render(&card_records(), &view);
    assert!(
        !card_is_open(&exported, "shell"),
        "shell exported collapsed"
    );
    assert!(card_is_open(&exported, "read"), "read exported open");
}

// Verifies: gh #404 slice 2 - a fork's export marks where the inherited chain
// joined: the `fork-point` becomes a `system` row and a sidebar entry, the
// inherited record is in the page, and the parent's **later** record is not -
// the honest single-file boundary. A bookmark written in the child on an
// inherited record links the row it names, and a branch summary whose abandoned
// tip is not on the page says so instead of linking nowhere.
#[test]
fn a_forked_sessions_export_marks_its_branch_points() {
    let root = lca_testkit::scratch_path("lca-export-fork");
    let store = SessionStore::new(root.join("data"));
    let project = root.join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let parent = store.create_session(&project, "parent").expect("parent");
    store
        .append(&parent, user("r1", "inherited one"))
        .expect("r1");
    store
        .append(&parent, user("r2", "parent later"))
        .expect("r2");
    let child = store.fork(&parent, "r1").expect("fork");
    store.append(&child, user("c1", "child asks")).expect("c1");
    store
        .append(
            &child,
            Record::Label {
                v: 1,
                ts: 5,
                id: "l1".to_string(),
                parent: None,
                target_id: "r1".to_string(),
                label: Some("start".to_string()),
            },
        )
        .expect("label");
    store
        .append(
            &child,
            Record::BranchSummary {
                v: 1,
                ts: 6,
                id: "s1".to_string(),
                parent: None,
                from_id: Some("r2".to_string()),
                summary: "the abandoned path taught us this".to_string(),
                usage: None,
            },
        )
        .expect("summary");
    let path = store
        .export_html(
            &child,
            lca_session::ExportOptions { audit: false },
            &HtmlView::default(),
        )
        .expect("export");
    let html = std::fs::read_to_string(path).expect("read");

    // The fork is a row of its own, in the `system` role, naming the chain edge.
    assert!(
        html.contains("class=\"message message-fork\" data-role=\"system\""),
        "the fork marker is a system row"
    );
    assert!(
        html.contains(&format!(
            "forked from session <code>{}</code> at record <code>r1</code>",
            parent.id()
        )),
        "the marker names the parent session and the forked-at record"
    );
    // The inherited record is in the file; the parent's later one is not.
    assert!(
        html.contains("inherited one"),
        "the inherited record is here"
    );
    assert!(
        html.contains("child asks"),
        "the child's own record is here"
    );
    assert!(
        !html.contains("parent later"),
        "the parent's later records are not part of the export"
    );
    assert!(
        html.contains("the parent's later records, its other branches")
            || html.contains("The parent's later records, its other branches"),
        "the page states the single-file boundary"
    );

    // The sidebar links the fork row, the bookmark and the summary.
    let fork_row = row_id_with_class(&html, "message-fork");
    assert!(
        html.contains(&format!(
            "<li class=\"branch-fork\"><a href=\"#{fork_row}\">forked from <code>"
        )),
        "the branches section links the fork marker"
    );
    let inherited_row = row_id_containing(&html, "inherited one");
    assert!(
        html.contains(&format!(
            "<li class=\"branch-label\"><a href=\"#{inherited_row}\"><code>[start]</code>"
        )),
        "the bookmark jumps to the row it names"
    );
    assert!(
        html.contains("class=\"message message-branch\" data-role=\"system\""),
        "the branch summary is a row"
    );
    assert!(
        html.contains(
            "the abandoned branch it summarises (<code>r2</code>) is not part of this export"
        ),
        "a summary whose tip is off the page says so"
    );
    assert!(
        html.contains("class=\"branch-summary\""),
        "the branches section lists the summary"
    );
}

/// The `id` of the row whose opening tag carries `class`'s message class.
fn row_id_with_class(html: &str, class: &str) -> String {
    let needle = format!("class=\"message {class}\"");
    for chunk in html.split("<article ").chain(html.split("<details ")) {
        let Some(rest) = chunk.strip_prefix("id=\"") else {
            continue;
        };
        let id = rest.split('"').next().unwrap_or_default();
        let head = chunk.split('>').next().unwrap_or_default();
        if head.contains(&needle) {
            return id.to_string();
        }
    }
    panic!("no row with {needle}");
}

/// The `id` of the row whose body contains `text`.
fn row_id_containing(html: &str, text: &str) -> String {
    for chunk in html.split("<article ").chain(html.split("<details ")) {
        let Some(rest) = chunk.strip_prefix("id=\"") else {
            continue;
        };
        let id = rest.split('"').next().unwrap_or_default();
        // `split_once` keeps the body whole: the body's own first tag ends
        // differently from the row's.
        let body = chunk
            .split_once('>')
            .map(|(_, rest)| rest)
            .unwrap_or_default();
        if body.contains(text) {
            return id.to_string();
        }
    }
    panic!("no row containing {text:?}");
}

// Verifies: gh #404 slice 2 - the page works with scripting off: the controls
// are `hidden` in the markup (the script reveals them), a `<noscript>` note says
// which four are unavailable, no row is hidden by the filter's attribute, and
// every record's text - including the compaction the toggle hides and both card
// views - is in the DOM. What a browser without JS actually paints is not
// assertable from a Rust string; the receipt in the cycle report covers the
// executed page.
#[test]
fn the_page_works_with_scripting_off() {
    let html = render(&role_records(), &HtmlView::default());
    let controls = html
        .split("<div id=\"export-controls\"")
        .nth(1)
        .and_then(|rest| rest.split('>').next())
        .expect("the controls container");
    assert!(
        controls.contains("hidden"),
        "the controls are hidden until the script reveals them: {controls:?}"
    );
    assert!(
        html.contains("<noscript><p class=\"message-note\">Role filter, in-page search and expand/collapse need JavaScript;"),
        "the note names what scripting off costs"
    );
    for chunk in html.split("<article ").chain(html.split("<details ")) {
        let head = chunk.split('>').next().unwrap_or_default();
        assert!(
            !head.contains(" hidden"),
            "no row is hidden by markup (the filter runs only with the script): {head}"
        );
    }
    for text in [
        "ask the model",
        "the model answered",
        "running 42 tests",
        "all 42 passed",
        "a compaction summary",
        "an extension's note",
        "the abandoned path taught us this",
    ] {
        assert!(
            html.contains(text),
            "the page carries {text:?} with no script needed"
        );
    }
    assert!(
        html.contains("controls.hidden = false;"),
        "the script is what reveals the controls"
    );
}

// Verifies: gh #404 slice 2 - the page still makes no external request now that
// it carries a script: every attribute that can load something points inside the
// page, there is exactly one script and it is inline, and the script itself has
// no network primitive (no `fetch`, no `XMLHttpRequest`, no dynamic import, no
// `eval`, no beacon). This is slice 1's promise re-checked over the new code.
#[test]
fn the_page_still_makes_no_external_request() {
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
    for attribute in ["src=\"", "href=\""] {
        for value in html.split(attribute).skip(1) {
            let value = value.split('"').next().unwrap_or_default();
            assert!(
                value.starts_with("data:") || value.starts_with('#'),
                "{attribute} points inside the page, got {value:?}"
            );
        }
    }
    for forbidden in [
        "<link",
        "@import",
        "url(",
        "<iframe",
        "<object",
        "<embed",
        "<script src",
        "<base ",
    ] {
        assert!(
            !html.contains(forbidden),
            "the page loads nothing from outside: found {forbidden:?}"
        );
    }
    assert_eq!(
        html.matches("<script>").count(),
        1,
        "exactly one inline script"
    );
    let script = html
        .split("<script>")
        .nth(1)
        .and_then(|rest| rest.split("</script>").next())
        .expect("the inline script");
    for forbidden in [
        "http",
        "fetch(",
        "XMLHttpRequest",
        "WebSocket",
        "sendBeacon",
        "import(",
        "eval(",
        "document.write",
        "Function(",
    ] {
        assert!(
            !script.contains(forbidden),
            "the script has no network or eval primitive: found {forbidden:?}"
        );
    }
}
