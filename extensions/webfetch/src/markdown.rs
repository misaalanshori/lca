//! HTML to Markdown, through `htmd`.

use htmd::Element;
use htmd::element_handler::{Context, HandlerResult, Handlers};
use htmd::node::Node;

/// Elements nested deeper than this send the page to the plain-text fallback.
/// The converter is recursive, and a page can nest thousands of them; a
/// `NestingDepthLimit::Omit` drops the deeper words, while `Error` refuses the
/// whole conversion so `html_to_text` still returns every word.
const MAX_DEPTH: usize = 256;

/// One table row, every cell on one line. A `th` counts like a `td`.
fn row(handlers: &dyn Handlers, line: &Node<'_>) -> Vec<String> {
    let mut cells = Vec::new();
    for cell in line.children().iter() {
        if matches!(cell.tag_name(), Some("td" | "th")) {
            let text = handlers.walk_children_content(&cell, Context::BLOCK);
            let words: Vec<&str> = text.split_whitespace().collect();
            cells.push(words.join(" ").replace('|', "\\|"));
        }
    }
    cells
}

fn holds_table(node: &Node<'_>) -> bool {
    node.children()
        .iter()
        .any(|child| child.tag_name() == Some("table") || holds_table(&child))
}

/// A table as Markdown. The library's own handler drops `th` cells below the
/// first row and `td` cells in it, so row labels and values would be lost.
fn table(handlers: &dyn Handlers, element: &Element) -> Option<HandlerResult> {
    let mut rows = Vec::new();
    let mut out = String::from("\n\n");
    for part in element.node.children().iter() {
        match part.tag_name() {
            Some("caption") => {
                let caption = handlers.walk_children_content(&part, Context::BLOCK);
                out.push_str(caption.trim());
                out.push_str("\n\n");
            }
            Some("tr") => rows.push(row(handlers, &part)),
            Some("thead" | "tbody" | "tfoot") => {
                for line in part.children().iter() {
                    if line.tag_name() == Some("tr") {
                        rows.push(row(handlers, &line));
                    }
                }
            }
            _ => {}
        }
    }
    rows.retain(|cells| !cells.is_empty());
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if width < 2 || holds_table(element.node) {
        // One column, or a table that only places other things on the page.
        return Some(handlers.walk_children(element.node, element.context));
    }
    for (index, mut cells) in rows.into_iter().enumerate() {
        cells.resize(width, String::new());
        out.push_str(&format!("| {} |\n", cells.join(" | ")));
        if index == 0 {
            out.push_str(&format!("|{}\n", " - |".repeat(width)));
        }
    }
    out.push('\n');
    Some(out.into())
}

/// `None` when nothing is left, so the caller can fall back to plain text.
pub(crate) fn to_markdown(html: &str) -> Option<String> {
    use htmd::options::{NestingDepthLimit, Options};
    let options = Options {
        ul_bullet_spacing: 1,
        ol_number_spacing: 1,
        pad_table_cells: false,
        bare_pre_as_code_block: true,
        nesting_depth_limit: NestingDepthLimit::Error(MAX_DEPTH),
        ..Options::default()
    };
    let text = htmd::HtmlToMarkdown::builder()
        .options(options)
        .add_handler(vec!["table"], table)
        .build()
        .convert(html)
        .ok()?;
    (!text.trim().is_empty()).then_some(text)
}
