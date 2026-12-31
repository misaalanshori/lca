//! The side panel's visibility predicate (gh #373 gap 6), split from
//! `chat_overlays.rs` at the workspace's 1,200-line file ceiling.
//!
//! One predicate answers for the paint and for the keyboard, which is the whole
//! safety property: a panel hidden by its own breakpoint that still consumed
//! keystrokes would make the app feel possessed. Both the key gate and the
//! painter therefore ask this module, never `world.panel_open` directly.

use super::chat::Chat;
use super::chat_overlays::{modal_title_line, sensitive_read_name};
use super::ext_widgets::widget_render;
use super::render::side_panel;
use crate::overlays::ExtensionModal;
use crate::render::{DialogShell, overlay_box, overlay_box_shell};
use crate::state::GrantPrompt;
use crate::state::{BranchChoice, BugReview, BugStep, CommandConfirm, SwitchPrompt};
use crate::state::{DialogModal, PermissionModal, SecretPrompt};

/// The permission question's action compass: the four answers, always in this
/// order, because a question that can *run* something must not hide its keys.
const PERMISSION_LEGEND: &str =
    "o once · a always exactly this · t trust this folder · d deny · esc deny";

impl Chat {
    /// One host modal in the shared shell (gh #407 §4.6): the caller names only
    /// the parts that differ, so a dialog cannot draw its own chrome.
    fn shell_box(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
        shell: DialogShell<'_>,
        body: &[String],
    ) {
        overlay_box_shell(viewport, width, height, shell, body, &self.theme, None);
    }

    /// Whether the extension panel is actually on screen this frame (gh #373 gap 6).
    ///
    /// One predicate for the paint and for the key gate, for the same reason the
    /// `has_overlay` guard is one: two answers to one question is how a hidden panel
    /// goes on swallowing keystrokes.
    pub fn panel_shown(&self, width: u16, height: u16) -> bool {
        self.world.panel_open
            && self
                .panel_visible
                .as_ref()
                .is_none_or(|visible| visible(width, height))
    }

    /// Whether the panel is shown, against the size the last frame painted at.
    ///
    /// Input dispatch has no size parameter, and a key must not be judged against a
    /// different size than the frame the reader is looking at. Before the first frame
    /// there is no frame to disagree with, so the predicate is answered at 0x0 - which
    /// a breakpoint predicate reports as hidden, the safe default.
    pub(crate) fn panel_shown_now(&self) -> bool {
        let (width, height) = self
            .last_frame_size
            .get()
            .unwrap_or((self.world.size.0, self.world.size.1));
        self.panel_shown(width, height)
    }

    /// Paint the extension side panel and record its hit geometry (gh #374).
    pub(super) fn paint_extension_panel(&self, viewport: &mut [String], width: u16, height: u16) {
        let _ = height;
        if !self.panel_shown(width, height) {
            return;
        }
        let mut panel: Vec<String> = Vec::new();
        let mut hits = Vec::new();
        if let Some(render) = &self.world.options.render_regions {
            for (_name, tree) in render("panel") {
                let (mut tree_lines, mut tree_hits) = widget_render(
                    &tree.nodes,
                    &crate::ext_widgets::widget_ctx(
                        &self.theme,
                        "panel",
                        width as usize,
                        &self.world.ext_scroll,
                    ),
                );
                let base = panel.len();
                for hit in tree_hits.iter_mut() {
                    hit.line += base;
                }
                panel.append(&mut tree_lines);
                hits.extend(tree_hits);
            }
        }
        if panel.is_empty() {
            panel.push("(nothing registered for the panel)".to_string());
        }
        let panel_w = crate::render::panel_width(width) as u16;
        self.pointer_frame.borrow_mut().ext_panel = Some(crate::pointer_frame::PanelHitBox {
            origin_col: width.saturating_sub(panel_w),
            width: panel_w,
            rows: panel.len() as u16,
            hits,
        });
        side_panel(viewport, width, &panel, &self.theme);
    }

    /// Paint the drawer tab over the margin (gh #207): `◀` opens, `▶`
    /// closes - the visible face of the Alt+X binding. One cell only,
    /// accent on hover, so an idle frame stays quiet.
    pub(super) fn paint_drawer_tab(&self, viewport: &mut [String], width: u16, height: u16) {
        let Some((col, row)) = self.drawer_rect(width, height) else {
            return;
        };
        let Some(line) = viewport.get_mut(row as usize) else {
            return;
        };
        let glyph = if self.panel_shown(width, height) {
            "▶"
        } else {
            "◀"
        };
        let role = if self.drawer_hover {
            crate::theme::Role::Accent
        } else {
            crate::theme::Role::Border
        };
        // gh #238: the glyph splices at the seam, so the row behind
        // cannot tint it and its accent cannot leak right.
        *line =
            crate::render::splice_segment(line, col as usize, 1, &(self.theme.role(role))(glyph));
    }
}

impl Chat {
    /// The raised layers, bottom first (gh #373 gap 5).
    ///
    /// **Derived, not stored.** The fifteen pickers, the modal surfaces, the panel and
    /// the search readout are the state; this is the *order over* that state, computed
    /// from it on every ask. That is deliberate: a stored stack would need a push at
    /// every one of the ~40 open paths and a pop at every close, and one missed pop is
    /// a stranded layer - the bug this cycle exists to remove, reintroduced as a
    /// maintenance hazard. Deriving makes drift unrepresentable, and costs about twenty
    /// `Option` tests per call.
    ///
    /// The order is the composite order, and it is the order the **key** path already
    /// used, which is the fix: `handle_modal_key` runs before `handle_picker_key`, so a
    /// moment above a picker was already in charge of keys while `compose_pickers`
    /// refused to paint it. One order, asked by every consumer, ends that.
    ///
    /// Rungs, bottom first:
    ///
    /// 1. `Search` — dock chrome, under everything.
    /// 2. `Panel` — the side panel (composited, never a keyboard owner).
    /// 3. `Wizard` — a stepped settings modal, drawn above the list it came from.
    /// 4. `Picker` — a searchable list.
    /// 5. `Modal` — a question: permission, login step, host dialog, extension modal.
    pub(crate) fn layers(&self) -> crate::layer_stack::LayerStack {
        // Gh #636: **derived from the one ordered table**, not from four
        // independent predicates. Raising each present kind in table order means
        // the coarse rungs cannot contradict the fine order - a modal is always
        // above every picker because every modal kind sits above every picker kind
        // in `OVERLAYS`, not because this function happened to test it second.
        let mut stack = crate::layer_stack::LayerStack::new();
        for kind in crate::overlays::OVERLAYS {
            if crate::overlays::raises(self, *kind) {
                stack.raise(kind.layer());
            }
        }
        stack
    }

    /// The layer the user is looking at and what takes the next key (gh #373 gap 5).
    ///
    /// `None` means **the editor has the keyboard** - the one fact that used to be
    /// expressed as three predicates all being false.
    ///
    /// Public because an embedder driving `Chat` from its own event loop needs exactly
    /// this to decide what a key means, and there is no other honest answer: the
    /// surface fields are `pub(crate)` and every predicate is derived from here.
    pub fn top_layer(&self) -> Option<crate::layer_stack::Layer> {
        self.layers().top()
    }

    /// Whether something is raised above the picker (gh #373 gap 5).
    ///
    /// The paint gate's question, and distinct from [`Self::top_layer`]: a picker can be
    /// raised and covered, in which case it is not painted and not in charge.
    pub(crate) fn picker_covered(&self) -> bool {
        self.layers().is_covered(crate::layer_stack::Layer::Picker)
    }
}

impl Chat {
    /// The permission question (FR-UI-4, FR-UI-18, gh #215, gh #636 §3).
    ///
    /// Its own method because it paints **first**: the countdown's visibility
    /// rule and the keys' first branch both say "this is the surface on screen",
    /// and a body in the middle of the chain would hide that argument among
    /// eight other `else if`s.
    fn compose_permission(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
        modal: &crate::state::PermissionModal,
    ) {
        let mut body = vec![
            "Allow this action?".to_string(),
            String::new(),
            format!("  {}", modal.action),
            String::new(),
        ];
        // Gh #392: the question shows the same pre-execution diff or match
        // failure the running card carries, so a user decides with the change
        // in front of them.
        if let Some(preview) = self.transcript.latest_tool_preview() {
            let inner = width.saturating_sub(8).max(20) as usize;
            if let Some(error) = preview.error {
                for line in
                    lca_tui::engine::text::wrap_text_with_ansi(&(self.theme.error)(&error), inner)
                {
                    body.push(line);
                }
            } else if let Some(diff) = preview.diff {
                body.extend(crate::transcript::render_preview_rows(
                    &diff,
                    inner,
                    &self.theme,
                    &self.keybindings,
                    self.transcript.tools_expanded(),
                ));
            }
            body.push(String::new());
        }
        // Gh #777: only a question about an extension's public website offers
        // the open-ended answers; the key line at the bottom stays as it is.
        if modal.public_site {
            body.push("  p  all public sites, in this project".to_string());
            body.push("  e  all public sites, everywhere".to_string());
            body.push("     (undo in /grants; your local network still asks)".to_string());
        }
        // Gh #215: a sensitive read names its security boundary — allowing it
        // exposes the file's contents to the active model provider.
        if let Some(name) = sensitive_read_name(&modal.action) {
            body.push(format!(
                "  ⚠️ Sensitive file read requested ({name}) — allowing this exposes its contents to the active model provider."
            ));
            body.push(String::new());
        }
        // Gh #636 §3 + gh #407 §4.6: the countdown is the frame's **caption** -
        // a status pill on the top rule - and the answers are its **legend**. Both
        // used to be body rows, so a reader had to scan the body for the number
        // they were being counted down against; now they sit where every modal
        // puts a state and a compass.
        //
        // Gh #407 §4.4: a question can carry **two** deadlines, and both are
        // numbers that change what the reader is looking at - so both are pills.
        // The auto-approve one is first because it is the one that *answers*; the
        // asker's is second because when it fires the box vanishes and a tool
        // reports a timeout, which is a close nobody could explain otherwise
        // (gh #634 withdraws the modal there). A question with no asker deadline
        // shows the one pill it always showed.
        let caption = {
            let seconds = |d: std::time::Duration| d.as_millis().div_ceil(1000);
            let mut pills = Vec::with_capacity(2);
            if let Some(remaining) = modal.remaining_auto_approve {
                pills.push(format!("auto-approves in {}s", seconds(remaining)));
            }
            if let Some(deadline) = modal.ask_deadline {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                pills.push(format!("the call gives up in {}s", seconds(left)));
            }
            (!pills.is_empty()).then(|| pills.join(" \u{b7} "))
        };
        self.shell_box(
            viewport,
            width,
            height,
            DialogShell {
                title: "permission required",
                caption: caption.as_deref(),
                legend: Some(PERMISSION_LEGEND),
                ..DialogShell::default()
            },
            &body,
        );
    }

    pub(super) fn compose_modals(&self, viewport: &mut [String], width: u16, height: u16) {
        // Gh #636 §3: the permission question is painted **first**, because it is
        // the only surface that can run something and because the key router now
        // reaches it first too. It used to paint last, so a prompt arriving
        // under a `/login` step or a `/bug` review was invisible while its
        // countdown ran - and an invisible question that approves itself is the
        // failure FR-UI-18 exists to prevent. Everything else resumes after.
        if let Some(modal) = self.world.overlays.get::<PermissionModal>() {
            self.compose_permission(viewport, width, height, modal);
        } else if let Some(modal) = self.world.overlays.get::<DialogModal>() {
            self.compose_host_dialog(viewport, width, height, modal);
        } else if let Some(label) = self.world.overlays.get::<String>() {
            // R4: a cancellable waiting state, so a slow OAuth callback is
            // visible and interruptible instead of freezing the app.
            // Gh #398 gap 1: when the step shows a sign-in URL, the body
            // carries the copy hint and (where OSC 8 reaches the terminal) the
            // short clickable label, so an SSH reader never has to mouse-select
            // a wrapped URL.
            let body = self.login_body(label);
            self.shell_box(
                viewport,
                width,
                height,
                DialogShell {
                    title: "login",
                    legend: Some("waiting for the provider · esc cancels"),
                    ..DialogShell::default()
                },
                &body,
            );
        } else if let Some(grant) = self.world.overlays.get::<GrantPrompt>() {
            let current = vec![
                grant.prompt.clone(),
                String::new(),
                format!("  connect to {}", grant.host),
            ];
            // Gh #398 gap 2: the consent is a *step of the flow*, not a separate
            // screen - it names the host the flow just collected, so the trail
            // above it is what makes the host checkable against what the user
            // typed.
            let body = self.with_trail(current);
            self.shell_box(
                viewport,
                width,
                height,
                DialogShell {
                    title: &format!("ad hoc grant: {}", grant.provider),
                    legend: Some("y allow · n deny · esc deny"),
                    ..DialogShell::default()
                },
                &body,
            );
        } else if let Some(review) = self.world.overlays.get::<BugReview>() {
            // Gh #411: one flow, five screens. The input steps use the same
            // single-line field + caret as the login fields; the mode screen
            // offers the summary alternative; the inspection is the gate and
            // its body is the host's rendered summary (file list, sizes, record
            // count, scrub counts), so the screen never re-reads the session and
            // cannot drift from what will be written.
            match &review.step {
                BugStep::WhatHappened => {
                    let body = vec![
                        "What went wrong? Describe what you saw.".to_string(),
                        String::new(),
                        self.caret_row(
                            "  > ",
                            &review.what_happened,
                            "(describe what happened)",
                            crate::chat_focus::Field::BugInput,
                        ),
                    ];
                    self.shell_box(
                        viewport,
                        width,
                        height,
                        DialogShell {
                            title: "bug report - what happened?",
                            legend: Some("enter next · esc cancels the report"),
                            ..DialogShell::default()
                        },
                        &body,
                    );
                }
                BugStep::Expected => {
                    let happened = if review.what_happened.is_empty() {
                        "(not provided)"
                    } else {
                        review.what_happened.as_str()
                    };
                    let body = vec![
                        format!("What happened: {happened}"),
                        String::new(),
                        "What did you expect?".to_string(),
                        self.caret_row(
                            "  > ",
                            &review.expected,
                            "(describe what you expected)",
                            crate::chat_focus::Field::BugInput,
                        ),
                    ];
                    self.shell_box(
                        viewport,
                        width,
                        height,
                        DialogShell {
                            title: "bug report - what did you expect?",
                            legend: Some("enter next · esc cancels the report"),
                            ..DialogShell::default()
                        },
                        &body,
                    );
                }
                BugStep::ChooseMode => {
                    let mut body = vec![
                        "Include the session transcript, or write a summary instead?".to_string(),
                        String::new(),
                        "Transcript: full detail, scrubbed before staging.".to_string(),
                        "Summarize instead: sends the transcript to the active model provider."
                            .to_string(),
                        "Only the generated summary is bundled - no transcript rows.".to_string(),
                    ];
                    if let Some(error) = &review.error {
                        body.push(String::new());
                        body.push(format!("Refused: {error}"));
                    }
                    self.shell_box(
                        viewport,
                        width,
                        height,
                        DialogShell {
                            title: "bug bundle - include transcript or summarize?",
                            legend: Some(
                                "enter include transcript · s summarize instead · esc cancels",
                            ),
                            ..DialogShell::default()
                        },
                        &body,
                    );
                }
                BugStep::Summarizing => {
                    let body = vec![
                        "Writing a summary with the current model...".to_string(),
                        String::new(),
                        "The transcript goes to the active model provider; only the summary is bundled."
                            .to_string(),
                    ];
                    self.shell_box(
                        viewport,
                        width,
                        height,
                        DialogShell {
                            title: "bug bundle - writing summary",
                            legend: Some("esc cancels the report"),
                            ..DialogShell::default()
                        },
                        &body,
                    );
                }
                BugStep::Inspecting(inspection) => {
                    let body: Vec<String> =
                        inspection.inspection.lines().map(str::to_string).collect();
                    self.shell_box(
                        viewport,
                        width,
                        height,
                        DialogShell {
                            title: "bug bundle - review before sharing",
                            legend: Some("y write the bundle · n cancel · esc cancel"),
                            ..DialogShell::default()
                        },
                        &body,
                    );
                }
            }
        } else if let Some(choice) = self.world.overlays.get::<BranchChoice>() {
            self.compose_branch_choice(viewport, width, height, choice);
        } else if let Some(gate) = self.world.overlays.get::<CommandConfirm>() {
            // Gh #123: a command's question, answered like every other yes/no.
            let body = vec![gate.prompt.clone()];
            self.shell_box(
                viewport,
                width,
                height,
                DialogShell {
                    title: "command",
                    legend: Some("y yes · n no · esc no"),
                    ..DialogShell::default()
                },
                &body,
            );
        } else if let Some(switch) = self.world.overlays.get::<SwitchPrompt>() {
            let body = vec![switch.prompt.clone()];
            self.shell_box(
                viewport,
                width,
                height,
                DialogShell {
                    title: &format!("switch provider: {}", switch.provider),
                    legend: Some("y switch · n stay · esc stay"),
                    ..DialogShell::default()
                },
                &body,
            );
        } else if let Some(secret) = self.world.overlays.get::<SecretPrompt>() {
            // Gh #371 bug 3: the marker sits at the **typed value's** insertion
            // point, which for a masked field is the end of the asterisks - not
            // the end of the secret. The mask is built first and the caret is
            // appended to it, so the anchor follows what the reader can see and
            // the plaintext never reaches the frame (secrets hygiene, and what
            // #411's inspection gate established).
            let (shown, placeholder) = if secret.masked {
                (
                    "*".repeat(secret.input.chars().count()),
                    "(type the secret)",
                )
            } else {
                (secret.input.clone(), "(type a value)")
            };
            let current = vec![
                secret.label.clone(),
                String::new(),
                self.caret_row("  ", &shown, placeholder, crate::chat_focus::Field::Secret),
            ];
            // Gh #398 gap 2: the steps that already happened stay above this one.
            let body = self.with_trail(current);
            self.shell_box(
                viewport,
                width,
                height,
                DialogShell {
                    title: &format!("login: {}", secret.provider),
                    legend: Some("enter stores it · esc cancels"),
                    ..DialogShell::default()
                },
                &body,
            );
        } else if self.world.overlays.has::<ExtensionModal>() {
            let trees = self
                .world
                .options
                .render_regions
                .as_ref()
                .map(|render| render("modal"))
                .unwrap_or_default();
            let mut body: Vec<String> = Vec::new();
            let mut hits = Vec::new();
            let mut title = String::from("extension");
            for (name, tree) in &trees {
                let (mut tree_lines, mut tree_hits) = widget_render(
                    &tree.nodes,
                    &crate::ext_widgets::widget_ctx(
                        &self.theme,
                        "modal",
                        width as usize,
                        &self.world.ext_scroll,
                    ),
                );
                let base = body.len();
                for hit in tree_hits.iter_mut() {
                    hit.line += base;
                }
                for line in tree_lines.drain(..) {
                    // A bordered box paints its title (gh #172): the
                    // chrome reads through the escapes.
                    if title == "extension"
                        && let Some(name) = modal_title_line(&line)
                    {
                        title = name;
                    }
                    body.push(line);
                }
                if body.is_empty() {
                    body.push(name.clone());
                }
                hits.extend(tree_hits);
            }
            self.pointer_frame.borrow_mut().ext_modal = Some(
                crate::pointer_frame::ModalHitBox::from_body(&body, hits, width, height),
            );
            overlay_box(viewport, width, height, &title, &body, &self.theme);
        }
    }
}
