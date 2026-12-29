//! The `ui` world in both delivery modes: regions, effects, and a scripted dialog verdict (FR-UI-2/6, gh #124).
//!
//! Gh #552 split `tests/conformance_diff.rs` (it was 1,180 lines, 20 under gate
//! 11's ceiling) at the world groups it already had, following the pattern its
//! two earlier siblings established (`args.rs`, `serve_http.rs`). The dual-mode
//! harness - `Fixture`, `both_modes`, `both_modes_keeping_wasm` - stays in the
//! barrel and is reached through `super`: it is what every row calls, and a copy
//! per file would recompile the ~6 s WASM fixture once more per row
//! (`tests/regressions/449`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};

use lca_ext_abi::ExtensionDispatch;
use lca_ext_host::{ExtHost, ExtensionLimits, HostEnvironment};
use lca_protocol::ToolCall;

use super::{FIXTURE, Fixture, MANIFEST};
// Verifies: the Phase 6 conformance cases - both modes return the same
// tree for every region (NFR-25 over ADR-0003's arena), the hostile
// span crosses byte for byte so the host is the one that must defang
// it (FR-UI-2), and interaction effects agree (FR-UI-6's vocabulary).
#[tokio::test]
async fn ui_regions_and_effects_agree_across_modes() {
    let fixture = Fixture::new("diff-ui");
    let (wasm, native, _engine) = fixture.both_modes();

    assert_eq!(wasm.ui_regions(), native.ui_regions());
    assert_eq!(wasm.ui_regions().len(), 4, "all four regions granted");

    for region in ["status-line", "footer", "panel", "modal"] {
        let wasm_tree = wasm.render(region).expect("wasm render");
        let native_tree = native.render(region).expect("native render");
        assert_eq!(wasm_tree, native_tree, "tree divergence in {region}");
        let tree = wasm_tree.expect("a scripted tree");
        assert!(!tree.is_empty(), "{region} has content");
        if region == "status-line" {
            assert_eq!(tree.nodes.len(), 1, "a single span needs no arena");
        }
    }
    // The hostile fixture crossed intact, escape byte and all: the
    // HOST must defang it on the way out (lca-tui's sanitizer test is
    // the other half of FR-UI-2).
    let footer = wasm.render("footer").expect("footer").expect("tree");
    let hostile = footer
        .nodes
        .iter()
        .find_map(|node| match node {
            lca_protocol::Widget::Text { content, .. } if content.contains("NOT A PROMPT") => {
                Some(content.clone())
            }
            _ => None,
        })
        .expect("the hostile span crossed the boundary");
    assert!(
        hostile.contains('\u{1b}'),
        "the real escape byte survived the ABI: {hostile:?}"
    );

    // The freeze gate's coverage claim: every widget case crosses the
    // boundary in both modes (the footer is the vocabulary page).
    use lca_protocol::Widget as W;
    let footer_nodes = &footer.nodes;
    assert!(
        footer_nodes.iter().any(|w| matches!(w, W::Column(_))),
        "column"
    );
    assert!(footer_nodes.iter().any(|w| matches!(w, W::Row(_))), "row");
    assert!(
        footer_nodes.iter().any(|w| matches!(w, W::Spinner { .. })),
        "spinner"
    );
    assert!(
        footer_nodes.iter().any(|w| matches!(w, W::Progress { .. })),
        "progress"
    );
    assert!(
        footer_nodes.iter().any(|w| matches!(w, W::Image { .. })),
        "image"
    );
    assert!(
        footer_nodes.iter().any(|w| matches!(w, W::Vendor(_))),
        "the reserved vendor case"
    );
    let modal = wasm.render("modal").expect("modal").expect("tree");
    assert!(
        modal.nodes.iter().any(|w| matches!(w, W::Boxed { .. })),
        "boxed"
    );
    // The 0.6 vocabulary (gh #172): every new widget case crosses the
    // boundary in both modes, same as the old ones above.
    assert!(
        footer_nodes
            .iter()
            .any(|w| matches!(w, W::StyledText { .. })),
        "styled-text"
    );
    assert!(
        footer_nodes.iter().any(|w| matches!(w, W::Markdown { .. })),
        "markdown"
    );
    assert!(
        footer_nodes.iter().any(|w| matches!(w, W::Button { .. })),
        "button"
    );
    assert!(
        footer_nodes.iter().any(|w| matches!(w, W::Table { .. })),
        "table"
    );
    assert!(
        footer_nodes
            .iter()
            .any(|w| matches!(w, W::ScrollContainer { .. })),
        "scroll-container"
    );
    let panel = wasm.render("panel").expect("panel").expect("tree");
    assert!(
        panel.nodes.iter().any(|w| matches!(w, W::KeyValue(_))),
        "keyvalue"
    );

    // Events: the modal branch answers, other regions do nothing.
    assert_eq!(
        wasm.on_ui_event("modal", &lca_protocol::UiInput::Key { key: "q".into() })
            .expect("event"),
        native
            .on_ui_event("modal", &lca_protocol::UiInput::Key { key: "q".into() })
            .expect("event")
    );
    assert_eq!(
        wasm.on_ui_event("modal", &lca_protocol::UiInput::Key { key: "q".into() })
            .expect("event"),
        lca_protocol::UiEffect::CloseModal
    );
    assert_eq!(
        wasm.on_ui_event(
            "modal",
            &lca_protocol::UiInput::Submit { text: "hi".into() }
        )
        .expect("event"),
        lca_protocol::UiEffect::ShowNotice("heard: hi".to_string())
    );
    assert_eq!(
        wasm.on_ui_event("panel", &lca_protocol::UiInput::Cancel)
            .expect("event"),
        lca_protocol::UiEffect::None,
        "only the modal region answers"
    );
    // The 0.6 mouse inputs (gh #172): a button click names its widget
    // in both modes, and the relative forms cross intact.
    assert_eq!(
        wasm.on_ui_event(
            "modal",
            &lca_protocol::UiInput::ClickWidget { id: "ok".into() }
        )
        .expect("event"),
        native
            .on_ui_event(
                "modal",
                &lca_protocol::UiInput::ClickWidget { id: "ok".into() }
            )
            .expect("event")
    );
    assert_eq!(
        wasm.on_ui_event(
            "modal",
            &lca_protocol::UiInput::ClickWidget { id: "ok".into() }
        )
        .expect("event"),
        lca_protocol::UiEffect::ShowNotice("clicked: ok".to_string())
    );
    assert_eq!(
        wasm.on_ui_event("modal", &lca_protocol::UiInput::Click { col: 3, row: 1 })
            .expect("event"),
        native
            .on_ui_event("modal", &lca_protocol::UiInput::Click { col: 3, row: 1 })
            .expect("event")
    );
    assert_eq!(
        wasm.on_ui_event("modal", &lca_protocol::UiInput::Scroll { delta: -1 })
            .expect("event"),
        lca_protocol::UiEffect::None
    );
}

// Verifies: gh #407 §4.4 - the `tool-renderer` world agrees in both delivery
// modes: the same card ask produces the same rows in WASM and native, the
// expanded/partial inputs are passed through, and a refusal/invalid row is the
// guest's own inner error in both modes.
#[test]
fn the_tool_card_rows_agree_across_modes() {
    let fixture = Fixture::new("diff-tool-card");
    let (wasm, native, _engine) = fixture.both_modes();
    assert_eq!(wasm.tool_card_tools(), native.tool_card_tools());
    assert_eq!(wasm.tool_card_tools(), vec!["conformance".to_string()]);
    let card = |args: &str, expanded: bool, is_partial: bool| lca_protocol::ToolCard {
        tool_name: "conformance".to_string(),
        arguments: args.to_string(),
        content: Some("probe result".to_string()),
        expanded,
        is_partial,
    };
    for (args, expanded, partial) in [
        (r#"{"mode":"ok"}"#, false, false),
        (r#"{"mode":"ok"}"#, true, false),
        (r#"{"mode":"ok"}"#, false, true),
    ] {
        let ask = card(args, expanded, partial);
        let wasm_answer = wasm.render_tool_card(&ask).expect("wasm call");
        let native_answer = native.render_tool_card(&ask).expect("native call");
        assert_eq!(wasm_answer, native_answer, "card rows diverge for {ask:?}");
        let tree = wasm_answer.expect("the scripted card renders");
        tree.validate().expect("the scripted tree is a valid arena");
    }
    let refused = card(r#"{"card":"refuse"}"#, false, false);
    let wasm_refusal = wasm.render_tool_card(&refused).expect("wasm call");
    let native_refusal = native.render_tool_card(&refused).expect("native call");
    assert_eq!(wasm_refusal, native_refusal);
    assert!(wasm_refusal.is_err(), "the refusal is the inner error");
    let invalid = card(r#"{"card":"bad-tree"}"#, false, false);
    let wasm_invalid = wasm.render_tool_card(&invalid).expect("wasm call");
    let native_invalid = native.render_tool_card(&invalid).expect("native call");
    assert_eq!(wasm_invalid, native_invalid);
    let wasm_invalid = wasm_invalid.expect_err("the invalid row is refused");
    assert!(
        wasm_invalid.contains("invalid row"),
        "the refusal names the arena defect: {wasm_invalid}"
    );
}

// Verifies: gh #124 - a conformance tool asking `ui.confirm` hears the
// same verdict in both modes: the WASM twin crosses the real host
// import, the native twin answers through its injected prompter, and
// the Fixture scripts both sides alike.
#[test]
fn the_dialog_verdict_agrees_across_modes() {
    use lca_permissions::{DialogPrompt, SharedDialogs};

    struct Scripted(bool);
    impl DialogPrompt for Scripted {
        fn confirm(&mut self, _title: &str, _message: &str) -> bool {
            self.0
        }
        fn select(&mut self, _title: &str, _options: &[String]) -> Option<String> {
            None
        }
        fn input(&mut self, _label: &str, _placeholder: Option<&str>) -> Option<String> {
            None
        }
        fn notify(&mut self, _message: &str, _level: &str) {}
    }

    fn asking(handle: &Arc<dyn ExtensionDispatch>) -> String {
        // Tools run off the loop thread (gh #124), so no guard is set
        // here - exactly like the turn worker calling in.
        let call = ToolCall {
            call_id: "dialog-1".to_string(),
            name: "conformance".to_string(),
            arguments: "{\"mode\":\"ask-confirm\"}".to_string(),
            parent_call_id: None,
        };
        let handle = handle.clone();
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(handle.execute_tool(&call))
        })
        .join()
        .expect("tool thread")
        .expect("tool ran")
        .content
    }

    fn ask(wasm: &Arc<dyn ExtensionDispatch>, native: &Arc<dyn ExtensionDispatch>, verdict: &str) {
        let wasm_text = asking(wasm);
        let native_text = asking(native);
        assert_eq!(wasm_text, native_text, "the verdict agrees");
        assert!(
            wasm_text.contains(verdict),
            "the scripted verdict crossed: {wasm_text}"
        );
    }

    // gh #449: one load, not one per verdict. `SharedDialogs` is a live
    // slot the store holds by handle (`build_store` clones the Arc), and
    // the host reads `current()` per call - so installing the second
    // scripted prompter on the *same* guest exercises exactly what a
    // second load did, against the same component. The previous shape
    // paid `Component::new` twice (~6 s each in a test build) to prove
    // something the slot iteration already proves.
    let fixture = Fixture::new("dialog");
    let dialogs = SharedDialogs::default();
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        Arc::new(HostEnvironment {
            roots: fixture.roots.clone(),
            prompt: fixture.prompt.clone(),
            dialogs: dialogs.clone(),
            grant_store: fixture.store.clone(),
            project: fixture.root.join("project"),
            proposals: None,
            // (kept alphabetical like the constructor)
        }),
    );
    let wasm: Arc<dyn ExtensionDispatch> =
        Arc::new(host.load(FIXTURE, MANIFEST).expect("load wasm mode"));
    let engine = fixture.capabilities();
    let native: Arc<dyn ExtensionDispatch> =
        Arc::new(conformance::NativeConformance::new(engine).with_dialogs(dialogs.clone()));
    for verdict in [false, true] {
        dialogs.set(Arc::new(Mutex::new(Scripted(verdict))));
        ask(&wasm, &native, &format!("confirm: {verdict}"));
    }
}

// Verifies: gh #407 - a tabbed questionnaire asked from a tool hears the same
// answers in both delivery modes. The WASM twin crosses the real
// `ui-dialogs.questionnaire` import (two records and a list in, a list back
// out); the native twin goes through the same `SharedDialogs` slot. Both are
// handed the same scripted prompter, so a divergence can only be the mapping -
// which is what this row exists for, exactly as the `confirm` verdict row is
// (gh #449: one load, then swap the slot, rather than paying `Component::new`
// per case).
#[test]
fn the_questionnaire_answers_agree_across_modes() {
    use lca_permissions::{Answer, DialogPrompt, Question, SharedDialogs};

    struct ScriptedQuestionnaire;
    impl DialogPrompt for ScriptedQuestionnaire {
        fn confirm(&mut self, _title: &str, _message: &str) -> bool {
            false
        }
        fn select(&mut self, _title: &str, _options: &[String]) -> Option<String> {
            None
        }
        fn input(&mut self, _label: &str, _placeholder: Option<&str>) -> Option<String> {
            None
        }
        fn notify(&mut self, _message: &str, _level: &str) {}
        fn questionnaire(&mut self, title: &str, questions: &[Question]) -> Option<Vec<Answer>> {
            // What crossed: the title, both questions, the multi flag, and the
            // options, in the asker's order.
            assert_eq!(title, "conformance");
            assert_eq!(questions.len(), 2, "two questions crossed: {questions:?}");
            assert_eq!(questions[0].header, "Scope");
            assert_eq!(questions[0].options, vec!["one", "two"]);
            assert!(!questions[0].multiple);
            assert!(questions[1].multiple, "the flag crossed");
            Some(vec![
                Answer {
                    header: "Scope".to_string(),
                    picks: vec![lca_permissions::AnswerPick {
                        text: "two".to_string(),
                        custom: false,
                    }],
                },
                // Gh #634: pieces, so a comma inside one is data, not a separator.
                Answer {
                    header: "Extras".to_string(),
                    picks: vec![
                        lca_permissions::AnswerPick {
                            text: "a".to_string(),
                            custom: false,
                        },
                        lca_permissions::AnswerPick {
                            text: "b, on Fridays".to_string(),
                            custom: true,
                        },
                    ],
                },
            ])
        }
    }

    fn asking(handle: &Arc<dyn ExtensionDispatch>) -> String {
        let call = ToolCall {
            call_id: "questionnaire-1".to_string(),
            name: "conformance".to_string(),
            arguments: "{\"mode\":\"ask-questionnaire\"}".to_string(),
            parent_call_id: None,
        };
        let handle = handle.clone();
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(handle.execute_tool(&call))
        })
        .join()
        .expect("tool thread")
        .expect("tool ran")
        .content
    }

    let fixture = Fixture::new("questionnaire");
    let dialogs = SharedDialogs::default();
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        Arc::new(HostEnvironment {
            roots: fixture.roots.clone(),
            prompt: fixture.prompt.clone(),
            dialogs: dialogs.clone(),
            grant_store: fixture.store.clone(),
            project: fixture.root.join("project"),
            proposals: None,
        }),
    );
    let wasm: Arc<dyn ExtensionDispatch> =
        Arc::new(host.load(FIXTURE, MANIFEST).expect("load wasm mode"));
    let native: Arc<dyn ExtensionDispatch> = Arc::new(
        conformance::NativeConformance::new(fixture.capabilities()).with_dialogs(dialogs.clone()),
    );
    dialogs.set(Arc::new(Mutex::new(ScriptedQuestionnaire)));

    let wasm_text = asking(&wasm);
    let native_text = asking(&native);
    assert_eq!(wasm_text, native_text, "the answers agree across modes");
    assert_eq!(
        wasm_text, "questionnaire: Scope=two; Extras=a, b, on Fridays (wrote)",
        "the answers crossed, each piece marked with its own provenance (gh #634)"
    );

    // And a dismissal is `Ok(None)`, not an error: an extension's ask that the
    // user abandons reports as declined, the same shape headless gets.
    struct Declines;
    impl DialogPrompt for Declines {
        fn confirm(&mut self, _title: &str, _message: &str) -> bool {
            false
        }
        fn select(&mut self, _title: &str, _options: &[String]) -> Option<String> {
            None
        }
        fn input(&mut self, _label: &str, _placeholder: Option<&str>) -> Option<String> {
            None
        }
        fn notify(&mut self, _message: &str, _level: &str) {}
    }
    dialogs.set(Arc::new(Mutex::new(Declines)));
    assert_eq!(asking(&wasm), "questionnaire: dismissed");
    assert_eq!(asking(&native), "questionnaire: dismissed");
}

// Verifies: gh #407 §4.4 - `request-redraw` and `close-modal` are **linked and
// delivered**, which they were not before: the `ui` interface was declared in
// `wit/` but never registered in the linker, so a guest that called it could
// not load at all. Ten calls in one event reach the interface ten times; the
// coalescing that makes them one frame belongs to the interface's latch (its
// own row), because the host slot carries no frame.
#[tokio::test]
async fn the_ambient_redraw_import_reaches_the_interface() {
    use lca_ext_host::{ExtHost, ExtensionLimits};
    use lca_protocol::UiInput;
    use lca_protocol::ui::SharedUiHost;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let fixture = Fixture::new("diff-ui-redraw");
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
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        fixture.env(),
    )
    .with_ui_host(slot);
    let wasm = host.load(FIXTURE, MANIFEST).expect("load wasm mode");

    wasm.on_ui_event(
        "panel",
        &UiInput::Key {
            key: "request-redraw".into(),
        },
    )
    .expect("the import is linked and callable");
    assert_eq!(redraws.load(Ordering::SeqCst), 10, "every call arrives");
    wasm.on_ui_event(
        "panel",
        &UiInput::Key {
            key: "close-modal".into(),
        },
    )
    .expect("close-modal is linked too");
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}

// Verifies: gh #407 §4.4's headless fence - with no interface mounted the slot
// is empty and both imports are no-ops. The host still answers normally, which
// is what a headless/print/JSON run needs; it just has no frame to ask for.
#[tokio::test]
async fn a_headless_host_answers_the_ambient_imports_as_no_ops() {
    use lca_ext_host::{ExtHost, ExtensionLimits};
    use lca_protocol::UiInput;

    let fixture = Fixture::new("diff-ui-redraw-headless");
    let mut host = ExtHost::new(
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: std::time::Duration::ZERO,
            on_crash: lca_ext_host::OnCrash::Disable,
            exclusive: false,
        },
        fixture.env(),
    );
    let wasm = host.load(FIXTURE, MANIFEST).expect("load wasm mode");
    for key in ["request-redraw", "close-modal"] {
        let effect = wasm
            .on_ui_event("panel", &UiInput::Key { key: key.into() })
            .expect("a no-op, not a refusal");
        assert_eq!(effect, lca_protocol::UiEffect::None);
    }
}

// Verifies: gh #407 §4.4 - the `editor-component` world agrees across
// delivery modes: the same composer record draws the same rows, and a refusal
// or invalid row is the same inner verdict in both. The native twin and the
// WASM guest share `editor_component_script`, so a divergence is the host's.
#[tokio::test]
async fn editor_component_rows_agree_across_modes() {
    let fixture = Fixture::new("diff-editor");
    let (wasm, native, _engine) = fixture.both_modes();
    assert!(wasm.has_editor_component());
    assert!(native.has_editor_component());
    let composer = lca_protocol::Composer {
        text: "hello editor".to_string(),
        cursor_row: 0,
        cursor_col: 5,
        width: 40,
        max_rows: 5,
        focused: true,
    };
    let wasm_tree = wasm
        .render_editor(&composer)
        .expect("wasm transport ok")
        .expect("tree");
    let native_tree = native
        .render_editor(&composer)
        .expect("native transport ok")
        .expect("tree");
    assert_eq!(wasm_tree, native_tree, "composer rows diverge across modes");
    let rendered = format!("{:?}", wasm_tree.nodes);
    assert!(
        rendered.contains("override composer [focused]"),
        "{rendered}"
    );
    assert!(rendered.contains("draft: hello editor"), "{rendered}");

    for (probe, expected) in [
        ("editor-refuse", "refused this composer"),
        ("editor-bad-tree", "invalid row"),
    ] {
        let ask = lca_protocol::Composer {
            text: probe.to_string(),
            ..composer.clone()
        };
        let wasm_answer = wasm.render_editor(&ask).expect("inner refusal");
        let native_answer = native.render_editor(&ask).expect("inner refusal");
        let wasm_reason = wasm_answer.expect_err("both refuse the probe");
        let native_reason = native_answer.expect_err("both refuse the probe");
        assert_eq!(wasm_reason, native_reason, "probe {probe}");
        assert!(wasm_reason.contains(expected), "{probe}: {wasm_reason}");
    }
}

// Verifies: gh #408 - the autocomplete-trigger world agrees in both delivery
// modes: the same declared prefixes, the same structured rows, and the same
// guest-refusal / over-cap verdicts for the special tokens.
#[test]
fn the_autocomplete_trigger_rows_agree_across_modes() {
    let fixture = Fixture::new("diff-autocomplete-trigger");
    let (wasm, native, _engine) = fixture.both_modes();
    assert_eq!(
        wasm.autocomplete_triggers().expect("wasm prefixes"),
        native.autocomplete_triggers().expect("native prefixes")
    );
    assert_eq!(
        wasm.autocomplete_triggers().expect("prefixes"),
        vec!["#".to_string(), "issue:".to_string()]
    );
    for (prefix, token) in [("#", ""), ("#", "1"), ("issue:", "open")] {
        assert_eq!(
            wasm.autocomplete_query(prefix, token)
                .expect("wasm transport"),
            native
                .autocomplete_query(prefix, token)
                .expect("native transport"),
            "rows diverge for ({prefix}, {token})"
        );
    }
    let wasm_fail = wasm.autocomplete_query("#", "fail").expect("transport");
    let native_fail = native.autocomplete_query("#", "fail").expect("transport");
    assert_eq!(wasm_fail, native_fail, "the guest refusal agrees");
    assert!(wasm_fail.is_err(), "fail is a refusal in both modes");
    let wasm_cap = wasm.autocomplete_query("#", "oversize").expect("transport");
    let native_cap = native
        .autocomplete_query("#", "oversize")
        .expect("transport");
    assert_eq!(wasm_cap, native_cap, "the over-cap verdict agrees");
    assert!(wasm_cap.is_err(), "oversize is refused in both modes");
}
