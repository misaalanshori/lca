//! Split from `lib.rs` (cycle 7, P3). Behaviour unchanged.

use super::*;

// ---------------------------------------------------------------------------
// The ui world: widget trees out, interactions in (ADR-0003)
// ---------------------------------------------------------------------------

use lca_ext_abi::host::ui::exports::lca::ext as ui_exports;

/// The WIT case -> protocol widget.
fn from_wit_widget(widget: ui_exports::render::Widget) -> lca_protocol::Widget {
    use lca_protocol::Widget as W;
    use ui_exports::render::Widget as Wit;
    match widget {
        Wit::Text((content, role)) => W::Text { content, role },
        Wit::StyledText((content, style)) => W::StyledText {
            content,
            style: lca_protocol::TextStyle {
                fg: style.fg,
                bg: style.bg,
                bold: style.bold,
                dim: style.dim,
                italic: style.italic,
                underline: style.underline,
            },
        },
        Wit::Markdown(source) => W::Markdown { source },
        Wit::Button((id, label)) => W::Button { id, label },
        Wit::Table((headers, rows)) => W::Table { headers, rows },
        Wit::ScrollContainer((max_height, children)) => W::ScrollContainer {
            max_height,
            children,
        },
        Wit::Image((media_type, bytes)) => W::Image { media_type, bytes },
        Wit::Boxed((title, border, background, child)) => W::Boxed {
            title,
            border,
            background,
            child,
        },
        Wit::Row(children) => W::Row(children),
        Wit::Column(children) => W::Column(children),
        Wit::Spinner(frames) => W::Spinner { frames },
        Wit::Progress((label, fill)) => W::Progress { label, fill },
        Wit::Keyvalue(pairs) => W::KeyValue(pairs),
        Wit::Vendor(kind) => W::Vendor(kind),
    }
}

/// Which region, as the ABI names it (gh #149). One arm per case: the vocabulary
/// is closed, so a fifth region is a compile error in every world that renders.
fn to_wit_region(
    region: lca_protocol::UiRegion,
) -> lca_ext_abi::host::ui::lca::ext::types::UiRegion {
    use lca_ext_abi::host::ui::lca::ext::types::UiRegion as W;
    use lca_protocol::UiRegion as P;
    match region {
        P::StatusLine => W::StatusLine,
        P::Footer => W::Footer,
        P::Panel => W::Panel,
        P::Modal => W::Modal,
    }
}

/// Convert a `tool-card` interface's widget case into the protocol widget.
///
/// The `tool-card` export generates its own Rust enum over the shared WIT
/// `types.widget` variant, so it is a sibling of [`from_wit_widget`], not a
/// copy of a second styling vocabulary.
fn from_tool_card_widget(
    widget: lca_ext_abi::host::tool_renderer::exports::lca::ext::tool_card::Widget,
) -> lca_protocol::Widget {
    use lca_ext_abi::host::tool_renderer::exports::lca::ext::tool_card::Widget as Wit;
    use lca_protocol::Widget as W;
    match widget {
        Wit::Text((content, role)) => W::Text { content, role },
        Wit::StyledText((content, style)) => W::StyledText {
            content,
            style: lca_protocol::TextStyle {
                fg: style.fg,
                bg: style.bg,
                bold: style.bold,
                dim: style.dim,
                italic: style.italic,
                underline: style.underline,
            },
        },
        Wit::Markdown(source) => W::Markdown { source },
        Wit::Button((id, label)) => W::Button { id, label },
        Wit::Table((headers, rows)) => W::Table { headers, rows },
        Wit::ScrollContainer((max_height, children)) => W::ScrollContainer {
            max_height,
            children,
        },
        Wit::Image((media_type, bytes)) => W::Image { media_type, bytes },
        Wit::Boxed((title, border, background, child)) => W::Boxed {
            title,
            border,
            background,
            child,
        },
        Wit::Row(children) => W::Row(children),
        Wit::Column(children) => W::Column(children),
        Wit::Spinner(frames) => W::Spinner { frames },
        Wit::Progress((label, fill)) => W::Progress { label, fill },
        Wit::Keyvalue(pairs) => W::KeyValue(pairs),
        Wit::Vendor(kind) => W::Vendor(kind),
    }
}

/// Convert an `editor-component` interface's widget case into the protocol
/// widget (gh #407 §4.4), the same arena vocabulary as the regions.
fn from_editor_widget(
    widget: lca_ext_abi::host::editor_component::exports::lca::ext::editor::Widget,
) -> lca_protocol::Widget {
    use lca_ext_abi::host::editor_component::exports::lca::ext::editor::Widget as Wit;
    use lca_protocol::Widget as W;
    match widget {
        Wit::Text((content, role)) => W::Text { content, role },
        Wit::StyledText((content, style)) => W::StyledText {
            content,
            style: lca_protocol::TextStyle {
                fg: style.fg,
                bg: style.bg,
                bold: style.bold,
                dim: style.dim,
                italic: style.italic,
                underline: style.underline,
            },
        },
        Wit::Markdown(source) => W::Markdown { source },
        Wit::Button((id, label)) => W::Button { id, label },
        Wit::Table((headers, rows)) => W::Table { headers, rows },
        Wit::ScrollContainer((max_height, children)) => W::ScrollContainer {
            max_height,
            children,
        },
        Wit::Image((media_type, bytes)) => W::Image { media_type, bytes },
        Wit::Boxed((title, border, background, child)) => W::Boxed {
            title,
            border,
            background,
            child,
        },
        Wit::Row(children) => W::Row(children),
        Wit::Column(children) => W::Column(children),
        Wit::Spinner(frames) => W::Spinner { frames },
        Wit::Progress((label, fill)) => W::Progress { label, fill },
        Wit::Keyvalue(pairs) => W::KeyValue(pairs),
        Wit::Vendor(kind) => W::Vendor(kind),
    }
}

/// One composer-row ask (`editor-component` world, gh #407 §4.4). Loop-thread
/// dispatch, like the regions: a dialog here would wait for the loop that is
/// painting the frame, so `without_dialogs` refuses it.
pub(super) fn render_editor_work(
    inner: &Inner,
    composer: &lca_protocol::Composer,
) -> Result<Result<lca_protocol::WidgetTree, String>, CallError> {
    use lca_ext_abi::host::editor_component::exports::lca::ext::editor::Composer as WasmComposer;
    super::host_imports::without_dialogs(|| {
        let (mut store, instance) = inner.checkout_editor_component(CallKind::OutOfTurn)?;
        let wasm_composer = WasmComposer {
            text: composer.text.clone(),
            cursor_row: composer.cursor_row,
            cursor_col: composer.cursor_col,
            width: composer.width,
            max_rows: composer.max_rows,
            focused: composer.focused,
        };
        let answer = instance
            .lca_ext_editor()
            .call_render(&mut store, &wasm_composer)
            .map_err(|err| inner.classify(err, store.data().limits.refused()))?;
        inner.checkin_editor_component(store, instance);
        Ok(match answer {
            Ok(nodes) => Ok(lca_protocol::WidgetTree {
                nodes: nodes.into_iter().map(from_editor_widget).collect(),
            }),
            Err(reason) => Err(reason),
        })
    })
}

/// Record one composer-row override failure at most once per extension (gh
/// #407 §4.4): the journal carries the first reason while the interface keeps
/// drawing the app editor for that frame.
impl Inner {
    pub(super) fn note_editor_component_failure(&self, reason: &str) {
        if !self
            .editor_component_failed
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.cap.note_editor_component_denial(reason);
        }
    }
}

/// One tool card ask (`tool-renderer` world, gh #407 §4.4). Loop-thread
/// dispatch, like the regions: a dialog here would wait for the loop that is
/// painting the row, so `without_dialogs` refuses it.
pub(super) fn render_tool_card_work(
    inner: &Inner,
    card: &lca_protocol::ToolCard,
) -> Result<Result<lca_protocol::WidgetTree, String>, CallError> {
    use lca_ext_abi::host::tool_renderer::exports::lca::ext::tool_card::Card as WasmCard;
    super::host_imports::without_dialogs(|| {
        let (mut store, instance) = inner.checkout_tool_renderer(CallKind::OutOfTurn)?;
        let wasm_card = WasmCard {
            tool_name: card.tool_name.clone(),
            arguments: card.arguments.clone(),
            content: card.content.clone(),
            expanded: card.expanded,
            is_partial: card.is_partial,
        };
        let answer = instance
            .lca_ext_tool_card()
            .call_render(&mut store, &wasm_card)
            .map_err(|err| inner.classify(err, store.data().limits.refused()))?;
        inner.checkin_tool_renderer(store, instance);
        Ok(match answer {
            Ok(nodes) => Ok(lca_protocol::WidgetTree {
                nodes: nodes.into_iter().map(from_tool_card_widget).collect(),
            }),
            Err(reason) => Err(reason),
        })
    })
}

impl Inner {
    /// Record one tool-card renderer failure at most once per tool (gh #407
    /// §4.4): the journal carries the first reason, while the interface's own
    /// notice naming the tool is deduplicated per card paint.
    pub(super) fn note_tool_card_failure(&self, tool: &str, reason: &str) {
        let first = lock(&self.tool_card_failures).insert(tool.to_string());
        if first {
            self.cap.note_tool_card_denial(tool, reason);
        }
    }
}

pub(super) fn render_work(
    inner: &Inner,
    region: lca_protocol::UiRegion,
) -> Result<Option<lca_protocol::WidgetTree>, CallError> {
    // Loop-thread dispatch (gh #124): a question here would wait for the
    // loop to answer itself, so the import refuses while this wraps the
    // guest call (worker threads never wrap, so tools and hooks ask).
    super::host_imports::without_dialogs(|| {
        let (mut store, instance) = inner.checkout_ui(CallKind::OutOfTurn)?;
        let tree = instance
            .lca_ext_render()
            .call_render(&mut store, to_wit_region(region))
            .map_err(|err| inner.classify(err, store.data().limits.refused()))?;
        inner.checkin_ui(store, instance);
        Ok(tree.map(|nodes| lca_protocol::WidgetTree {
            nodes: nodes.into_iter().map(from_wit_widget).collect(),
        }))
    })
}

pub(super) fn event_work(
    inner: &Inner,
    region: lca_protocol::UiRegion,
    input: &lca_protocol::UiInput,
) -> Result<lca_protocol::UiEffect, CallError> {
    // Loop-thread dispatch, like `render_work` above (gh #124).
    super::host_imports::without_dialogs(|| {
        use lca_protocol::UiEffect;
        use ui_exports::interaction::Input as WasmInput;
        let (mut store, instance) = inner.checkout_ui(CallKind::OutOfTurn)?;
        let wasm_input = match input {
            lca_protocol::UiInput::Key { key } => WasmInput::Key(key.clone()),
            lca_protocol::UiInput::Submit { text } => WasmInput::Submit(text.clone()),
            lca_protocol::UiInput::Cancel => WasmInput::Cancel,
            lca_protocol::UiInput::ClickWidget { id } => WasmInput::ClickWidget(id.clone()),
            lca_protocol::UiInput::Click { col, row } => WasmInput::Click((*col, *row)),
            lca_protocol::UiInput::Scroll { delta } => WasmInput::Scroll(*delta),
        };
        let effect = instance
            .lca_ext_interaction()
            .call_handle(&mut store, to_wit_region(region), &wasm_input)
            .map_err(|err| inner.classify(err, store.data().limits.refused()))?;
        use ui_exports::interaction::Effect;
        inner.checkin_ui(store, instance);
        Ok(match effect {
            Effect::None => UiEffect::None,
            Effect::CloseModal => UiEffect::CloseModal,
            Effect::OpenModal => UiEffect::OpenModal,
            Effect::ShowNotice(text) => UiEffect::ShowNotice(text),
            Effect::InsertText(text) => UiEffect::InsertText(text),
            Effect::SubmitPrompt(text) => UiEffect::SubmitPrompt(text),
        })
    })
}
