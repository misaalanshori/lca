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

    /// Whether the arena is well-formed: at least one node (node0 is the root),
    /// every child index in range, and no cycle. The tool-renderer seam uses
    /// this as its "invalid row" rule (gh #407 §4.4): a guest that answers an
    /// empty list, a dangling index or a cycle takes the generic-card fallback
    /// rather than painting a truncated or looping tree.
    pub fn validate(&self) -> Result<(), String> {
        if self.nodes.is_empty() {
            return Err("the tree has no root row".to_string());
        }
        fn walk(nodes: &[Widget], index: usize, state: &mut [u8]) -> Result<(), String> {
            let Some(node) = nodes.get(index) else {
                return Err(format!("child index {index} is out of range"));
            };
            match state[index] {
                1 => return Err(format!("the arena has a cycle at node {index}")),
                2 => return Ok(()),
                _ => {}
            }
            state[index] = 1;
            match node {
                Widget::Row(children) | Widget::Column(children) => {
                    for child in children {
                        walk(nodes, *child as usize, state)?;
                    }
                }
                Widget::ScrollContainer { children, .. } => {
                    for child in children {
                        walk(nodes, *child as usize, state)?;
                    }
                }
                Widget::Boxed { child, .. } => walk(nodes, *child as usize, state)?,
                _ => {}
            }
            state[index] = 2;
            Ok(())
        }
        let mut state = vec![0u8; self.nodes.len()];
        for index in 0..self.nodes.len() {
            walk(&self.nodes, index, &mut state)?;
        }
        Ok(())
    }
}

/// One tool card's inputs (`tool-renderer` world, gh #407 §4.4): everything
/// the host passes a guest when it asks for that tool's card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCard {
    /// The tool's registered name.
    pub tool_name: String,
    /// The call's arguments as JSON text (possibly partial while streaming).
    pub arguments: String,
    /// The result content that exists so far, absent when none has arrived.
    pub content: Option<String>,
    /// The reader has this card open.
    pub expanded: bool,
    /// The result is still arriving (the call is running).
    pub is_partial: bool,
}

/// The composer snapshot an `editor-component` guest receives on each draw
/// (gh #407 §4.4): the host editor stays the owner of the draft, keys and the
/// caret; the guest only paints the body rows from this snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Composer {
    /// The draft exactly as the host editor holds it (paste chips remain
    /// their markers; the guest is a renderer, not a submit path).
    pub text: String,
    /// The caret's row inside the visible editor window, zero-based.
    pub cursor_row: u32,
    /// The caret's cell column from that row's start.
    pub cursor_col: u32,
    /// The inner width in cells the guest's rows are laid out at.
    pub width: u32,
    /// The visible row budget (the host's frame cap for this draw).
    pub max_rows: u32,
    /// Whether the composer owns the keyboard on this frame.
    pub focused: bool,
}

/// An override card's rows in both export states (gh #407 §4.4): what the
/// interface snapshots at `/export` so the HTML page carries what the reader
/// saw, keyed by call id. Rows are plain text (the page has no terminal).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCardViews {
    /// The collapsed card's rows.
    pub collapsed: Vec<String>,
    /// The expanded card's rows.
    pub expanded: Vec<String>,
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

/// The installed callbacks and the session generation (gh #407 §4.7).
///
/// `None` is "nobody is listening", which is a normal state rather than an
/// error. The generation is the **session's UI generation**: one counter the
/// interface bumps whenever what an extension's UI is *of* changes (a session
/// switch, a `/tree` branch jump, `/reload`, exit). A delivery stamped with an
/// older generation is a late result from the session the reader left, and it is
/// dropped here, before any callback runs - so a stale `close-modal` cannot
/// close the new session's modal and a stale `request-redraw` cannot wake the
/// loop for nothing.
#[derive(Default)]
struct UiHostCallbacks {
    redraw: Option<UiCallback>,
    close_modal: Option<UiCallback>,
    generation: u64,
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

    /// Whether an interface actually installed its redraw callback (the gh
    /// #407 §4.2/§4.4 `hasUI` fence): `false` in headless/print/JSON and
    /// before the loop exists, where no effect timer or ambient surface may be
    /// mounted.
    #[must_use]
    pub fn is_mounted(&self) -> bool {
        self.lock().redraw.is_some()
    }

    /// The current session UI generation (gh #407 §4.7).
    ///
    /// A caller that starts async UI work reads it once and keeps it - or,
    /// better, holds a [`UiLease`], which is this value already bound to the
    /// cell.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// A new session (or branch, or extension load set) is now the one the UI
    /// belongs to: bump the generation, which **revokes every lease** taken
    /// before this call. Returns the new generation.
    ///
    /// The interface calls this on every session switch, `/tree` branch jump,
    /// `/reload` and at exit. It is one increment: there is no list of leases to
    /// walk, because a lease *is* a generation value compared against this one -
    /// the same single-owner shape the interface's registry cell uses.
    pub fn begin_session(&self) -> u64 {
        let mut callbacks = self.lock();
        callbacks.generation = callbacks.generation.wrapping_add(1);
        callbacks.generation
    }

    /// A lease on the current session, for async UI work that must not outlive
    /// it. See [`UiLease`].
    #[must_use]
    pub fn lease(&self) -> UiLease {
        UiLease {
            host: self.clone(),
            generation: self.generation(),
        }
    }

    /// The guest asked for a frame, on behalf of the current session. No-op
    /// when no interface is mounted.
    pub fn request_redraw(&self) {
        let generation = self.generation();
        self.request_redraw_from(generation);
    }

    /// The guest asked to close the modal it opened, on behalf of the current
    /// session. No-op when no interface is mounted.
    pub fn close_modal(&self) {
        let generation = self.generation();
        self.close_modal_from(generation);
    }

    /// [`request_redraw`](Self::request_redraw) stamped with the session the
    /// ask **belongs to** (the generation the caller saw when its work began).
    ///
    /// `false` means the ask was dropped because the session moved on - a late
    /// result from generation N arriving in N+1 changes nothing.
    pub fn request_redraw_from(&self, generation: u64) -> bool {
        let callback = {
            let callbacks = self.lock();
            if callbacks.generation != generation {
                return false;
            }
            callbacks.redraw.clone()
        };
        if let Some(callback) = callback {
            callback();
        }
        true
    }

    /// [`close_modal`](Self::close_modal) stamped with the session it belongs
    /// to: `false` when the generation is stale and nothing was closed.
    pub fn close_modal_from(&self, generation: u64) -> bool {
        let callback = {
            let callbacks = self.lock();
            if callbacks.generation != generation {
                return false;
            }
            callbacks.close_modal.clone()
        };
        if let Some(callback) = callback {
            callback();
        }
        true
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, UiHostCallbacks> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// One async UI producer's **session lease** (gh #407 §4.7): a handle on the
/// [`SharedUiHost`] cell stamped with the session generation it was taken in.
///
/// A lease is the whole of the "refresh lease" contract, and it is deliberately
/// not a new registry: the cell is the one owner, the lease is a value compared
/// against the cell's counter, and revocation is the owner's single
/// [`SharedUiHost::begin_session`] bump - the same "one owner per controller"
/// shape as the extension registry cell and a mounted guest. Every lease taken
/// before a session switch, a `/reload` or exit goes dead at once, with no list
/// to keep in step.
///
/// What the holder does with a dead lease is the rest of the contract: a poll or
/// watcher checks [`is_live`](Self::is_live) at the top of every tick and
/// **returns**, dropping its timer or thread; a delivery through
/// [`redraw`](Self::redraw) or [`close_modal`](Self::close_modal) is a no-op.
/// That is how a revoked lease leaves zero zombie timers behind.
#[derive(Clone)]
pub struct UiLease {
    host: SharedUiHost,
    generation: u64,
}

impl std::fmt::Debug for UiLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiLease")
            .field("generation", &self.generation)
            .field("live", &self.is_live())
            .finish()
    }
}

impl UiLease {
    /// Whether the session this lease was taken in is still the current one.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.host.generation() == self.generation
    }

    /// The generation this lease was taken in.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Ask for a frame, if the lease is still live. `false` when it is not.
    pub fn redraw(&self) -> bool {
        self.host.request_redraw_from(self.generation)
    }

    /// Close the extension's modal, if the lease is still live. `false` when it
    /// is not - a modal the new session opened is never closed by a stale one.
    pub fn close_modal(&self) -> bool {
        self.host.close_modal_from(self.generation)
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

    // Verifies: gh #407 §4.7 - **a late UI result from the previous session
    // changes nothing.** A delivery stamped with the generation its work began in
    // is dropped once the interface has begun a new session: neither callback
    // runs, so a stale `close-modal` cannot close the new session's modal and a
    // stale `request-redraw` cannot wake the loop. The next generation's
    // delivery lands, so the drop is about the stamp and not about the slot.
    #[test]
    fn a_late_delivery_from_the_previous_generation_changes_nothing() {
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
        let previous = slot.generation();
        let current = slot.begin_session();
        assert_ne!(previous, current, "a new session bumps the generation");
        assert!(
            !slot.request_redraw_from(previous),
            "the stale redraw is refused"
        );
        assert!(
            !slot.close_modal_from(previous),
            "the stale close is refused"
        );
        assert_eq!(redraws.load(Ordering::SeqCst), 0, "nothing painted");
        assert_eq!(closes.load(Ordering::SeqCst), 0, "nothing closed");
        assert!(slot.request_redraw_from(current), "the current one lands");
        assert_eq!(redraws.load(Ordering::SeqCst), 1);
    }

    // Verifies: gh #407 §4.7 - **a revoked lease callback does nothing and the
    // timer is released.** A poller holds a lease and ticks in a loop, asking for
    // a frame each tick; a session switch revokes the lease, the tick's delivery
    // is refused, and the loop exits so no timer is left behind (asserted by the
    // thread joining and the redraw count staying put afterwards).
    #[test]
    #[cfg_attr(target_family = "wasm", ignore = "needs a thread")]
    fn a_revoked_lease_callback_does_nothing_and_releases_its_timer() {
        let slot = SharedUiHost::default();
        let redraws = Arc::new(AtomicUsize::new(0));
        let count = redraws.clone();
        slot.install_redraw(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        let lease = slot.lease();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let ticker = lease.clone();
        let poller = std::thread::spawn(move || {
            let mut ticks = 0usize;
            let _ = started_tx.send(());
            while ticker.is_live() {
                ticks += 1;
                if !ticker.redraw() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let _ = done_tx.send(ticks);
        });
        started_rx.recv().expect("the poller started");
        // Let it tick at least once, then move the session.
        while redraws.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let revoked_at = redraws.load(Ordering::SeqCst);
        let current = slot.begin_session();
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the poller stopped on its own: the timer is released");
        poller.join().expect("the poller joined");
        assert!(!lease.is_live(), "the lease is dead");
        assert_eq!(
            lease.generation() + 1,
            current,
            "one bump revokes it, no list walked"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(
            redraws.load(Ordering::SeqCst),
            revoked_at,
            "no tick after the revocation reached the interface"
        );
    }

    // Verifies: gh #407 §4.7 - one bump revokes **every** lease taken before it
    // (two holders from one session), and a lease taken after the bump is live -
    // the generation is the whole lease registry.
    #[test]
    fn a_session_switch_revokes_every_lease() {
        let slot = SharedUiHost::default();
        let first = slot.lease();
        let second = slot.lease();
        assert!(first.is_live() && second.is_live());
        slot.begin_session();
        assert!(!first.is_live(), "the first lease is revoked");
        assert!(!second.is_live(), "the second lease is revoked");
        assert!(
            slot.lease().is_live(),
            "a lease taken now belongs to the new session"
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
