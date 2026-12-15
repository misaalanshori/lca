//! The `tool-renderer` world's conformance guest (gh #407 §4.4).
//!
//! The shared [`crate::tool_card_script`] is the answer; this module only
//! crosses it. The trap probe lives here because a native panic would take
//! the host process with it (the crate docs' guest-only rule).

wit_bindgen::generate!({
    path: "../../wit",
    world: "tool-renderer",
    export_macro_name: "export_tool_card",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/ui@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
    },
});

use exports::lca::ext::tool_card::{Card, Guest as ToolCardGuest, Widget as WasmWidget};
use lca::ext::types::TextStyle as WasmTextStyle;

pub struct ToolCardWasm;

fn to_wit(widget: lca_protocol::Widget) -> WasmWidget {
    use lca_protocol::Widget as W;
    match widget {
        W::Text { content, role } => WasmWidget::Text((content, role)),
        W::StyledText { content, style } => WasmWidget::StyledText((
            content,
            WasmTextStyle {
                fg: style.fg,
                bg: style.bg,
                bold: style.bold,
                dim: style.dim,
                italic: style.italic,
                underline: style.underline,
            },
        )),
        W::Markdown { source } => WasmWidget::Markdown(source),
        W::Button { id, label } => WasmWidget::Button((id, label)),
        W::Table { headers, rows } => WasmWidget::Table((headers, rows)),
        W::ScrollContainer {
            max_height,
            children,
        } => WasmWidget::ScrollContainer((max_height, children)),
        W::Image { media_type, bytes } => WasmWidget::Image((media_type, bytes)),
        W::Boxed {
            title,
            border,
            background,
            child,
        } => WasmWidget::Boxed((title, border, background, child)),
        W::Row(children) => WasmWidget::Row(children),
        W::Column(children) => WasmWidget::Column(children),
        W::Spinner { frames } => WasmWidget::Spinner(frames),
        W::Progress { label, fill } => WasmWidget::Progress((label, fill)),
        W::KeyValue(pairs) => WasmWidget::Keyvalue(pairs),
        W::Vendor(kind) => WasmWidget::Vendor(kind),
    }
}

impl ToolCardGuest for ToolCardWasm {
    fn render(card: Card) -> Result<Vec<WasmWidget>, String> {
        let protocol_card = lca_protocol::ToolCard {
            tool_name: card.tool_name,
            arguments: card.arguments,
            content: card.content,
            expanded: card.expanded,
            is_partial: card.is_partial,
        };
        if crate::tool_card_should_trap(&protocol_card) {
            #[allow(clippy::panic)] // the trap probe traps by design (FR-EXT-3 row).
            {
                panic!("conformance tool-card trap requested");
            }
        }
        crate::tool_card_script(&protocol_card).map(|nodes| nodes.into_iter().map(to_wit).collect())
    }
}

export_tool_card!(ToolCardWasm);
