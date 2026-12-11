//! The widget tree and interaction types the `ui` world crosses with
//! (ADR-0003: the extension returns a tree, the host lays it out and
//! draws it; spans carry data, never control codes - FR-UI-2).

use serde::{Deserialize, Serialize};

/// How one span paints (gh #172, `text-style` across the ABI): a
/// foreground and a background that travel independently, plus
/// decorations. Each color is a semantic role (`accent`, ...) OR a
/// `#RRGGBB` hex literal; the host parses hex into RGB bytes and
/// resolves roles through the theme. Absent means the surrounding
/// default for that channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TextStyle {
    /// Foreground role or hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<String>,
    /// Background role or hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    /// Bold.
    #[serde(default)]
    pub bold: bool,
    /// Dim.
    #[serde(default)]
    pub dim: bool,
    /// Italic.
    #[serde(default)]
    pub italic: bool,
    /// Underline.
    #[serde(default)]
    pub underline: bool,
}

/// One node of a rendered region's tree. Children on `boxed`, `row`,
/// and `column` are indices into the same node list, with node0 as the
/// root: WIT records cannot be recursive, so trees travel as an arena
/// (documented at the `render` interface).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Widget {
    /// Content plus its semantic role (`default`, `muted`, `warning`,
    /// `error`, `accent`, ...): intent, not color, so it degrades to
    /// plain text without color (FR-UI-5).
    Text {
        /// The text (host-sanitized: no control codes reach a terminal,
        /// FR-UI-2).
        content: String,
        /// Semantic color role.
        role: String,
    },
    /// An image: media type plus bytes (ADR-0003's pre-freeze
    /// addition for provider image output).
    Image {
        /// The media type (`image/png`, ...).
        media_type: String,
        /// The encoded bytes.
        bytes: Vec<u8>,
    },
    /// Content with independent foreground/background channels and
    /// decorations (gh #172): the dual-channel upgrade of `Text`.
    StyledText {
        /// The text (host-sanitized like `Text`).
        content: String,
        /// How it paints.
        style: TextStyle,
    },
    /// Markdown source, rendered through the host's own markdown
    /// engine.
    Markdown {
        /// The source.
        source: String,
    },
    /// A clickable button: the `id` a `ClickWidget` input names back,
    /// and the label the host draws.
    Button {
        /// The widget id.
        id: String,
        /// The label.
        label: String,
    },
    /// Headers plus body rows; the host aligns every column.
    Table {
        /// The header row.
        headers: Vec<String>,
        /// The body rows.
        rows: Vec<Vec<String>>,
    },
    /// A virtual viewport over child indices: the host clips to
    /// `max_height` rows and paints a scrollbar thumb.
    ScrollContainer {
        /// The viewport height in rows.
        max_height: u32,
        /// Child node indices.
        children: Vec<u32>,
    },
    /// A bordered box with an optional title around one child index.
    /// The 0.6 shape adds the border's role and the background tint
    /// (both role-or-hex like `TextStyle`); absent means the theme's
    /// box default for that channel.
    Boxed {
        /// The title, when present.
        title: Option<String>,
        /// The border's role or hex.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        border: Option<String>,
        /// The background tint role or hex.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background: Option<String>,
        /// Child node index.
        child: u32,
    },
    /// Children side by side, as node indices.
    Row(Vec<u32>),
    /// Children stacked, as node indices.
    Column(Vec<u32>),
    /// A busy indicator: the extension hands over its frames and the
    /// host animates them (ADR-0003: animation is the renderer's).
    Spinner {
        /// The frames, e.g. `⠋⠙⠹`.
        frames: String,
    },
    /// A label with a0..1 fill fraction.
    Progress {
        /// The label.
        label: String,
        /// Fill fraction.
        fill: f32,
    },
    /// Label/value pairs (the key-value list).
    KeyValue(Vec<(String, String)>),
    /// Reserved so the vocabulary's next kind lands without a canonical
    /// ABI break (ADR-0003; never constructed by1.0 hosts).
    Vendor(String),
}

/// Which region a widget tree belongs to (gh #149, ADR-0054). The four names are
/// the manifest's `capabilities.ui.regions` strings and the ABI's `ui-region`
/// case names, so one vocabulary is spelled in one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UiRegion {
    /// The line above the prompt.
    StatusLine,
    /// The line below the prompt.
    Footer,
    /// The side panel.
    Panel,
    /// A modal owned by the extension.
    Modal,
}

impl UiRegion {
    /// Every region, in the order the capability catalog lists them.
    pub const ALL: [UiRegion; 4] = [
        UiRegion::StatusLine,
        UiRegion::Footer,
        UiRegion::Panel,
        UiRegion::Modal,
    ];

    /// The wire spelling: the manifest's region string, the ABI case name, and
    /// what a log line or a capability denial names.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StatusLine => "status-line",
            Self::Footer => "footer",
            Self::Panel => "panel",
            Self::Modal => "modal",
        }
    }

    /// Parse the wire spelling. `None` is the only answer for anything else, and
    /// the callers that must refuse (the manifest parser, the ABI crossing) say
    /// so with the value in the message.
    pub fn parse(value: &str) -> Option<UiRegion> {
        Self::ALL
            .into_iter()
            .find(|region| region.as_str() == value)
    }
}

/// A region's rendered tree: the arena, node0 the root.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct WidgetTree {
    /// The nodes, arena-style.
    pub nodes: Vec<Widget>,
}

impl WidgetTree {
    /// An empty tree (nothing to show).
    pub fn empty() -> WidgetTree {
        WidgetTree::default()
    }

    /// Whether there is anything to draw.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

/// One user interaction delivered to a registered extension (the
/// `interaction` world's input variant).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum UiInput {
    /// A key the user pressed while the region was focused.
    Key {
        /// The key's logical name or text.
        key: String,
    },
    /// The user submitted what they typed in a modal.
    Submit {
        /// The submitted text.
        text: String,
    },
    /// The user dismissed the modal.
    Cancel,
    /// The user clicked a declared `button` widget's id (gh #172).
    ClickWidget {
        /// The widget id.
        id: String,
    },
    /// The user clicked inside the region at a relative cell (gh
    /// #172): columns and rows from the region's top-left.
    Click {
        /// Relative column.
        col: u32,
        /// Relative row.
        row: u32,
    },
    /// The user turned the wheel over the region (gh #172): +1 down,
    /// -1 up.
    Scroll {
        /// The wheel delta.
        delta: i32,
    },
}

/// One host-rendered question (gh #124, the `ui-dialogs` import): the
/// kind plus what the user saw, so headless and tests can answer
/// without a terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum UiDialog {
    /// Yes/No buttons; `false` is no or dismissed.
    Confirm {
        /// The title.
        title: String,
        /// The question.
        message: String,
    },
    /// A picker over options; `None` is dismissed.
    Select {
        /// The title.
        title: String,
        /// The options.
        options: Vec<String>,
    },
    /// One line of text; `None` is dismissed.
    Input {
        /// The label.
        label: String,
        /// The placeholder, when any.
        placeholder: Option<String>,
    },
    /// Several lines of text with optional prefill; `None` is a dismissal
    /// (gh #407 §4.8).
    Editor {
        /// The title.
        title: String,
        /// The text to start from, when any.
        prefill: Option<String>,
    },
    /// A transient notice (no answer; headless drops it).
    Notify {
        /// The text.
        message: String,
        /// `info`, `warning`, or `error`.
        level: String,
    },
    /// A tabbed questionnaire (gh #407): every question answered in one
    /// modal, one submit. `None` is a dismissal.
    Questionnaire {
        /// The modal's title.
        title: String,
        /// The questions, in the asker's order.
        questions: Vec<UiQuestion>,
    },
}

/// One question in a [`UiDialog::Questionnaire`] (gh #407).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiQuestion {
    /// The answer's key, and the tab's label.
    pub header: String,
    /// The question as the user reads it.
    pub prompt: String,
    /// The choices, in the asker's order. Empty means free text only.
    pub options: Vec<String>,
    /// Whether several answers may be picked.
    pub multiple: bool,
}

/// One piece of a [`UiAnswer`]: an option as the host offered it, or what the
/// user typed (gh #634).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPick {
    /// The option's text exactly as the question offered it, or the typed text.
    pub text: String,
    /// Whether this piece came from the inline editor rather than a listed
    /// option.
    pub custom: bool,
}

/// One answer in a [`DialogAnswer::Questionnaire`] (gh #407).
///
/// Gh #634: a multi-pick used to cross as one string joined with ", ", which
/// every consumer then split again - and no split can tell a typed answer
/// containing a comma from two picks. The list is the declared shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiAnswer {
    /// The question's header.
    pub header: String,
    /// One element for a single-choice answer; the toggled pieces, in the
    /// order the user gave them, for a multiple one.
    pub picks: Vec<UiPick>,
}

impl UiDialog {
    /// The answer this question gets when nobody is there to give one: the
    /// headless contract (gh #124), and every frontend's teardown value.
    ///
    /// A confirm refuses, a select picks nothing, an input/editor is empty, a
    /// notification is acknowledged, a questionnaire is dismissed. Three
    /// frontends used to spell this table themselves - the interface's
    /// teardown, the CLI's dialog bridge, and now the RPC bridge - so one of
    /// them could disagree and only a question nobody asked would notice. The
    /// question owns its own denial, so they cannot.
    ///
    /// This is also why escaping a modal and a host that never asked answer the
    /// same thing: they are the same fact to the asker, and the asker is what
    /// the vocabulary serves.
    #[must_use]
    pub fn denied(&self) -> DialogAnswer {
        match self {
            UiDialog::Confirm { .. } => DialogAnswer::Confirm(false),
            UiDialog::Select { .. } => DialogAnswer::Select(None),
            UiDialog::Input { .. } => DialogAnswer::Input(None),
            UiDialog::Editor { .. } => DialogAnswer::Editor(None),
            UiDialog::Notify { .. } => DialogAnswer::Notify,
            UiDialog::Questionnaire { .. } => DialogAnswer::Questionnaire(None),
        }
    }

    /// The wire name of this question's intent (`select`, `confirm`, `input`,
    /// `notify`, `questionnaire`).
    ///
    /// This is the `method` an `extension_ui_request` carries, and the name a
    /// refusal quotes back, so it is spelled once, next to the variants it
    /// names, rather than in each frontend's match.
    #[must_use]
    pub fn method(&self) -> &'static str {
        match self {
            UiDialog::Confirm { .. } => "confirm",
            UiDialog::Select { .. } => "select",
            UiDialog::Input { .. } => "input",
            UiDialog::Editor { .. } => "editor",
            UiDialog::Notify { .. } => "notify",
            UiDialog::Questionnaire { .. } => "questionnaire",
        }
    }
}

/// What a host dialog answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum DialogAnswer {
    /// The confirm verdict.
    Confirm(bool),
    /// The picked option, if any.
    Select(Option<String>),
    /// The entered line, if any.
    Input(Option<String>),
    /// The edited text, if any (a multi-line answer).
    Editor(Option<String>),
    /// A notification asks for nothing.
    Notify,
    /// The questionnaire's answers, in the asker's order; `None` is a
    /// dismissal.
    Questionnaire(Option<Vec<UiAnswer>>),
}

/// What an interaction asks the host to do (the effect variant).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum UiEffect {
    /// Nothing.
    None,
    /// Close this extension's modal.
    CloseModal,
    /// Ask for the modal region (the host honors it only right after a
    /// real user event: FR-UI-6).
    OpenModal,
    /// Show text in the notice area.
    ShowNotice(String),
    /// Insert into the input editor.
    InsertText(String),
    /// Submit a prompt.
    SubmitPrompt(String),
}

/// One callback the interface installs for the extension host (gh #407
/// §4.4's ambient regions).
///
/// `Arc`, not `Box`, so the slot is `Clone` and every clone reaches the one
/// callback; `Send + Sync` because a guest call runs on a blocking thread.
pub type UiCallback = std::sync::Arc<dyn Fn() + Send + Sync>;

/// The `lca:host/ui` callbacks, shared between the interface and the
/// extension host for the session's lifetime (gh #407 §4.4).
///
/// This is the ambient half of the `ui` capability: `render(region)` is a
/// **pull** the host makes per frame, so a guest whose async work lands
/// between frames calls `request-redraw()` to ask for the next one. The
/// interface installs the callbacks when its loop starts; with none
/// installed every call is a no-op, which is the headless/print/JSON
/// answer (there is no frame to request) and the state during startup
/// before the loop exists.
///
/// The slot carries **no state**, only delivery: coalescing belongs to the
/// interface's frame scheduler, so ten requests inside one tick become one
/// frame rather than ten.
#[derive(Clone, Default)]
pub struct SharedUiHost {
    inner: std::sync::Arc<std::sync::Mutex<UiHostCallbacks>>,
}

/// The installed callbacks. `None` is "nobody is listening", which is a
/// normal state rather than an error.
#[derive(Default)]
struct UiHostCallbacks {
    redraw: Option<UiCallback>,
    close_modal: Option<UiCallback>,
}

impl std::fmt::Debug for SharedUiHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f.debug_struct("SharedUiHost")
            .field("redraw", &inner.redraw.is_some())
            .field("close_modal", &inner.close_modal.is_some())
            .finish()
    }
}

impl SharedUiHost {
    /// Install the interface's redraw ask. A second install replaces the
    /// first, which is what a resumed interface does after a handoff.
    pub fn install_redraw(&self, callback: UiCallback) {
        self.lock().redraw = Some(callback);
    }

    /// Install the interface's close-modal ask.
    pub fn install_close_modal(&self, callback: UiCallback) {
        self.lock().close_modal = Some(callback);
    }

    /// The guest asked for a frame. No-op when no interface is mounted.
    pub fn request_redraw(&self) {
        let callback = self
            .lock()
            .redraw
            .clone()
            .unwrap_or_else(|| std::sync::Arc::new(|| {}));
        callback();
    }

    /// The guest asked to close the modal it opened. No-op when no
    /// interface is mounted.
    pub fn close_modal(&self) {
        let callback = self
            .lock()
            .close_modal
            .clone()
            .unwrap_or_else(|| std::sync::Arc::new(|| {}));
        callback();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, UiHostCallbacks> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod ui_host_tests {
    use super::SharedUiHost;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Verifies: gh #407 §4.4 - the slot delivers each installed callback to
    // its own import, and the two do not cross. A host that wired `close_modal`
    // to the redraw callback would look fine until a guest closed its modal and
    // the loop painted instead.
    #[test]
    fn the_slot_delivers_both_callbacks_to_their_own_import() {
        let slot = SharedUiHost::default();
        let redraws = Arc::new(AtomicUsize::new(0));
        let closes = Arc::new(AtomicUsize::new(0));
        let count = redraws.clone();
        slot.install_redraw(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        let count = closes.clone();
        slot.install_close_modal(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));

        slot.request_redraw();
        slot.request_redraw();
        slot.close_modal();
        assert_eq!(redraws.load(Ordering::SeqCst), 2, "redraw reaches redraw");
        assert_eq!(closes.load(Ordering::SeqCst), 1, "close reaches close");
    }

    // Verifies: gh #407 §4.4's headless fence - an empty slot answers both
    // imports without panicking. There is no frame to ask for, and that is a
    // normal state rather than an error.
    #[test]
    fn an_empty_slot_answers_both_imports() {
        let slot = SharedUiHost::default();
        slot.request_redraw();
        slot.close_modal();
        assert!(
            !format!("{slot:?}").contains("redraw: true"),
            "nothing is installed, and the debug view says so"
        );
    }

    // Verifies: a re-install replaces the previous callback (a resumed
    // interface does this after a handoff) rather than fanning out to both, and
    // the debug view reflects the installed state.
    #[test]
    fn a_reinstall_replaces_the_callback() {
        let slot = SharedUiHost::default();
        let first = Arc::new(AtomicUsize::new(0));
        let second = Arc::new(AtomicUsize::new(0));
        let count = first.clone();
        slot.install_redraw(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        let count = second.clone();
        slot.install_redraw(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        slot.request_redraw();
        assert_eq!(first.load(Ordering::SeqCst), 0, "the old one is gone");
        assert_eq!(second.load(Ordering::SeqCst), 1, "the new one answers");
        assert!(format!("{slot:?}").contains("redraw: true"));
    }
}
