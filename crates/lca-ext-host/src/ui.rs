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
            .map_err(|err| inner.classify(err))?;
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
            .map_err(|err| inner.classify(err))?;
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
