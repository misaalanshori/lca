//! The shared `tool-card` script both delivery modes run (gh #407 §4.4,
//! NFR-25): one function produces the rows the host lays out in the card, so
//! the WASM guest and the native twin cannot disagree.
//!
//! The script also carries the two hostile cases the host's fallback rule
//! names: a **refusal** (`--arguments` containing `"card":"refuse"`) returns
//! the inner error, an **invalid row** (`"card":"bad-tree"`) returns a
//! dangling child index, and the guest-only **trap** (`"card":"trap"`) is
//! handled by the WASM wrapper because a native panic would take the host
//! process with it (the same split the existing `trap` tool mode uses).

/// Whether this card ask is the guest-only trap probe.
pub fn tool_card_should_trap(card: &lca_protocol::ToolCard) -> bool {
    card.arguments.contains("\"card\":\"trap\"")
}

/// The scripted card rows for one ask, identical in both delivery modes.
pub fn tool_card_script(
    card: &lca_protocol::ToolCard,
) -> Result<Vec<lca_protocol::Widget>, String> {
    use lca_protocol::Widget;
    if card.arguments.contains("\"card\":\"refuse\"") {
        return Err("the conformance renderer refused this card".to_string());
    }
    if card.arguments.contains("\"card\":\"bad-tree\"") {
        return Ok(vec![Widget::Boxed {
            title: Some("broken row".to_string()),
            border: None,
            background: None,
            child: 99,
        }]);
    }
    let full = card
        .content
        .clone()
        .unwrap_or_else(|| "(pending)".to_string());
    // A collapsed card carries a bounded summary, not the whole result: the
    // reader's Ctrl+O (or click) asks again with `expanded: true` for the rest.
    let result = if card.expanded {
        full.clone()
    } else {
        let mut head: String = full.chars().take(24).collect();
        if full.chars().count() > 24 {
            head.push('…');
        }
        head
    };
    let state = if card.is_partial {
        "partial"
    } else {
        "settled"
    };
    let open = if card.expanded {
        "expanded"
    } else {
        "collapsed"
    };
    let mut rows = vec![
        Widget::StyledText {
            content: format!("conformance card [{state}, {open}]"),
            style: lca_protocol::TextStyle {
                fg: Some("accent".to_string()),
                bg: None,
                bold: true,
                dim: false,
                italic: false,
                underline: false,
            },
        },
        Widget::KeyValue(vec![
            ("tool".to_string(), card.tool_name.clone()),
            ("result".to_string(), result),
        ]),
    ];
    if card.expanded {
        rows.push(Widget::Text {
            content: format!("args: {}", card.arguments),
            role: "muted".to_string(),
        });
    }
    let children: Vec<u32> = (1..=rows.len() as u32).collect();
    let mut nodes = vec![Widget::Column(children)];
    nodes.extend(rows);
    Ok(nodes)
}
