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
    let text = content.unwrap_or("[no output]");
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
    let collapsed = if status.is_some() {
        format!(
            "<div class=\"view view-collapsed\"><p>{}</p></div>",
            escape(&head(text))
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
        escape(text),
        images_html,
        meta_line
    );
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

/// Render the records to one self-contained page. Text content is the
/// transcript's text in order; `display: false` records hide behind
/// the toggle; unknown hashes leave the stub text standing.
///
/// A tool call and its result become one card (gh #404 slice 1); the card opens
/// when its call id is in [`HtmlView::expanded`]. The theme's colours arrive as
/// CSS custom properties and are written into a `:root` block; with none, the
/// stylesheet's own literals (a readable dark page) apply.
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
    let mut claimed: BTreeSet<usize> = BTreeSet::new();
    let mut rows: Vec<Row> = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let id = format!("m{index}");
        if claimed.contains(&index) {
            // Already printed inside its call's card.
            continue;
        }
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
                    id,
                    label: format!("you: {}", preview(content)),
                    class: "message-user".to_string(),
                    body,
                    hidden: false,
                    open: None,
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
                    id,
                    label: format!("assistant: {}", preview(&text)),
                    class: "message-assistant".to_string(),
                    body,
                    hidden: false,
                    open: None,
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
                let (body, class) = tool_card(name, Some(arguments), outcome, attachments);
                rows.push(Row {
                    id,
                    label: tool_label(name, outcome),
                    class,
                    body,
                    hidden: false,
                    open: Some(view.expanded.contains(call_id)),
                });
            }
            Record::ToolResult { call_id, .. } => {
                // No call claimed this result; render it as its own card under
                // the call id so nothing the log holds is dropped.
                let (body, class) = tool_card(call_id.as_str(), None, Some(record), attachments);
                rows.push(Row {
                    id,
                    label: tool_label(call_id.as_str(), Some(record)),
                    class,
                    body,
                    hidden: false,
                    open: None,
                });
            }
            Record::Compaction { summary, .. } => rows.push(Row {
                id,
                label: "compaction summary".to_string(),
                class: "message-compaction".to_string(),
                body: format!("<p>{}</p>", escape(summary)),
                hidden: true,
                open: None,
            }),
            Record::CustomMessage {
                custom_type,
                content,
                display,
                ..
            } => rows.push(Row {
                id,
                label: custom_type.clone(),
                class: "message-custom".to_string(),
                body: format!("<p>{}</p>", escape(content)),
                hidden: !display,
                open: None,
            }),
            _ => {}
        }
    }
    let mut sidebar = String::new();
    for row in &rows {
        // Gh #312: the id is exporter input, so it is escaped here exactly
        // as it is in the article below; the two must name the same anchor.
        sidebar.push_str(&format!(
            "<a href=\"#{}\" class=\"{}\">{}</a>",
            escape(&row.id),
            row.class,
            escape(&row.label)
        ));
    }
    let mut main = String::new();
    for row in &rows {
        // Gh #312: `row.class` is already `message-user` / `message-assistant`
        // / ... so `"message{}"` concatenated two class names into one
        // unknown token (`messagemessage-user`), matching none of the
        // stylesheet's `.message-*` selectors. The base `message` marker, the
        // row's own class, and the hidden marker are three separate tokens.
        let hidden_class = if row.hidden { " message-hidden" } else { "" };
        match row.open {
            // Gh #404 slice 1: a tool card is a `<details>`, so the toggle is
            // the element's own and needs no script. `open` is the state the
            // interface had at export time.
            Some(open) => main.push_str(&format!(
                "<details id=\"{}\" class=\"message {}{}\"{}>{}</details>",
                escape(&row.id),
                row.class,
                hidden_class,
                if open { " open" } else { "" },
                row.body
            )),
            None => main.push_str(&format!(
                "<article id=\"{}\" class=\"message {}{}\">{}</article>",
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
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\"/>\n<title>{}</title>\n<style>{}{}</style>\n</head>\n<body>\n<header><h1>{}</h1><label><input type=\"checkbox\" id=\"toggle-hidden\"/> show hidden messages</label></header>\n<nav id=\"sidebar\">{}</nav>\n<main>{}</main>\n<script>{}</script>\n</body>\n</html>\n",
        escape(title),
        theme,
        STYLE,
        escape(title),
        sidebar,
        main,
        SCRIPT
    )
}

/// The page style: sidebar left, transcript right, hidden rows
/// collapsed until the toggle shows them.
///
/// Every colour is a `var()` with a literal fallback (gh #404 slice 1): the
/// theme's own values arrive as a `:root` block from the interface, and a page
/// exported by a caller that has no theme still gets the readable dark pair the
/// fallbacks spell out. The card rules are what make the toggle work with no
/// script: a closed `<details>` hides `.view-expanded`, an open one hides
/// `.view-collapsed`.
const STYLE: &str = "body{font-family:system-ui,sans-serif;display:grid;grid-template-columns:220px 1fr;gap:1rem;margin:0;background:var(--pageBg,#18181e);color:var(--text,#e6e6e6)}\
header{grid-column:1/-1;display:flex;justify-content:space-between;align-items:center;padding:.5rem 1rem;border-bottom:1px solid var(--border,#4a4a52);background:var(--infoBg,#3c3728)}\
#sidebar{padding:1rem;overflow:auto;border-right:1px solid var(--border,#4a4a52);max-height:100vh}\
#sidebar a{display:block;padding:.25rem 0;color:inherit;text-decoration:none}\
main{padding:1rem;max-width:60rem}\
article,details{border-bottom:1px solid var(--border,#4a4a52);padding:.5rem 0;display:block}\
article img{max-width:100%}\
.message-user{background:var(--userBg,#2c2d37);color:var(--userText,#e6e6e6);padding:.5rem}\
.message-compaction,.message-custom{color:var(--muted,#9a9a9a)}\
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
pre{overflow-x:auto;white-space:pre-wrap;margin:.25rem 0}\
.tool-output{color:var(--text,#e6e6e6)}\
.tool-meta{color:var(--muted,#9a9a9a);font-size:.9em}\
.message-hidden{display:none}\
body.show-hidden .message-hidden{display:block}\
code{background:var(--infoBg,#3c3728);padding:.1rem .3rem}";

/// The hidden-message toggle: one checkbox, one class.
const SCRIPT: &str = "document.getElementById('toggle-hidden').addEventListener('change',function(e){document.body.classList.toggle('show-hidden',e.target.checked);});";

use std::path::{Path, PathBuf};

use super::store::write_atomic;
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
    /// (FR-SESS-7).
    pub fn export(&self, session: &Session, options: ExportOptions) -> Result<PathBuf> {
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
        let records = if options.audit {
            resolved.records
        } else {
            strip_for_export(resolved.records)
        };
        let meta = self.meta(session)?;
        let attachments = self.attachment_map(session, &records);
        let document = serde_json::json!({
            "meta": meta,
            "records": records,
            "attachments": attachments,
        });
        let out = session.dir().join(if options.audit {
            "export-audit.json"
        } else {
            "export.json"
        });
        write_atomic(&out, &serde_json::to_vec_pretty(&document)?)?;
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
        let mode = if options.audit {
            ViewMode::Audit
        } else {
            ViewMode::Display
        };
        let resolved = self.read_with(session, mode)?;
        let records = if options.audit {
            resolved.records
        } else {
            strip_for_export(resolved.records)
        };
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
        let out = session.dir().join("export.html");
        write_atomic(&out, html.as_bytes())?;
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
