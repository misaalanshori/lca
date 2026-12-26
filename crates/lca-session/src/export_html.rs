//! The HTML transcript export (gh #57): pi's shape (sidebar,
//! hidden-message toggle), self-contained (inline style, script, and
//! images), offline by construction. The renderer is pure and
//! deterministic, so the golden test pins it byte for byte.
//!
//! # A tool card carries both its views (gh #404 slice 1)
//!
//! The page used to print a tool call and its result as two unrelated rows, so
//! the reader could not tell which outcome answered which call and had no way to
//! go from a one-line summary to the whole output. Each call is now one card: a
//! `<details>`/`<summary>` pair that carries the collapsed body and the expanded
//! body at once, with `open` naming the state the interface had when the export
//! ran ([`HtmlView::expanded`]). No script is involved: the closed card hides
//! `.view-expanded` and the open one hides `.view-collapsed`, so a page saved to
//! a disk and opened offline still toggles.
//!
//! The two bodies are produced by a **reduced** variant of the transcript
//! renderer, not by the transcript itself: `lca-session` has no `lca-ui`
//! dependency and no terminal. What it drops, stated so nobody has to guess:
//! markdown rendering, syntax highlighting inside fenced blocks, the
//! width-aware wrapping, and every ANSI role the terminal paints with. What it
//! keeps is the record's own text, in order, escaped.
//!
//! # The page can be navigated (gh #404 slice 2)
//!
//! A long conversation is unreadable without a way in, so the page carries four
//! controls, and one rule shapes all of them: **they are progressive
//! enhancement**. The page is a file a reader may open with scripting off, so
//! every row, both card views and every branch marker are in the markup, the
//! controls are `hidden` there and revealed by the script, and a `<noscript>`
//! note says which four are missing. The script is one inline classic script
//! (no module, no `eval`) that touches the DOM only - no storage API, so the
//! file's `open` attributes stay the state the interface exported.
//!
//! - **Roles.** Every row carries `data-role` from the page's own role table: `user`,
//!   `assistant`, `tool`, `system`. The words are the transcript's own grouping -
//!   a typed message, a model answer, a call and the result that answered it, and
//!   the shaping records (a compaction summary, a custom message, a fork marker, a
//!   branch summary). The filter's fifth choice, `all`, is not a role a row can
//!   have.
//! - **Search** reads each row's own `textContent`, so a query matches text in a
//!   **collapsed** card too, and a hit is made reachable by the script's rule:
//!   stepping to it opens the card and scrolls it into view.
//! - **Expand/collapse all** writes `open` on the DOM only. Nothing is persisted,
//!   so reloading returns to the exported state, which is what keeps the feature
//!   from fighting the per-card state slice 1 introduced.
//! - **Branches.** The sidebar lists what one file can honestly carry: every
//!   `fork-point` in the page (the seam where this session's chain joined its
//!   parent's), every `label` bookmark on a record in the page, and every
//!   `branch-summary` (the marker `/tree` navigation leaves where a path was
//!   abandoned). The boundary is stated on the page and in
//!   `docs/session-log-format.md`: a fork's log does not copy its parent's
//!   records, so an export holds the inherited history **up to each fork point**
//!   plus this session's own records - never the parent's later records, its other
//!   branches, or an abandoned in-file path.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use lca_protocol::Record;

/// One attachment for inlining: the media type plus the bytes.
#[derive(Debug, Clone)]
pub struct HtmlImage {
    /// IANA media type, e.g. `image/png`.
    pub media_type: String,
    /// The raw bytes, base64'd into a data URL.
    pub bytes: Vec<u8>,
}

/// What the reader saw when they exported (gh #404 slice 1).
///
/// The page is a reader's artifact: it should open the way the session looked.
/// Both halves are the interface's knowledge, not the log's - the session log
/// deliberately does not record view state - so the caller passes them in and
/// [`HtmlView::default`] is the honest "nobody told me" answer: every card
/// collapsed, and the stylesheet's own fallback colours.
#[derive(Debug, Clone, Default)]
pub struct HtmlView {
    /// The CSS custom properties the page defines, as `(name, value)` in the
    /// order the theme produced them (`pageBg`, `cardBg`, ...). Empty means the
    /// stylesheet's literals are used, which is a readable dark page.
    pub theme_vars: Vec<(String, String)>,
    /// The call ids whose tool cards were open in the interface at export time.
    /// A card here renders `open`; every other card renders collapsed.
    pub expanded: BTreeSet<String>,
    /// Overridden card rows keyed by call id, both states (gh #407 §4.4):
    /// what the interface saw an extension render for a tool card. A card here
    /// carries those rows in both views instead of the generic preview; a card
    /// without an entry keeps the generic card.
    pub cards: BTreeMap<String, lca_protocol::ToolCardViews>,
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // Chars, not bytes: this walked `text.bytes()` and pushed `byte as char`,
    // so every non-ASCII byte became its own Latin-1 codepoint and an exported
    // transcript of CJK, Cyrillic, or emoji text was mojibake (gh #404 slice 1).
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// One page role (gh #404 slice 2): the role filter's vocabulary, and the
/// `data-role` every row carries so the script can filter it.
///
/// Four rows, the transcript's own grouping: a typed message, a model answer, a
/// tool call and the result that answered it, and every shaping record the page
/// prints. The filter's fifth choice (`all`) is the absence of a role, not one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageRole {
    /// A message the reader typed.
    User,
    /// A model answer.
    Assistant,
    /// A tool call and its outcome, one card.
    Tool,
    /// The shaping records: compaction, custom entry, fork marker, branch summary.
    System,
}

impl PageRole {
    /// The four roles a row can have, in the filter's order.
    const ALL: &'static [PageRole] = &[
        PageRole::User,
        PageRole::Assistant,
        PageRole::Tool,
        PageRole::System,
    ];

    /// The role's `data-role` value.
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
            Self::System => "system",
        }
    }
}

/// One transcript row: the anchor id, the sidebar label, the role
/// class, the body HTML, and whether the toggle hides it.
struct Row {
    id: String,
    label: String,
    class: String,
    body: String,
    hidden: bool,
    /// A tool card: the row's element is a `<details>` and `open` is its
    /// initial state. `None` renders a plain `<article>` as before.
    open: Option<bool>,
    /// What the role filter shows the row under (gh #404 slice 2).
    role: PageRole,
}

/// One entry in the sidebar's branch section (gh #404 slice 2).
struct BranchLink {
    /// The row it jumps to. `None` when the thing it names is not in this
    /// export (a bookmark on a record the branch left behind), in which case
    /// the entry says so instead of linking nowhere.
    row: Option<String>,
    /// The entry's text, **already escaped** - it is built here, beside the
    /// values it interpolates, which is the same rule the rest of the renderer
    /// follows.
    text: String,
    /// `fork`, `label`, or `summary`: the class the stylesheet groups on.
    kind: &'static str,
}

fn preview(text: &str) -> String {
    text.chars().take(48).collect()
}

/// The head of a multi-line text: its first non-empty line, clipped, with a
/// count of what is not shown. This is the collapsed view's whole job.
fn head(text: &str) -> String {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let first = lines.next().unwrap_or("");
    let rest = lines.count();
    let clipped: String = first.chars().take(160).collect();
    let elided = first.chars().count() > 160;
    match (elided, rest) {
        (_, 0) if !elided => clipped,
        (true, 0) => format!("{clipped}…"),
        (false, 1) => format!("{clipped} (1 more line)"),
        (false, n) => format!("{clipped} ({n} more lines)"),
        (true, n) => format!("{clipped}… ({n} more lines)"),
    }
}

fn image_tag(image: &HtmlImage) -> String {
    // Gh #312: `media_type` is attachment data, not a literal, so it is
    // escaped like every other interpolated value. Unescaped it can close
    // the `src` attribute and inject a handler - the same injection the
    // text escaping already prevents for content.
    format!(
        "<img alt=\"attached image\" src=\"data:{};base64,{}\"/>",
        escape(&image.media_type),
        lca_protocol::base64_encode(&image.bytes)
    )
}

/// One tool card's markup: the summary line plus both views (gh #404 slice 1).
///
/// `outcome` is the `ToolResult` that answers this call, when the log has one.
/// Its absence is a fact, not an error - a turn that was interrupted or is still
/// streaming leaves a call with no result - so the card says `running` rather
/// than pretending the tool produced nothing.
fn tool_card(
    name: &str,
    arguments: Option<&str>,
    outcome: Option<&Record>,
    attachments: &BTreeMap<String, HtmlImage>,
    override_views: Option<&lca_protocol::ToolCardViews>,
) -> (String, String) {
    let (status, content, truncated, exit_code, duration_ms, images) = match outcome {
        Some(Record::ToolResult {
            status,
            content,
            truncated,
            exit_code,
            duration_ms,
            images,
            ..
        }) => (
            Some(*status),
            content.as_deref(),
            *truncated,
            *exit_code,
            *duration_ms,
            images.as_slice(),
        ),
        _ => (None, None, false, None, None, &[][..]),
    };
    let state = status.map_or("running", lca_protocol::ToolResultStatus::as_str);
    // Gh #159: the HTML renderer is itself an export surface, so direct
    // callers get the same redaction as the session log.
    let text = crate::redact::redact_text(content.unwrap_or("[no output]"));
    let mut meta: Vec<String> = vec![state.to_string()];
    if let Some(code) = exit_code {
        meta.push(format!("exit {code}"));
    }
    if let Some(ms) = duration_ms {
        meta.push(format!("{:.1} s", ms as f64 / 1000.0));
    }
    if truncated {
        meta.push("result truncated".to_string());
    }
    let mut images_html = String::new();
    for hash in images {
        if let Some(image) = attachments.get(hash) {
            images_html.push_str(&image_tag(image));
        }
    }
    let (collapsed, expanded) = if let Some(views) = override_views {
        // Gh #407 §4.4: the override's rows are the card the reader saw, so
        // the page carries them in both states and keeps the generic markup
        // only for cards that had no override.
        let meta_line = format!("<p class=\"tool-meta\">{}</p>", escape(&meta.join(" · ")));
        (
            format!(
                "<div class=\"view view-collapsed\"><pre class=\"tool-override\">{}</pre></div>",
                escape(&views.collapsed.join("\n"))
            ),
            format!(
                "<div class=\"view view-expanded\"><pre class=\"tool-override\">{}</pre>{images_html}{meta_line}</div>",
                escape(&views.expanded.join("\n"))
            ),
        )
    } else {
        let collapsed = if status.is_some() {
            format!(
                "<div class=\"view view-collapsed\"><p>{}</p></div>",
                escape(&head(&text))
            )
        } else {
            "<div class=\"view view-collapsed\"><p>running - no result was written</p></div>"
                .to_string()
        };
        // The arguments are the call's; an orphan result has none, and an empty
        // block would read as "the call carried no arguments" rather than "the call
        // is not in this log".
        let args_block = arguments.map_or_else(String::new, |arguments| {
            format!("<pre class=\"tool-args\">{}</pre>", escape(arguments))
        });
        let meta_line = format!("<p class=\"tool-meta\">{}</p>", escape(&meta.join(" · ")));
        let expanded = format!(
            "<div class=\"view view-expanded\">{args_block}\
             <pre class=\"tool-output\">{}</pre>{}{}</div>",
            escape(&text),
            images_html,
            meta_line
        );
        (collapsed, expanded)
    };
    let preview: String = arguments.unwrap_or_default().chars().take(80).collect();
    let summary = format!(
        "<summary><span class=\"tool-name\">{}</span> \
         <span class=\"tool-state tool-{}\">{}</span> \
         <span class=\"tool-args-preview\">{}</span></summary>",
        escape(name),
        state,
        escape(state),
        escape(&preview)
    );
    (
        format!("{summary}{collapsed}{expanded}"),
        format!("message-tool tool-{state}"),
    )
}

/// The sidebar label for a tool card: the name, and the state when it is not a
/// plain success, so a reader scanning the list sees the failure.
fn tool_label(name: &str, outcome: Option<&Record>) -> String {
    match outcome {
        Some(Record::ToolResult { status, .. })
            if *status != lca_protocol::ToolResultStatus::Ok =>
        {
            format!("tool: {name} ({})", status.as_str())
        }
        None => format!("tool: {name} (running)"),
        _ => format!("tool: {name}"),
    }
}

/// The bookmark names still standing, in the order they were first written
/// (gh #404 slice 2): a later `label` on one target replaces the name it
/// carried, and a clear removes it - the log's own rule
/// (`docs/session-log-format.md`, `/labels`).
fn bookmark_names(records: &[Record]) -> Vec<(&str, &str)> {
    let mut order: Vec<&str> = Vec::new();
    let mut names: BTreeMap<&str, &str> = BTreeMap::new();
    for record in records {
        if let Record::Label {
            target_id, label, ..
        } = record
        {
            match label {
                Some(name) => {
                    if !names.contains_key(target_id.as_str()) {
                        order.push(target_id.as_str());
                    }
                    names.insert(target_id.as_str(), name.as_str());
                }
                None => {
                    names.remove(target_id.as_str());
                }
            }
        }
    }
    order
        .into_iter()
        .filter_map(|target| names.get(target).map(|name| (target, *name)))
        .collect()
}

/// Render the records to one self-contained page. Text content is the
/// transcript's text in order; `display: false` records hide behind
/// the toggle; unknown hashes leave the stub text standing.
///
/// A tool call and its result become one card (gh #404 slice 1); the card opens
/// when its call id is in [`HtmlView::expanded`]. The theme's colours arrive as
/// CSS custom properties and are written into a `:root` block; with none, the
/// stylesheet's own literals (a readable dark page) apply.
///
/// Every row carries its role (gh #404 slice 2), and the sidebar's branch
/// section lists the fork points, bookmarks and branch summaries the file holds.
pub fn render_html(
    title: &str,
    records: &[Record],
    attachments: &BTreeMap<String, HtmlImage>,
    view: &HtmlView,
) -> String {
    // Which outcome answers which call, by call id. A result keeps its own card
    // when no call claims it (an orphan is data - the log is append-only).
    let mut answers: HashMap<&str, usize> = HashMap::new();
    for (index, record) in records.iter().enumerate() {
        if let Record::ToolResult { call_id, .. } = record {
            answers.entry(call_id.as_str()).or_insert(index);
        }
    }
    let bookmarks = bookmark_names(records);
    let mut claimed: BTreeSet<usize> = BTreeSet::new();
    let mut rows: Vec<Row> = Vec::new();
    // Which row shows which record, so a bookmark (or a summary's abandoned
    // tip) links to the row a reader sees rather than to a record index.
    let mut row_of_record: HashMap<String, String> = HashMap::new();
    let mut fork_links: Vec<BranchLink> = Vec::new();
    let mut summary_links: Vec<BranchLink> = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let id = format!("m{index}");
        if claimed.contains(&index) {
            // Already printed inside its call's card.
            continue;
        }
        let before = rows.len();
        match record {
            Record::User {
                content,
                attachments: hashes,
                ..
            } => {
                let mut body = format!("<p>{}</p>", escape(content));
                for hash in hashes {
                    if let Some(image) = attachments.get(hash) {
                        body.push_str(&image_tag(image));
                    }
                }
                rows.push(Row {
                    id: id.clone(),
                    label: format!("you: {}", preview(content)),
                    class: "message-user".to_string(),
                    body,
                    hidden: false,
                    open: None,
                    role: PageRole::User,
                });
            }
            Record::Assistant { content, .. } => {
                let mut body = String::new();
                let mut text = String::new();
                let mut images_html = String::new();
                for block in content {
                    match block {
                        lca_protocol::ContentBlock::Text { text: part } => {
                            text.push_str(part);
                        }
                        lca_protocol::ContentBlock::Image { media_type, bytes } => {
                            images_html.push_str(&image_tag(&HtmlImage {
                                media_type: media_type.clone(),
                                bytes: bytes.clone(),
                            }));
                        }
                        _ => {}
                    }
                }
                body.push_str(&format!("<p>{}</p>", escape(&text)));
                body.push_str(&images_html);
                rows.push(Row {
                    id: id.clone(),
                    label: format!("assistant: {}", preview(&text)),
                    class: "message-assistant".to_string(),
                    body,
                    hidden: false,
                    open: None,
                    role: PageRole::Assistant,
                });
            }
            Record::ToolCall {
                call_id,
                name,
                arguments,
                ..
            } => {
                let at = answers.get(call_id.as_str()).copied();
                if let Some(at) = at {
                    claimed.insert(at);
                }
                let outcome = at.and_then(|at| records.get(at));
                let (body, class) = tool_card(
                    name,
                    Some(arguments),
                    outcome,
                    attachments,
                    view.cards.get(call_id),
                );
                rows.push(Row {
                    id: id.clone(),
                    label: tool_label(name, outcome),
                    class,
                    body,
                    hidden: false,
                    open: Some(view.expanded.contains(call_id)),
                    role: PageRole::Tool,
                });
                // The claimed result is shown by this card, so a bookmark on
                // either id lands on the card.
                if let Some(at) = at
                    && let Some(shown) = records.get(at).and_then(Record::id)
                {
                    row_of_record.insert(shown.to_string(), id.clone());
                }
            }
            Record::ToolResult { call_id, .. } => {
                // No call claimed this result; render it as its own card under
                // the call id so nothing the log holds is dropped.
                let (body, class) = tool_card(
                    call_id.as_str(),
                    None,
                    Some(record),
                    attachments,
                    view.cards.get(call_id.as_str()),
                );
                rows.push(Row {
                    id: id.clone(),
                    label: tool_label(call_id.as_str(), Some(record)),
                    class,
                    body,
                    hidden: false,
                    open: None,
                    role: PageRole::Tool,
                });
            }
            Record::Compaction { summary, .. } => rows.push(Row {
                id: id.clone(),
                label: "compaction summary".to_string(),
                class: "message-compaction".to_string(),
                body: format!("<p>{}</p>", escape(summary)),
                hidden: true,
                open: None,
                role: PageRole::System,
            }),
            Record::CustomMessage {
                custom_type,
                content,
                display,
                ..
            } => rows.push(Row {
                id: id.clone(),
                label: custom_type.clone(),
                class: "message-custom".to_string(),
                body: format!("<p>{}</p>", escape(content)),
                hidden: !display,
                open: None,
                role: PageRole::System,
            }),
            // Gh #404 slice 2: the seam where this session's chain joined its
            // parent's. The inherited history sits **before** this row, so the
            // marker is honest about what the export carries and what it does
            // not (the parent's later records are not in this file).
            Record::ForkPoint {
                parent_session,
                record_id,
                ..
            } => {
                let label = bookmarks
                    .iter()
                    .find(|(target, _)| *target == record_id.as_str())
                    .map(|(_, name)| format!(" (bookmarked `{}`)", escape(name)))
                    .unwrap_or_default();
                let body = format!(
                    "<p>forked from session <code>{}</code> at record <code>{}</code>{label}</p>\
                     <p class=\"message-note\">the history above came from that chain; nothing after \
                     this point in the parent is part of this export</p>",
                    escape(parent_session),
                    escape(record_id),
                );
                rows.push(Row {
                    id: id.clone(),
                    label: format!("forked from {parent_session}"),
                    class: "message-fork".to_string(),
                    body,
                    hidden: false,
                    open: None,
                    role: PageRole::System,
                });
                fork_links.push(BranchLink {
                    row: Some(id.clone()),
                    text: format!(
                        "forked from <code>{}</code> at <code>{}</code>",
                        escape(parent_session),
                        escape(record_id)
                    ),
                    kind: "fork",
                });
            }
            // Gh #404 slice 2: what `/tree` navigation leaves where a path was
            // abandoned (`branch-point` is not on the display path, the summary
            // is). It is model context, so it reads as a row, and the sidebar
            // links it.
            Record::BranchSummary {
                from_id, summary, ..
            } => {
                let mut body = format!("<p>{}</p>", escape(summary));
                match from_id.as_deref() {
                    Some(from) => match row_of_record.get(from) {
                        Some(row) => body.push_str(&format!(
                            "<p class=\"message-note\">the abandoned branch starts at <a href=\"#{}\">\
                             <code>{}</code></a></p>",
                            escape(row),
                            escape(from)
                        )),
                        None => body.push_str(&format!(
                            "<p class=\"message-note\">the abandoned branch it summarises \
                             (<code>{}</code>) is not part of this export</p>",
                            escape(from)
                        )),
                    },
                    None => body.push_str(
                        "<p class=\"message-note\">the abandoned path was empty</p>",
                    ),
                }
                rows.push(Row {
                    id: id.clone(),
                    label: "branch summary".to_string(),
                    class: "message-branch".to_string(),
                    body,
                    hidden: false,
                    open: None,
                    role: PageRole::System,
                });
                summary_links.push(BranchLink {
                    row: Some(id.clone()),
                    text: match from_id.as_deref() {
                        Some(from) => format!(
                            "branch summary (abandoned tip <code>{}</code>)",
                            escape(from)
                        ),
                        None => "branch summary".to_string(),
                    },
                    kind: "summary",
                });
            }
            // A bookmark has no row of its own: it names a row (the sidebar
            // links that one), which is how `/labels` and `/tree` read it too.
            Record::Label { .. } => {}
            _ => {}
        }
        // Every record that got a row of its own is linkable. A claimed result
        // was mapped to its card above, and a `label`/`branch-point`/... has no
        // row to map.
        if rows.len() > before
            && let Some(record_id) = record.id()
        {
            row_of_record.insert(record_id.to_string(), id);
        }
    }
    // A bookmark whose target is not on this page is still a fact the file
    // holds, so it is listed and says why it cannot jump.
    let label_links: Vec<BranchLink> = bookmarks
        .iter()
        .map(|(target, name)| {
            let row = row_of_record.get(*target).cloned();
            let said = match &row {
                Some(row) => rows
                    .iter()
                    .find(|candidate| candidate.id == *row)
                    .map(|candidate| format!(" — {}", escape(&candidate.label)))
                    .unwrap_or_default(),
                None => " (the record it names is not in this export)".to_string(),
            };
            BranchLink {
                row,
                text: format!("<code>[{}]</code>{said}", escape(name)),
                kind: "label",
            }
        })
        .collect();
    let mut sidebar = String::new();
    sidebar.push_str(&controls());
    sidebar.push_str(NOSCRIPT);
    let branches: Vec<&BranchLink> = fork_links
        .iter()
        .chain(label_links.iter())
        .chain(summary_links.iter())
        .collect();
    if !branches.is_empty() {
        sidebar.push_str(
            "<nav id=\"branches\" aria-label=\"Branches and bookmarks\"><h2>branches</h2><ul>",
        );
        for link in &branches {
            sidebar.push_str(&format!("<li class=\"branch-{}\">", link.kind));
            match &link.row {
                // Gh #312's rule, one interpolation further in: the id is
                // exporter input, so it is escaped exactly as the target row's
                // element escapes it.
                Some(row) => {
                    sidebar.push_str(&format!("<a href=\"#{}\">{}</a>", escape(row), link.text))
                }
                None => sidebar.push_str(&link.text),
            }
            sidebar.push_str("</li>");
        }
        sidebar.push_str("</ul>");
        if branches.iter().any(|link| link.kind == "fork") {
            sidebar.push_str(BRANCH_BOUNDARY);
        }
        sidebar.push_str("</nav>");
    }
    sidebar.push_str("<nav id=\"index\" aria-label=\"Messages\">");
    for row in &rows {
        // Gh #312: the id is exporter input, so it is escaped here exactly
        // as it is in the article below; the two must name the same anchor.
        let name = bookmarks
            .iter()
            .find(|(target, _)| {
                row_of_record
                    .get(*target)
                    .is_some_and(|mapped| *mapped == row.id)
            })
            .map(|(_, name)| format!("[{}] ", escape(name)))
            .unwrap_or_default();
        sidebar.push_str(&format!(
            "<a href=\"#{}\" class=\"{}\">{name}{}</a>",
            escape(&row.id),
            row.class,
            escape(&row.label)
        ));
    }
    sidebar.push_str("</nav>");
    let mut main = String::new();
    for row in &rows {
        // Gh #312: `row.class` is already `message-user` / `message-assistant`
        // / ... so `"message{}"` concatenated two class names into one
        // unknown token (`messagemessage-user`), matching none of the
        // stylesheet's `.message-*` selectors. The base `message` marker, the
        // row's own class, and the hidden marker are three separate tokens.
        let hidden_class = if row.hidden { " message-hidden" } else { "" };
        let role = row.role.as_str();
        match row.open {
            // Gh #404 slice 1: a tool card is a `<details>`, so the toggle is
            // the element's own and needs no script. `open` is the state the
            // interface had at export time.
            Some(open) => main.push_str(&format!(
                "<details id=\"{}\" class=\"message {}{}\" data-role=\"{role}\"{}>{}</details>",
                escape(&row.id),
                row.class,
                hidden_class,
                if open { " open" } else { "" },
                row.body
            )),
            None => main.push_str(&format!(
                "<article id=\"{}\" class=\"message {}{}\" data-role=\"{role}\">{}</article>",
                escape(&row.id),
                row.class,
                hidden_class,
                row.body
            )),
        }
    }
    let mut theme = String::new();
    if !view.theme_vars.is_empty() {
        theme.push_str(":root{");
        for (name, value) in &view.theme_vars {
            theme.push_str(&format!("--{}:{};", escape(name), escape(value)));
        }
        theme.push('}');
    }
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\"/>\n<title>{}</title>\n<style>{}{}</style>\n</head>\n<body>\n<header><h1>{}</h1><label><input type=\"checkbox\" id=\"toggle-hidden\"/> show hidden messages</label></header>\n<aside id=\"sidebar\">{}</aside>\n<main id=\"messages\">{}</main>\n<script>{}</script>\n</body>\n</html>\n",
        escape(title),
        theme,
        STYLE,
        escape(title),
        sidebar,
        main,
        SCRIPT
    )
}

/// The page's four controls (gh #404 slice 2), `hidden` in the markup and shown
/// by the script.
///
/// Hidden rather than styled inert on purpose: with scripting off there is
/// nothing they could do, so the page shows [`NOSCRIPT`]'s note instead of
/// buttons that refuse. The filter's options are built from [`PageRole::ALL`],
/// so the enum and the markup cannot drift; the filter is a `<select>` so a
/// reader can reach every role from the keyboard, and the two search arrows are
/// buttons because the count they step through is the script's, not the
/// browser's find-in-page.
fn controls() -> String {
    let mut options = String::from("<option value=\"all\">all</option>");
    for role in PageRole::ALL {
        let name = role.as_str();
        options.push_str(&format!("<option value=\"{name}\">{name}</option>"));
    }
    format!(
        "<div id=\"export-controls\" role=\"group\" aria-label=\"page controls\" hidden>\
<label for=\"role-filter\">role</label><select id=\"role-filter\">{options}</select>\
<label for=\"page-search\">search</label>\
<input id=\"page-search\" type=\"search\" autocomplete=\"off\" placeholder=\"search this page\"/>\
<span id=\"search-status\" role=\"status\" aria-live=\"polite\"></span>\
<button type=\"button\" id=\"search-prev\">prev</button>\
<button type=\"button\" id=\"search-next\">next</button>\
<button type=\"button\" id=\"expand-all\">expand all</button>\
<button type=\"button\" id=\"collapse-all\">collapse all</button>\
</div>"
    )
}

/// What a page without scripting does not have (gh #404 slice 2). The rows,
/// both card views and the branch links are all markup, so the page loses only
/// the four controls.
const NOSCRIPT: &str = "<noscript><p class=\"message-note\">Role filter, in-page search and \
expand/collapse need JavaScript; every message, tool card and branch marker in this export stays \
visible and readable without it.</p></noscript>";

/// The honest boundary of a single-file export (gh #404 slice 2), printed beside
/// the fork markers: the fork chain is resolved into the export, but nothing the
/// file never held is.
const BRANCH_BOUNDARY: &str = "<p class=\"message-note\">One file carries one chain: the history \
this session inherited up to each fork point, its own records, and the bookmarks and branch \
summaries on that chain. The parent's later records, its other branches and any abandoned in-file \
path are not part of this export.</p>";

/// The page style: sidebar left, transcript right, hidden rows
/// collapsed until the toggle shows them.
///
/// Every colour is a `var()` with a literal fallback (gh #404 slice 1): the
/// theme's own values arrive as a `:root` block from the interface, and a page
/// exported by a caller that has no theme still gets the readable dark pair the
/// fallbacks spell out. The card rules are what make the toggle work with no
/// script: a closed `<details>` hides `.view-expanded`, an open one hides
/// `.view-collapsed`.
const STYLE: &str = "body{font-family:system-ui,sans-serif;display:grid;grid-template-columns:240px 1fr;gap:1rem;margin:0;background:var(--pageBg,#18181e);color:var(--text,#e6e6e6)}\
header{grid-column:1/-1;display:flex;justify-content:space-between;align-items:center;padding:.5rem 1rem;border-bottom:1px solid var(--border,#4a4a52);background:var(--infoBg,#3c3728)}\
#sidebar{padding:1rem;overflow:auto;border-right:1px solid var(--border,#4a4a52);max-height:100vh}\
#sidebar a{display:block;padding:.25rem 0;color:inherit;text-decoration:none}\
#sidebar h2{font-size:1rem;margin:.5rem 0}\
#export-controls{display:grid;grid-template-columns:auto 1fr;gap:.25rem .5rem;align-items:center;padding-bottom:.5rem;border-bottom:1px solid var(--border,#4a4a52)}\
#export-controls input,#export-controls select{background:var(--cardBg,#1e1e24);color:var(--text,#e6e6e6);border:1px solid var(--border,#4a4a52);padding:.1rem .25rem}\
#export-controls button{cursor:pointer}\
#search-status{color:var(--muted,#9a9a9a);font-size:.9em}\
#branches ul{margin:0;padding-left:1rem}\
.branch-label,.branch-summary{color:var(--muted,#9a9a9a)}\
main{padding:1rem;max-width:60rem}\
article,details{border-bottom:1px solid var(--border,#4a4a52);padding:.5rem 0;display:block}\
article img{max-width:100%}\
[hidden]{display:none!important}\
.message-user{background:var(--userBg,#2c2d37);color:var(--userText,#e6e6e6);padding:.5rem}\
.message-compaction,.message-custom,.message-fork,.message-branch{color:var(--muted,#9a9a9a)}\
.message-note{color:var(--muted,#9a9a9a);font-size:.9em}\
.message-tool{background:var(--toolBg,#1e1e24)}\
.message-tool.tool-ok{background:var(--toolOkBg,#1e1e24)}\
.message-tool.tool-error,.message-tool.tool-denied,.message-tool.tool-timeout{background:var(--toolErrBg,#3c2828)}\
.message-tool>summary{cursor:pointer;list-style:revert}\
.tool-name,.tool-state{font-weight:600}\
.tool-error .tool-state,.tool-denied .tool-state,.tool-timeout .tool-state{color:var(--toolErrInk,#f5777a)}\
.tool-ok .tool-state{color:var(--toolOkInk,#38be81)}\
.tool-running .tool-state{color:var(--muted,#9a9a9a)}\
.tool-args-preview{color:var(--muted,#9a9a9a)}\
.message-tool:not([open]) .view-expanded{display:none}\
.message-tool[open] .view-collapsed{display:none}\
.search-hit{outline:1px dashed var(--accent,#ab8ff5)}\
.search-current{outline:2px solid var(--accent,#ab8ff5)}\
pre{overflow-x:auto;white-space:pre-wrap;margin:.25rem 0}\
.tool-output{color:var(--text,#e6e6e6)}\
.tool-meta{color:var(--muted,#9a9a9a);font-size:.9em}\
.message-hidden{display:none}\
body.show-hidden .message-hidden{display:block}\
code{background:var(--infoBg,#3c3728);padding:.1rem .3rem}";

/// The page's script (gh #404 slice 2): one inline classic script, no module, no
/// `eval`, no storage.
///
/// **Progressive enhancement.** The controls are `hidden` in the markup; this
/// script reveals them, so a page opened with scripting off keeps every row,
/// both card views and every branch marker and loses only the controls (the
/// `<noscript>` note says which). Every function is a top-level declaration so
/// the page can be inspected from a console - and so a receipt can call the
/// rules directly without a browser.
///
/// **The rules, stated once:**
///
/// - the filter hides rows by `hidden`; `all` shows every role;
/// - search reads each row's own `textContent`, so a query matches text inside a
///   **collapsed** card (both views are in the DOM), and the hit count is the
///   number of *visible* rows that match, so the filter and the search compose;
/// - stepping to a hit opens its card if it is a `<details>` and scrolls it into
///   view - the match is made reachable, never merely counted;
/// - expand/collapse all writes `open` on the DOM and **persists nothing**: the
///   file's attributes are the exported state, so a reload returns to it.
const SCRIPT: &str = r##"// The export page's controls (gh #404 slice 2). See the module docs for the
// rules; nothing here is persisted and no storage API is used.
function pageRows(root){return Array.prototype.slice.call(root.querySelectorAll("#messages > [data-role]"));}
function visibleRows(rows, role){return rows.filter(function(row){return role === "all" || row.dataset.role === role;});}
function searchText(row){return (row.textContent || "").toLowerCase().replace(/\s+/g, " ");}
function matchingRows(rows, query){if (!query) return []; return rows.filter(function(row){return searchText(row).indexOf(query) !== -1;});}
function showRole(rows, role){rows.forEach(function(row){row.hidden = role !== "all" && row.dataset.role !== role;});}
function revealRow(row){if (row.tagName === "DETAILS") row.open = true; row.classList.add("search-current"); row.scrollIntoView({block: "center"});}
function clearSearch(rows){rows.forEach(function(row){row.classList.remove("search-hit", "search-current");});}
function setAllOpen(rows, open){rows.forEach(function(row){if (row.tagName === "DETAILS") row.open = open;});}
(function(){
  var controls = document.getElementById("export-controls");
  if (!controls) return;
  controls.hidden = false;
  document.getElementById("toggle-hidden").addEventListener("change", function(e){
    document.body.classList.toggle("show-hidden", e.target.checked);
  });
  var role = document.getElementById("role-filter");
  var query = document.getElementById("page-search");
  var status = document.getElementById("search-status");
  var rows = pageRows(document);
  var hits = [];
  var current = -1;
  function count(){
    status.textContent = query.value.trim()
      ? (hits.length ? (current + 1) + "/" + hits.length : "0/0")
      : "";
  }
  function refresh(){
    clearSearch(rows);
    var needle = query.value.trim().toLowerCase().replace(/\s+/g, " ");
    hits = matchingRows(visibleRows(rows, role.value), needle);
    current = -1;
    hits.forEach(function(row){row.classList.add("search-hit");});
    count();
  }
  function step(direction){
    if (!hits.length) return;
    rows.forEach(function(row){row.classList.remove("search-current");});
    current = (current + direction + hits.length) % hits.length;
    revealRow(hits[current]);
    count();
  }
  role.addEventListener("change", function(){showRole(rows, role.value); refresh();});
  query.addEventListener("input", refresh);
  document.getElementById("search-next").addEventListener("click", function(){step(1);});
  document.getElementById("search-prev").addEventListener("click", function(){step(-1);});
  document.getElementById("expand-all").addEventListener("click", function(){setAllOpen(rows, true);});
  document.getElementById("collapse-all").addEventListener("click", function(){setAllOpen(rows, false);});
  showRole(rows, role.value);
})();"##;

use std::path::{Path, PathBuf};

use super::store::{write_atomic, write_export};
use super::{ExportOptions, Session, SessionStore};
use crate::Result;
use crate::view::ViewMode;

impl SessionStore {
    /// The export's `attachments` map: every hash a record references,
    /// mapped to its sidecar path. A fork's resolved records reference the
    /// ancestor's files, so the search walks the fork chain and the path is
    /// relative to the export file: `attachments/<hash>` when the session
    /// owns the file, `../<owner>/attachments/<hash>` when an ancestor does.
    /// Only files that exist are listed; the format allows inline base64
    /// too, but the sidecar keeps large tool output out of the JSON
    /// (`docs/session-log-format.md`).
    fn attachment_map(
        &self,
        session: &Session,
        records: &[lca_protocol::Record],
    ) -> serde_json::Map<String, serde_json::Value> {
        let mut map = serde_json::Map::new();
        // gh #311: the SAME walker the GC uses, so "export resolves" and "gc
        // keeps" cannot drift apart again. It used to be an inline closure
        // here and a different one in `store::gc`, and they disagreed about
        // tool-result images.
        for hash in crate::attachments::reachable_set(records) {
            let Some(path) = self.attachment_path(session, &hash) else {
                continue;
            };
            let own = session.dir().join("attachments").join(&hash);
            let value = if path == own {
                format!("attachments/{hash}")
            } else {
                let owner = path
                    .parent()
                    .and_then(Path::parent)
                    .and_then(Path::file_name)
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!("../{owner}/attachments/{hash}")
            };
            map.insert(hash, serde_json::Value::String(value));
        }
        map
    }

    /// Export the resolved record list with metadata
    /// (`docs/session-log-format.md`); `permission`, `extension-event`,
    /// `usage`, and `custom` records are stripped unless `audit` is set
    /// (FR-SESS-7). Writes beside the session log.
    pub fn export(&self, session: &Session, options: ExportOptions) -> Result<PathBuf> {
        self.export_to(session, options, session.dir())
    }

    /// Export the resolved record list as [`Self::export`] does, but into
    /// `dir` (gh #680): a volatile `--no-session` run writes its explicit
    /// export to the durable working directory instead of the temp session dir
    /// that disappears at exit. The file name stays `export.json` /
    /// `export-audit.json`.
    pub fn export_to(
        &self,
        session: &Session,
        options: ExportOptions,
        dir: &Path,
    ) -> Result<PathBuf> {
        // Gh #625 §3: the exporter writes the view the importer builds from. A
        // user export is the **transcript** (Display: forks followed, compaction
        // resolved); `--audit` keeps the raw walk. It used to write Audit for
        // both, so an import of a compacted session replayed records the model
        // never saw.
        let mode = if options.audit {
            ViewMode::Audit
        } else {
            ViewMode::Display
        };
        let resolved = self.read_with(session, mode)?;
        let mut records = if options.audit {
            resolved.records
        } else {
            strip_for_export(resolved.records)
        };
        // Gh #159 / FR-SESS-7: exports redact tool-result payloads even for
        // older logs written before the write-path gate; already-redacted text
        // is a no-op.
        crate::redact::redact_records(&mut records);
        let meta = self.meta(session)?;
        let attachments = self.attachment_map(session, &records);
        let document = serde_json::json!({
            "meta": meta,
            "records": records,
            "attachments": attachments,
        });
        let out = dir.join(if options.audit {
            "export-audit.json"
        } else {
            "export.json"
        });
        let bytes = serde_json::to_vec_pretty(&document)?;
        if dir == session.dir() {
            write_atomic(&out, &bytes)?;
        } else {
            write_export(&out, &bytes)?;
        }
        Ok(out)
    }

    /// Write the self-contained HTML transcript beside the JSON
    /// export (gh #57): the same records (audit-filtered alike),
    /// attachments inlined as data URLs. Missing files resolve to
    /// their stub text, never an error.
    ///
    /// `view` is what the interface saw (gh #404 slice 1): the theme's colours
    /// and the tool cards that were open. A caller with no interface - `lca
    /// export --html` from a script - passes [`HtmlView::default`], and the page
    /// then opens every card collapsed in the stylesheet's fallback colours.
    pub fn export_html(
        &self,
        session: &Session,
        options: ExportOptions,
        view: &HtmlView,
    ) -> Result<PathBuf> {
        self.export_html_to(session, options, view, session.dir())
    }

    /// Write the self-contained HTML transcript as [`Self::export_html`] does,
    /// but into `dir` instead of beside the session log (gh #680).
    pub fn export_html_to(
        &self,
        session: &Session,
        options: ExportOptions,
        view: &HtmlView,
        dir: &Path,
    ) -> Result<PathBuf> {
        let mode = if options.audit {
            ViewMode::Audit
        } else {
            ViewMode::Display
        };
        let resolved = self.read_with(session, mode)?;
        let mut records = if options.audit {
            resolved.records
        } else {
            strip_for_export(resolved.records)
        };
        crate::redact::redact_records(&mut records);
        let mut images = std::collections::BTreeMap::new();
        // gh #311: the same walker as gc and the JSON export map. A
        // tool-result text spill also lands here now, which is harmless: the
        // `sniff_image_media_type` gate below drops anything that is not an
        // image, so the inlined set is unchanged.
        for hash in crate::attachments::reachable_set(&records) {
            let Some(path) = self.attachment_path(session, &hash) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Some(media_type) = lca_protocol::sniff_image_media_type(&bytes) else {
                continue;
            };
            images.insert(
                hash,
                HtmlImage {
                    media_type: media_type.to_string(),
                    bytes,
                },
            );
        }
        let title = self
            .meta(session)
            .map(|meta| meta.title)
            .unwrap_or_else(|_| session.id().to_string());
        let html = render_html(&title, &records, &images, view);
        let out = dir.join("export.html");
        if dir == session.dir() {
            write_atomic(&out, html.as_bytes())?;
        } else {
            write_export(&out, html.as_bytes())?;
        }
        Ok(out)
    }
}

/// The user-export record set (gh #625 §3): audit-only records removed, and every
/// surviving record's `parent` relinked to the nearest survivor.
///
/// Stripping used to leave a dangling `parent` - a `tool-result` whose parent was
/// a stripped `permission` - and `ancestry` stops at a link it cannot resolve, so
/// importing the export **silently dropped every earlier turn**. Two ways out:
/// keep the stripped records (they carry permission answers and usage, which the
/// export's own doc promises to leave out) or relink. Relinking keeps the
/// promise and the chain: a survivor whose parent was stripped points at the last
/// record that survived before it, and one with nothing before it becomes a root
/// (which `ancestry` treats as "everything earlier is history", so nothing is
/// lost there either).
fn strip_for_export(records: Vec<lca_protocol::Record>) -> Vec<lca_protocol::Record> {
    use std::collections::HashMap;
    // id -> the nearest surviving ancestor's id (`None`: nothing survived before
    // it, so the child becomes a root).
    let mut redirect: HashMap<String, Option<String>> = HashMap::new();
    let mut last_survived: Option<String> = None;
    let mut kept = Vec::with_capacity(records.len());
    for mut record in records {
        if matches!(
            record,
            lca_protocol::Record::Permission { .. }
                | lca_protocol::Record::ExtensionEvent { .. }
                | lca_protocol::Record::Usage { .. }
                | lca_protocol::Record::Custom { .. }
        ) {
            if let Some(id) = record.id() {
                redirect.insert(id.to_string(), last_survived.clone());
            }
            continue;
        }
        if let Some(parent) = record.parent().map(str::to_string) {
            let mut target = Some(parent);
            // Follow the redirect chain, bounded: a cycle cannot exist in an
            // append-only log, but the guard keeps a corrupt one finite.
            for _ in 0..records_len_hint() {
                let Some(current) = target.clone() else {
                    break;
                };
                match redirect.get(&current) {
                    Some(next) => target = next.clone(),
                    None => break,
                }
            }
            if target.as_deref() != record.parent() {
                match target.as_deref() {
                    Some(parent) => record.set_parent(parent),
                    None => record.clear_parent(),
                }
            }
        }
        if let Some(id) = record.id().map(str::to_string) {
            last_survived = Some(id);
        }
        kept.push(record);
    }
    kept
}

/// The redirect walk's bound: an append-only log's chains are finite, so this is
/// only a guard against a corrupt file.
fn records_len_hint() -> usize {
    8
}
