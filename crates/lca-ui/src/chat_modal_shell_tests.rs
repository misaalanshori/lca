//! The shared modal shell (gh #407 §4.6), checked over the dialogs the tree
//! actually has.
//!
//! # Why a table, and why it is derived
//!
//! "Every dialog draws the same frame" is only true if it is checked over every
//! dialog, so this file holds one **sample per overlay kind** - how to open it,
//! and what its legend must say - and asserts the six parts on the frame it
//! paints. The list is not maintained by hand: [`SAMPLES`] must name every kind
//! in [`crate::overlays::OVERLAYS`] that paints a frame, so a new dialog is a red
//! row until it is sampled, and a sampled dialog that loses a part (or paints its
//! own chrome) is red too.
//!
//! `Search` and `Panel` are in `OVERLAYS` but are not dialogs - a readout over the
//! transcript and a composited side layer - and the row says so in place.

use crate::chat::Chat;
use crate::chat::tests_support::{chat, strip};
use crate::overlays::{ExtensionModal, OVERLAYS, OverlayKind};
use crate::render::{DialogShell, overlay_box_shell};
use crate::state::{
    BranchChoice, BugReview, CommandConfirm, DialogExchange, DialogModal, GrantPrompt,
    PermissionModal, SecretPrompt, SwitchPrompt,
};

/// One dialog the shell must be checked over.
struct Sample {
    kind: OverlayKind,
    /// How to open it on `chat`.
    open: fn(&mut Chat),
    /// The title the top rule must carry: every dialog says what it is.
    title: &'static str,
    /// What the frame's **caption** (top rule, right tail) must contain; `None`
    /// means the dialog has no state worth a pill.
    caption: Option<&'static str>,
    /// What the frame's **legend** (the row above the bottom rule) must contain.
    /// Every dialog names its keys: a modal that names none is a modal a reader
    /// has to guess at.
    legend: &'static str,
}

/// A dialog exchange whose waiter nobody reads.
fn exchange(dialog: lca_protocol::UiDialog) -> DialogExchange {
    let (respond, _response) = std::sync::mpsc::sync_channel(1);
    DialogExchange { dialog, respond }
}

fn host_dialog(chat: &mut Chat, dialog: lca_protocol::UiDialog, query: &str, matches: Vec<usize>) {
    let modal_editor = match &dialog {
        lca_protocol::UiDialog::Editor { prefill, .. } => {
            Some(crate::chat_modal_editor::ModalEditor::new(
                chat.keybindings.clone(),
                prefill.as_deref(),
            ))
        }
        _ => None,
    };
    let questionnaire = match &dialog {
        lca_protocol::UiDialog::Questionnaire { questions, .. } => {
            Some(crate::chat_questionnaire::Questionnaire::new(questions))
        }
        _ => None,
    };
    chat.world.overlays.set(DialogModal {
        exchange: exchange(dialog),
        query: query.to_string(),
        matches,
        selected: 0,
        input: "typed".to_string(),
        questionnaire,
        modal_editor,
    });
}

fn confirm(chat: &mut Chat) {
    host_dialog(
        chat,
        lca_protocol::UiDialog::Confirm {
            title: "Confirm".into(),
            message: "proceed?".into(),
        },
        "",
        Vec::new(),
    );
}

fn select(chat: &mut Chat) {
    host_dialog(
        chat,
        lca_protocol::UiDialog::Select {
            title: "Select".into(),
            options: vec!["alpha".into(), "beta".into()],
        },
        "al",
        vec![0],
    );
}

fn input(chat: &mut Chat) {
    host_dialog(
        chat,
        lca_protocol::UiDialog::Input {
            label: "Name".into(),
            placeholder: None,
        },
        "",
        Vec::new(),
    );
}

fn editor(chat: &mut Chat) {
    host_dialog(
        chat,
        lca_protocol::UiDialog::Editor {
            title: "Edit".into(),
            prefill: Some("line".into()),
        },
        "",
        Vec::new(),
    );
}

fn questionnaire(chat: &mut Chat) {
    host_dialog(
        chat,
        lca_protocol::UiDialog::Questionnaire {
            title: "Setup".into(),
            questions: vec![lca_protocol::UiQuestion {
                header: "Store".into(),
                prompt: "Which store?".into(),
                options: vec!["sqlite".into()],
                multiple: false,
            }],
        },
        "",
        Vec::new(),
    );
}

fn extension_modal(chat: &mut Chat) {
    chat.world.overlays.set(ExtensionModal);
}

fn permission(chat: &mut Chat) {
    chat.world.overlays.set(PermissionModal {
        action: "run `ls`".into(),
        public_site: false,
        respond: None,
        remaining_auto_approve: None,
        countdown_seen: None,
        ask_deadline: None,
    });
}

fn secret(chat: &mut Chat) {
    chat.world.overlays.set(SecretPrompt {
        provider: "openai".into(),
        label: "API key".into(),
        input: String::new(),
        masked: true,
    });
}

fn grant(chat: &mut Chat) {
    chat.world.overlays.set(GrantPrompt {
        provider: "example".into(),
        host: "api.example.test".into(),
        prompt: "add it as an ad hoc grant?".into(),
    });
}

fn login_waiting(chat: &mut Chat) {
    chat.world
        .overlays
        .set("waiting for the callback".to_string());
}

fn bug_review(chat: &mut Chat) {
    chat.world
        .overlays
        .set(BugReview::inspecting(crate::state::BugInspection {
            inspection: "session.jsonl  1.2 KiB".into(),
            destination: "/tmp/bundle".into(),
            resolve: std::sync::Arc::new(|_| "staged".to_string()),
        }));
}

fn branch_choice(chat: &mut Chat) {
    chat.world.overlays.set(BranchChoice {
        record_id: "r1".into(),
        turn: 2,
        restore_unavailable: None,
        selected: 0,
    });
}

fn command_confirm(chat: &mut Chat) {
    chat.world.overlays.set(CommandConfirm {
        prompt: "run `deploy`?".into(),
        rest: Vec::new(),
    });
}

fn switch_confirm(chat: &mut Chat) {
    chat.world.overlays.set(SwitchPrompt {
        provider: "codex".into(),
        prompt: "switch this session?".into(),
    });
}

fn theme(chat: &mut Chat) {
    chat.world.overlays.set(crate::chat_pickers::ThemePicker {
        selected: 0,
        original: "default".into(),
        preview_side: None,
    });
}

fn trust(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_pickers::TrustPicker { selected: 0 });
}

/// The plan's execute-choice (gh #409 slice 3).
fn plan_choice(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_plan_choice::PlanChoicePicker { selected: 0 });
}

fn thinking(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_pickers::ThinkingPicker {
            selected: 0,
            offered: vec!["off".into()],
        });
}

fn fork(chat: &mut Chat) {
    chat.world.overlays.set(crate::chat_pickers::ForkPicker {
        messages: vec!["hello".into()],
        selected: 0,
    });
}

fn scoped_models(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_pickers::ScopedModelsPicker {
            rows: Vec::new(),
            checked: Vec::new(),
            selected: 0,
            query: String::new(),
            matches: Vec::new(),
            dirty: false,
        });
}

fn grants(chat: &mut Chat) {
    chat.world.overlays.set(crate::chat_pickers::GrantPicker {
        entries: Vec::new(),
        selected: 0,
    });
}

fn settings(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_pickers::SettingsPicker {
            rows: Vec::new(),
            selected: crate::chat_pickers::RawIdx(0),
            prior_selection: None,
            editing: None,
            query: String::new(),
            remembered: std::collections::BTreeMap::new(),
        });
}

fn model(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_pickers::ModelPicker::new(Vec::new()));
}

fn resume(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::resume::ResumePicker::new(Vec::new()));
}

fn tree(chat: &mut Chat) {
    chat.world.overlays.set(crate::chat_tree::TreePicker::new(
        Vec::new(),
        crate::chat_pickers::TreeFilter::Default,
    ));
}

fn login_picker(chat: &mut Chat) {
    chat.world.overlays.set(crate::state::PickerPrompt {
        options: vec![crate::state::PickerOption {
            provider: "openai".into(),
            id: "api-key".into(),
            label: "API key".into(),
            hint: String::new(),
            auth_type: "API key".into(),
            credential: crate::state::CredentialStatus::NotConfigured,
        }],
        selected: 0,
    });
}

fn wizard(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_pickers::SteppedWizard::new(
            "model.temperature",
            vec![crate::chat_pickers::WizardStep {
                key: "model.temperature".into(),
                label: "Temperature".into(),
                value: "0.2".into(),
                values: vec!["0.2".into(), "1.0".into()],
            }],
        ));
}

fn install_consent(chat: &mut Chat) {
    chat.world.overlays.set(crate::chat_hub::InstallConsent {
        name: "example".into(),
        version: "1.0.0".into(),
        publisher: "Official (misaalanshori/lca)".into(),
        source_url: "https://example.test/example.wasm".into(),
        artifact_ref: "sha256:abcd".into(),
        capabilities: vec!["fs (workspace)".into()],
    });
}

fn extension_hub(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_hub::ExtensionHub::loading(Vec::new()));
}

fn mcp_manager(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_mcp::McpManager::ready(Vec::new(), Vec::new()));
}

fn extension_manager(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_extman::ExtensionManager::ready(
            crate::chat_extman::ManagedData {
                extensions: Vec::new(),
                strategy: None,
            },
        ));
}

fn config_manager(chat: &mut Chat) {
    chat.world
        .overlays
        .set(crate::chat_config::ConfigManager::ready(
            crate::chat_config::ConfigData::default(),
        ));
}

/// Every dialog, one sample each, in `OVERLAYS` order.
const SAMPLES: &[Sample] = &[
    Sample {
        kind: OverlayKind::Trust,
        open: trust,
        title: "trust",
        caption: None,
        legend: "enter apply",
    },
    Sample {
        kind: OverlayKind::PlanChoice,
        open: plan_choice,
        title: "plan mode",
        caption: None,
        legend: "enter choose",
    },
    Sample {
        kind: OverlayKind::Resume,
        open: resume,
        title: "resume",
        caption: None,
        legend: "move",
    },
    Sample {
        kind: OverlayKind::Tree,
        open: tree,
        title: "tree",
        caption: None,
        legend: "fold",
    },
    Sample {
        kind: OverlayKind::Grants,
        open: grants,
        title: "grants",
        caption: None,
        legend: "revoke",
    },
    Sample {
        kind: OverlayKind::Theme,
        open: theme,
        title: "theme",
        caption: None,
        legend: "preview",
    },
    Sample {
        kind: OverlayKind::Thinking,
        open: thinking,
        title: "thinking",
        caption: None,
        legend: "move",
    },
    Sample {
        kind: OverlayKind::Settings,
        open: settings,
        title: "settings",
        caption: None,
        legend: "change",
    },
    Sample {
        kind: OverlayKind::Model,
        open: model,
        title: "model",
        caption: None,
        legend: "select",
    },
    Sample {
        kind: OverlayKind::Fork,
        open: fork,
        title: "fork",
        caption: None,
        legend: "move",
    },
    Sample {
        kind: OverlayKind::ScopedModels,
        open: scoped_models,
        title: "scoped",
        caption: None,
        legend: "toggle",
    },
    Sample {
        kind: OverlayKind::LoginPicker,
        open: login_picker,
        title: "login",
        caption: None,
        legend: "choose",
    },
    Sample {
        kind: OverlayKind::Wizard,
        open: wizard,
        title: "settings",
        caption: None,
        legend: "choose",
    },
    Sample {
        kind: OverlayKind::InstallConsent,
        open: install_consent,
        title: "install",
        caption: None,
        legend: "install",
    },
    Sample {
        kind: OverlayKind::ExtensionHub,
        open: extension_hub,
        title: "extensions",
        caption: None,
        legend: "install",
    },
    Sample {
        kind: OverlayKind::McpManager,
        open: mcp_manager,
        title: "MCP",
        caption: None,
        legend: "enter open",
    },
    Sample {
        kind: OverlayKind::ExtensionManager,
        open: extension_manager,
        title: "extensions",
        caption: None,
        legend: "enter/space project · s session · esc close",
    },
    Sample {
        kind: OverlayKind::ConfigManager,
        open: config_manager,
        title: "config",
        caption: None,
        legend: "toggle",
    },
    Sample {
        kind: OverlayKind::Dialog,
        open: confirm,
        title: "Confirm",
        caption: None,
        legend: "yes",
    },
    // An extension's own modal draws inside the frame, so it has no legend of
    // its own: the extension owns the body and the frame owns the chrome.
    Sample {
        kind: OverlayKind::ExtensionModal,
        open: extension_modal,
        title: "extension",
        caption: None,
        legend: "",
    },
    Sample {
        kind: OverlayKind::LoginWaiting,
        open: login_waiting,
        title: "login",
        caption: None,
        legend: "waiting for the provider",
    },
    Sample {
        kind: OverlayKind::Grant,
        open: grant,
        title: "ad hoc grant",
        caption: None,
        legend: "allow",
    },
    Sample {
        kind: OverlayKind::BranchChoice,
        open: branch_choice,
        title: "restore code?",
        caption: Some("turn 2"),
        legend: "enter choose",
    },
    Sample {
        kind: OverlayKind::BugReview,
        open: bug_review,
        title: "bug bundle",
        caption: None,
        legend: "write the bundle",
    },
    Sample {
        kind: OverlayKind::CommandConfirm,
        open: command_confirm,
        title: "command",
        caption: None,
        legend: "yes",
    },
    Sample {
        kind: OverlayKind::SwitchConfirm,
        open: switch_confirm,
        title: "switch provider",
        caption: None,
        legend: "switch",
    },
    Sample {
        kind: OverlayKind::Secret,
        open: secret,
        title: "login",
        caption: None,
        legend: "stores it",
    },
    Sample {
        kind: OverlayKind::Permission,
        open: permission,
        title: "permission required",
        caption: None,
        legend: "once",
    },
];

/// The frame's rows for one painted viewport: `(top rule, body rows, bottom rule)`.
fn framed(chat: &mut Chat) -> (String, Vec<String>, String) {
    let rows = strip(&chat.viewport(120, 30, 0));
    let top = rows
        .iter()
        .position(|row| row.contains("╭─ "))
        .unwrap_or_else(|| panic!("no top rule: {rows:#?}"));
    // The body is the run of framed rows under the top rule; the row that ends it
    // is the bottom rule. A box is contiguous, and a dialog opened **over** another
    // (the wizard over `/settings`) or the composer below draws frames of its own -
    // a `rposition`, or a search for the next `╰`, would find one of those.
    let mut bottom = top + 1;
    while bottom < rows.len() {
        let row = rows[bottom].trim();
        if !(row.starts_with('│') && row.ends_with('│')) {
            break;
        }
        bottom += 1;
    }
    assert!(
        bottom < rows.len() && rows[bottom].trim().starts_with('╰'),
        "the body run ends at the bottom rule: {rows:#?}"
    );
    (
        rows[top].clone(),
        rows[top + 1..bottom].to_vec(),
        rows[bottom].clone(),
    )
}

/// The five host-dialog variants (gh #124) are one overlay *kind* and five
/// dialogs, so they are checked on their own: the kind table cannot hold five
/// samples without losing the "one per kind" rule.
const HOST_DIALOGS: &[Sample] = &[
    Sample {
        kind: OverlayKind::Dialog,
        open: confirm,
        title: "Confirm",
        caption: None,
        legend: "yes",
    },
    Sample {
        kind: OverlayKind::Dialog,
        open: select,
        title: "Select",
        caption: Some("1/1"),
        legend: "type to filter",
    },
    Sample {
        kind: OverlayKind::Dialog,
        open: input,
        title: "Name",
        caption: None,
        legend: "submits",
    },
    Sample {
        kind: OverlayKind::Dialog,
        open: editor,
        title: "Edit",
        caption: None,
        legend: "Ctrl+S submits",
    },
    Sample {
        kind: OverlayKind::Dialog,
        open: questionnaire,
        title: "Setup",
        caption: Some("answered"),
        legend: "select",
    },
];

// Verifies: gh #407 §4.6 - **every dialog draws the same six parts**: a top rule,
// a title with a caption in its right tail (when the dialog has a state), the
// filter row where it filters, a body slot, an action compass, and a bottom rule
// that closes the box on all four sides. Driven over [`SAMPLES`], so a dialog
// that paints its own chrome or loses a part fails here rather than in a pane.
fn check(sample: &Sample) {
    {
        let mut chat = chat();
        (sample.open)(&mut chat);
        assert!(
            crate::overlays::raises(&chat, sample.kind),
            "{:?} opened",
            sample.kind
        );
        let (top, body, bottom) = framed(&mut chat);
        // The box is centred, so every assertion reads its **segment** of the row.
        assert!(
            top.trim().starts_with("╭─ "),
            "{:?}: the top rule opens the box: {top:?}",
            sample.kind
        );
        assert!(
            top.contains(sample.title),
            "{:?}: and names what the dialog is (`{}`): {top:?}",
            sample.kind,
            sample.title
        );
        if let Some(caption) = sample.caption {
            assert!(
                top.contains(caption),
                "{:?}: the caption `{caption}` rides the top rule: {top:?}",
                sample.kind
            );
        }
        let bottom = bottom.trim();
        assert!(
            bottom.starts_with('╰') && bottom.ends_with('╯'),
            "{:?}: the bottom rule closes the box: {bottom:?}",
            sample.kind
        );
        // An extension-drawn modal whose `render` hook is absent has an empty
        // body slot: the extension owns the slot, and the frame still paints.
        assert!(
            !body.is_empty() || sample.legend.is_empty(),
            "{:?}: the body paints between the rules",
            sample.kind
        );
        for row in &body {
            let row = row.trim();
            assert!(
                row.starts_with('│') && row.ends_with('│'),
                "{:?}: every row is closed on both sides: {row:?}",
                sample.kind
            );
        }
        // The legend names this dialog's keys. Its **placement** (the last row
        // inside the frame) is the painter's own row - a dialog that paints over
        // another (the wizard over `/settings`) would make a per-dialog
        // last-row assertion read the box underneath instead.
        if !sample.legend.is_empty() {
            let frame = crate::chat::tests_support::flattened(
                &std::iter::once(top.clone())
                    .chain(body.iter().cloned())
                    .chain(std::iter::once(bottom.to_string()))
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    ),
            );
            assert!(
                frame.contains(sample.legend),
                "{:?}: the legend names its keys (`{}`): {frame}",
                sample.kind,
                sample.legend
            );
        }
    }
}

// Verifies: gh #407 §4.6 - every dialog the tree has draws that frame: the kind
// table, and then the host dialog's five variants (one overlay kind, five
// dialogs).
#[test]
fn every_dialog_draws_the_same_frame() {
    for sample in SAMPLES.iter().chain(HOST_DIALOGS) {
        check(sample);
    }
}

// Verifies: gh #407 §4.6 - the sample list is **derived**: it must name every
// kind in `OVERLAYS` that paints a frame, once each. A new dialog added to the
// table without a sample is red here, so "every dialog shares the shell" cannot
// quietly become "every dialog we remembered shares the shell". `Search` and
// `Panel` are the two documented non-dialogs (a transcript readout and a
// composited side layer), and they paint through other paths on purpose.
#[test]
fn the_shell_list_covers_every_dialog_the_tree_has() {
    let mut expected: Vec<OverlayKind> = OVERLAYS
        .iter()
        .copied()
        .filter(|kind| !matches!(kind, OverlayKind::Search | OverlayKind::Panel))
        .collect();
    expected.sort();
    let mut sampled: Vec<OverlayKind> = SAMPLES.iter().map(|sample| sample.kind).collect();
    let before = sampled.len();
    sampled.sort();
    sampled.dedup();
    assert_eq!(before, sampled.len(), "one sample per kind, no duplicates");
    assert_eq!(
        sampled, expected,
        "every frame-painting overlay has a shell sample (Search and Panel are not dialogs)"
    );
}

// Verifies: gh #407 §4.6 - the shell is **one painter**, so a dialog cannot paint
// a body row without side rules: the painter draws them, and a body handed in
// pre-framed would be double-ruled. This pins the seam the picker path was
// missing (it handed over bare text, so its rows painted with no sides at all).
#[test]
fn the_painter_draws_the_side_rules_for_a_bare_body() {
    let mut base = vec![" ".repeat(60); 20];
    overlay_box_shell(
        &mut base,
        60,
        20,
        DialogShell {
            title: "bare",
            legend: Some("esc closes"),
            ..DialogShell::default()
        },
        &["item one".to_string(), "item two".to_string()],
        &crate::theme::Theme::plain(),
        None,
    );
    let rows = strip(&base).join("\n");
    assert!(
        rows.contains("item one") && rows.contains("item two"),
        "the body paints without the caller drawing rules: {rows}"
    );
    for line in rows.lines().filter(|line| line.contains("item")) {
        assert!(
            line.trim_start().starts_with('│') && line.trim_end().ends_with('│'),
            "closed on both sides: {line:?}"
        );
    }
    let inner: Vec<&str> = rows
        .lines()
        .filter(|line| line.trim().starts_with('│'))
        .collect();
    let last = inner
        .last()
        .map(|line| line.trim())
        .expect("a framed body row");
    assert!(
        last.starts_with("│ esc closes") && last.ends_with('│'),
        "the legend is the **last** row inside the frame, not a body row: {last:?}"
    );
}

fn public_site_modal(
    chat: &mut Chat,
    public_site: bool,
    respond: Option<std::sync::mpsc::SyncSender<lca_permissions::Decision>>,
) {
    chat.world.overlays.set(PermissionModal {
        action: "connect to docs.rs".into(),
        public_site,
        respond,
        remaining_auto_approve: Some(std::time::Duration::from_secs(30)),
        countdown_seen: None,
        ask_deadline: None,
    });
}

// Verifies: gh #777 - the two extra lines appear only for a public-site
// question, and the key line at the bottom stays as it was.
#[test]
fn the_two_lines_appear_only_for_a_public_site() {
    let mut chat = chat();
    public_site_modal(&mut chat, true, None);
    let text = strip(&chat.viewport(120, 30, 0)).join("\n");
    assert!(
        text.contains("p  all public sites, in this project"),
        "project line: {text}"
    );
    assert!(
        text.contains("e  all public sites, everywhere"),
        "everywhere line: {text}"
    );
    assert!(
        text.contains("(undo in /grants; your local network still asks)"),
        "underscore line: {text}"
    );
    assert!(
        text.contains("o once") && text.contains("a always exactly this"),
        "the legend is unchanged: {text}"
    );

    let mut ordinary = super::tests_support::chat();
    public_site_modal(&mut ordinary, false, None);
    let text = strip(&ordinary.viewport(120, 30, 0)).join("\n");
    assert!(
        !text.contains("all public sites"),
        "an ordinary question has no public-sites lines: {text}"
    );
}

// Verifies: gh #777 - p/e answer a public-site question with the two scopes
// and print the transcript line; on any other question they are unknown keys
// (the modal stays and only the countdown stops).
#[test]
fn p_and_e_answer_and_other_questions_ignore_them() {
    for (key, scope, transcript) in [
        (
            "p",
            lca_permissions::PublicSitesScope::Project,
            "Public sites no longer ask in this project. Undo in /grants.",
        ),
        (
            "e",
            lca_permissions::PublicSitesScope::Everywhere,
            "Public sites no longer ask everywhere. Undo in /grants.",
        ),
    ] {
        let mut chat = chat();
        let (respond, response) = std::sync::mpsc::sync_channel(1);
        public_site_modal(&mut chat, true, Some(respond));
        chat.handle_key(key);
        assert_eq!(
            response.try_recv().ok(),
            Some(lca_permissions::Decision::PublicSites(scope)),
            "{key} answers the scope"
        );
        assert!(!chat.world.overlays.has::<PermissionModal>());
        assert_eq!(chat.last_notice().as_deref(), Some(transcript));
    }

    for key in ["p", "e"] {
        let mut ordinary = super::tests_support::chat();
        let (respond, response) = std::sync::mpsc::sync_channel(1);
        public_site_modal(&mut ordinary, false, Some(respond));
        ordinary.handle_key(key);
        assert!(
            response.try_recv().is_err(),
            "{key} does not answer an ordinary question"
        );
        let modal = ordinary
            .world
            .overlays
            .get::<PermissionModal>()
            .expect("the question stays open");
        assert!(!modal.public_site);
        assert!(
            modal.remaining_auto_approve.is_none(),
            "{key} stops the countdown"
        );
    }
}
