//! The shared `editor-component` script both delivery modes run (gh #407
//! §4.4, NFR-25): one function produces the composer rows, so the WASM guest
//! and the native twin cannot disagree.
//!
//! The script also carries the hostile cases the host's fallback rule names: a
//! **refusal** (`"editor-refuse"` in the draft) returns the inner error, an
//! **invalid row** (`"editor-bad-tree"`) returns a dangling child index, and
//! the guest-only **trap** (`"editor-trap"`) is handled by the WASM wrapper
//! because a native panic would take the host process with it.

/// Whether this composer ask is the guest-only trap probe.
pub fn editor_component_should_trap(composer: &lca_protocol::Composer) -> bool {
    composer.text.contains("editor-trap")
}

/// The scripted composer rows for one frame, identical in both delivery modes.
pub fn editor_component_script(
    composer: &lca_protocol::Composer,
) -> Result<Vec<lca_protocol::Widget>, String> {
    use lca_protocol::Widget;
    if composer.text.contains("editor-refuse") {
        return Err("the conformance editor refused this composer".to_string());
    }
    if composer.text.contains("editor-bad-tree") {
        return Ok(vec![Widget::Boxed {
            title: Some("broken composer row".to_string()),
            border: None,
            background: None,
            child: 99,
        }]);
    }
    let focus = if composer.focused {
        "focused"
    } else {
        "unfocused"
    };
    let draft = composer.text.replace('\n', "⏎");
    let rows = vec![
        Widget::StyledText {
            content: format!("override composer [{focus}]"),
            style: lca_protocol::TextStyle {
                fg: Some("accent".to_string()),
                bg: None,
                bold: true,
                dim: false,
                italic: false,
                underline: false,
            },
        },
        Widget::Text {
            content: format!("draft: {draft}"),
            role: "default".to_string(),
        },
        Widget::KeyValue(vec![
            ("width".to_string(), composer.width.to_string()),
            ("rows".to_string(), composer.max_rows.to_string()),
        ]),
    ];
    let children: Vec<u32> = (1..=rows.len() as u32).collect();
    let mut nodes = vec![Widget::Column(children)];
    nodes.extend(rows);
    Ok(nodes)
}
