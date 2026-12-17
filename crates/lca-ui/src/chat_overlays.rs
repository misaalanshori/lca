//! The chat's overlay composition, split from `chat.rs` (the 1,200-line
//! ceiling). The modals and pickers composite over the visible viewport.

use super::chat::Chat;
use super::ext_widgets::widget_lines;
use super::render::{overlay_box_picker, side_panel};
use crate::chat_extman::ExtensionManager;
use crate::chat_hub::{ExtensionHub, InstallConsent};
use crate::chat_mcp::McpManager;
use crate::chat_pickers::SteppedWizard;
use crate::chat_pickers::TRUST_OPTIONS;
use crate::chat_pickers::{
    ForkPicker, GrantPicker, ModelPicker, ScopedModelsPicker, SettingsPicker, ThemePicker,
    ThinkingPicker, TrustPicker,
};
use crate::chat_tree::TreePicker;
use crate::empty_states::{EmptySurface, collection_summary, empty_state};
use crate::resume::ResumePicker;
use crate::state::PickerPrompt;

// E3: a picker owns the keyboard while open, so a slash command typed into
// one lands in its search box. The shared hint row says what the keys do,
// per picker, instead of leaving that surprising. Every picker overlay is
// composed through [`Chat::picker_overlay`], so a new picker gets the row too.
const HINT_MOVE: &str = "↑↓ move · enter apply · esc close";

/// The startup trust question's hint (gh #636 §2): `Escape` is an **answer**
/// here, not a dismissal, so a hint that said "close" would describe a key that
/// does something else - and the last thing this prompt should do is look
/// skippable.
const HINT_TRUST_GATE: &str = "↑↓ move · enter apply · esc do not trust";

/// The `/model` and `/thinking` pickers' hint (gh #396): both support saving a
/// default, so both must say so - and the one that already did must keep saying
/// it. Built from the **live** keybindings (gh #410), so a rebind of
/// `app.models.save` / `app.thinking.save` reaches the row a user reads; a host
/// that unbinds it drops the clause rather than naming a dead key.
pub(crate) fn save_hint(
    keybindings: &lca_tui::engine::keybindings::KeybindingsManager,
    action: &str,
    filter: bool,
) -> String {
    let key = keybindings.display_keys(action);
    let save = if key.is_empty() {
        String::new()
    } else {
        format!(" · {key} set as default")
    };
    let tail = if filter { " · type to filter" } else { "" };
    format!("↑↓ move · enter select{save} · esc cancel{tail}")
}
/// `/resume`'s own compass (gh #395 slice 4): the scope and rename keys are the
/// picker's alone, so they ride here rather than in the shared filter hint.
const HINT_RESUME: &str =
    "↑↓ move · enter open · tab scope · ctrl+r rename · ctrl+d delete · esc close";
/// The rename input's own compass (gh #395 slice 4): every other key is dead while
/// it is open, so the legend names only the three that do something.
const HINT_RESUME_RENAME: &str = "type the name · enter save · esc cancel";
/// The cells the tree's cursor prefix takes from a row (`" > "`).
const TREE_ROW_INSET: usize = 3;
const HINT_TREE: &str = "↑↓ move · ←/→ fold · alt+←/→ branch · s summarize · f filter · e label · enter show · esc close";
const HINT_GRANTS: &str = "↑↓ move · enter revoke · esc close";
const HINT_THEME: &str = "↑↓ preview · enter apply · esc restore";
const HINT_SETTINGS_EDIT: &str = "type the value · enter apply · esc cancel";
/// Pi's `/settings` hint: the list filters as you type.
///
/// Gh #386 gap 3 named `Space` alongside `enter`: pi's own hint reads "Enter/Space
/// to change" (`settings-list.ts::addHintLine`), and the key was documented nowhere
/// before this cycle. A key that works but is not named is a key nobody presses.
const HINT_SETTINGS_SEARCH: &str =
    "↑↓ move · enter/space/←→ change · tab project · q/esc close · type to search";
pub(super) const HINT_LOGIN: &str = "↑↓ move · enter choose · esc cancel";

pub(crate) use crate::chat_settings_footer::settings_footer_and_hint;

/// The sensitive filename in a permission modal's action text, if the
/// modal asks for a sensitive read (gh #215): the action text is the
/// permission action's own display (`read <path>`), so the `read `
/// prefix peels exactly and the file name decides.
pub(super) fn sensitive_read_name(action: &str) -> Option<String> {
    let path = std::path::Path::new(action.strip_prefix("read ")?);
    let name = path.file_name()?.to_str()?;
    lca_permissions::sensitive::is_sensitive(path).then(|| name.to_string())
}
const HINT_SCOPED_MODELS: &str = "↑↓ move · space toggle · a all · enter save · esc close";

/// The modal's title from one rendered line (gh #172): a bordered box
/// paints its `[title]` in the border role, so the chrome strips escapes
/// before reading it. `None` is not a title line.
pub(super) fn modal_title_line(line: &str) -> Option<String> {
    let plain = lca_tui::engine::text::strip_terminal_sequences(line);
    plain
        .starts_with('[')
        .then(|| plain.trim_matches(['[', ']']).to_string())
}

impl Chat {
    /// Compose one picker overlay: the body plus its hint row (E3),
    /// bottom-anchored above the composer (gh #16 - pi's shape), so a
    /// tall notice is overlaid, never stacked under.
    // Geometry, title, body, hint, theme, selection: seven inputs is the
    // picker contract; a parameter struct would only rename them.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn picker_overlay(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
        title: &str,
        body: &[String],
        hint: &str,
        theme: &crate::theme::Theme,
        selected: Option<usize>,
    ) {
        self.picker_overlay_with_footer(
            viewport,
            width,
            height,
            title,
            body,
            &[],
            hint,
            theme,
            selected,
        )
    }

    /// [`Self::picker_overlay`] with **footer lines** between the items and the hint
    /// (gh #386 gap 3).
    ///
    /// A footer is information the list cannot show: a settings row's full
    /// description has nowhere to go on the row, which carries a description
    /// *column* under truncation (gh #386 gap 1). So the sentence that got cut goes
    /// here, where it has the whole box width to wrap in.
    ///
    /// The rows are **pinned furniture**, not items: `pinned_tail` tells the painter
    /// how many trailing body rows never scroll, and the item budget excludes them -
    /// the difference between a footer taking room from the *box* and from the *list*.
    #[allow(clippy::too_many_arguments)]
    fn picker_overlay_with_footer(
        &self,
        viewport: &mut [String],
        width: u16,
        height: u16,
        title: &str,
        body: &[String],
        footer: &[String],
        hint: &str,
        theme: &crate::theme::Theme,
        selected: Option<usize>,
    ) {
        // Gh #407 §4.6: the hint is the **frame's** action compass now, passed as
        // the legend rather than pushed into the body as two rows. The body a
        // picker hands over carries its items only, so its indices still land on
        // the selected row and the painter owns the legend's place.
        //
        // The painter inserts the footer itself (it has to decide, against the
        // box's own layout, whether there is room for it).
        let above = self.composer_height(width);
        // gh #230: the painted window rides in so a hover keeps it.
        let prev = self.picker_window.get();
        let keep = (prev.1 != usize::MAX).then_some((prev.0, prev.1));
        let window: (usize, usize, u16) = overlay_box_picker(
            viewport, width, height, title, body, theme, selected, above, keep, hint, footer,
        );
        // The mouse hit test reads back exactly what this frame drew.
        self.picker_window.set(window);
    }
}

impl Chat {
    /// Composite overlays bottom-anchored into a full document line buffer
    /// for main-screen (scrollback) rendering.
    pub(super) fn compose_overlays_bottom_anchored(
        &mut self,
        lines: &mut Vec<String>,
        width: u16,
        height: u16,
    ) {
        // Gh #372 bug 2: pad only when there is an overlay to anchor. Padding exists so
        // an overlay lands at the visible bottom; applying it on every frame appended
        // `height - content` blank rows to a short session, which shoved the prompt and
        // header up out of the scrollback. Asking first is what makes the action follow
        // its reason - the same lesson bug 1 taught one layer up.
        if !self.has_overlay() {
            return;
        }
        let working_height = lines.len().max(height as usize);
        if lines.len() < working_height {
            lines.resize(working_height, String::new());
        }
        let viewport_start = lines.len().saturating_sub(height as usize);
        // Gh #376 gap 4: the same window/document difference the fullscreen path
        // records. The scrollback screen hands `compose_overlays` the **bottom**
        // `height` rows of a whole session document, so the base is that slice's first
        // document row - without it a match would be painted at a row index relative to
        // the document rather than to the slice.
        self.set_search_base(viewport_start);
        let viewport_slice = &mut lines[viewport_start..];
        self.compose_overlays(viewport_slice, width, height);
    }

    /// Paint the search matches into a **screen slice** (gh #376 fix F5).
    ///
    /// The paint itself lives beside the search (`Chat::paint_search_rows`); this
    /// wrapper exists because `compose_overlays_bottom_anchored` returns early when
    /// nothing is overlaid, so the highlight has to be owned by whoever owns the frame.
    /// Whether anything would be composited over the viewport right now.
    ///
    /// One predicate for the padding decision (gh #372 bug 2), so a **new** overlay
    /// cannot be added to [`Self::compose_overlays`] and silently miss its bottom
    /// anchor. It answers the same question that function asks, in the same order:
    /// a picker (which returns early), a modal, or the side panel.
    fn has_overlay(&self) -> bool {
        // Gh #636 slice 3: **every** stack entry is a modal or a picker, and
        // `compose_overlays` paints both, so "is any surface up" is the stack's
        // emptiness. The list this replaces kept growing (gh #123, #636 §1) because
        // the fields could not answer it; the stack can. The panel is not a surface
        // (it is a composited layer), so it is asked separately.
        !self.world.overlays.is_empty() || self.panel_shown_now()
    }

    /// Composite the modals and the side panel over the viewport.
    pub(super) fn compose_overlays(&mut self, viewport: &mut [String], width: u16, height: u16) {
        // Gh #373 gap 6: input dispatch runs between frames and has no size of its
        // own, so the size this frame resolved against is recorded here - the one
        // function **both** renderers pass through (`compose_overlays_bottom_anchored`
        // for the scrollback screen calls it, and the fullscreen viewport calls it
        // directly). Recording it on only one path is how the gate would silently fall
        // back to the terminal's live size in the other. A `Cell` rather than
        // `&mut self`, the same shape `picker_window` already uses: the frame is drawn
        // through `&self`, and making it `&mut` for one pair of numbers would ripple
        // through every render call site for no gain.
        self.last_frame_size.set(Some((width, height)));
        // Gh #373 gap 5: **paint in the layer order the key path already routed by.**
        //
        // This used to be `if compose_pickers(..) { return; }` followed by the modals,
        // i.e. a picker always won the paint. But `handle_modal_key` runs *first* in the
        // key path, so a permission prompt raised over an open `/model` picker owned
        // every keystroke while the picker was the only thing drawn: a user answered a
        // question they could not see. Painting the top layer instead of the picker
        // makes the two orders one order.
        let top = self.top_layer();
        let picker_paints = self.picker_raised() && !self.picker_covered();
        if picker_paints
            && top == Some(crate::layer_stack::Layer::Picker)
            && self.compose_pickers(viewport, width, height)
        {
            return;
        }
        if self.world.modal_active() {
            self.compose_modals(viewport, width, height);
            if top == Some(crate::layer_stack::Layer::Modal) {
                return;
            }
        }
        // A picker that is raised but *covered* is deliberately not drawn: the surface
        // above it occupies the box, and drawing the list underneath would be the same
        // "painted what is not in charge" fault in the other direction.
        if picker_paints && self.compose_pickers(viewport, width, height) {
            return;
        }

        if self.panel_shown(width, height) {
            let mut panel: Vec<String> = Vec::new();
            if let Some(render) = &self.world.options.render_regions {
                for (_name, tree) in render("panel") {
                    panel.extend(widget_lines(
                        &tree.nodes,
                        &crate::ext_widgets::widget_ctx(
                            &self.theme,
                            "panel",
                            width as usize,
                            &self.world.ext_scroll,
                        ),
                    ));
                }
            }
            if panel.is_empty() {
                panel.push("(nothing registered for the panel)".to_string());
            }
            side_panel(viewport, width, &panel, &self.theme);
        }
        self.paint_drawer_tab(viewport, width, height);

        self.paint_search_rows(viewport);
    }

    /// Draw the open picker, if any (returns true when one was drawn).
    fn compose_pickers(&self, viewport: &mut [String], width: u16, height: u16) -> bool {
        // Gh #397: a stepped settings wizard owns the screen while it walks. It
        // paints above the `/settings` list it was opened from, so the list is
        // back on screen the moment the wizard closes - pi's submenu shape, and
        // the reason a cancel needs no separate "return" path.
        if let Some(wizard) = self.world.overlays.get::<SteppedWizard>() {
            let title = format!("settings · {}", wizard.opener_key);
            let body = wizard.body();
            let hint = wizard.hint();
            self.picker_overlay(
                viewport,
                width,
                height,
                &title,
                &body,
                &hint,
                &self.theme,
                Some(0),
            );
            return true;
        }
        // Gh #409 slice 3: the plan's execute-choice. It is asked at a turn's
        // end, so it is normally the only picker up; painting it here keeps it
        // above the lists a reader could open from it.
        if self.compose_plan_choice(viewport, width, height) {
            return true;
        }
        // Gh #636 slice 3: the `/login` provider list is a **picker** in the table,
        // so it paints with the pickers. It used to live in `compose_modals` because
        // `UiState::modal_active` counted it as a modal - so the stack's correct
        // `modal_active` (the Modal rung only) stopped painting it entirely. The fix
        // is the ownership the table already stated, not a second rung.
        if let Some(picker) = self.world.overlays.get::<PickerPrompt>() {
            let rows = 15usize.min(height.saturating_sub(7) as usize).max(1);
            let total = picker.options.len();
            let start = (picker.selected + 1)
                .saturating_sub(rows)
                .min(total.saturating_sub(rows));
            let end = (start + rows).min(total);
            // The trail is not merged into a picker's body: `picker_overlay`
            // windows `body.len() - 2` rows as *items*, so prepending history
            // would make finished steps scrollable as choices. In every flow that
            // reaches this picker it is the first step, so the trail is empty.
            // shortcut: a provider that re-offers the picker mid-flow loses the
            // trail above it; merge through a header row if that ever happens.
            let mut body = vec!["Sign in with:".to_string(), String::new()];
            for (index, option) in picker.options.iter().enumerate().take(end).skip(start) {
                let cur = if index == picker.selected { '>' } else { ' ' };
                let hint = if option.hint.is_empty() {
                    String::new()
                } else {
                    format!("   {}", option.hint)
                };
                body.push(format!(" {cur} {}{hint}", option.label));
            }
            if start > 0 || end < total {
                body.push(format!("   [{}/{}]", picker.selected + 1, total));
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "login",
                &body,
                HINT_LOGIN,
                &self.theme,
                Some(2 + picker.selected.saturating_sub(start)),
            );
            return true;
        }
        if let Some(picker) = self.world.overlays.get::<TreePicker>() {
            // gh #231: the DAG navigator paints connectors and role
            // markers on S37C's rolling-window chrome; the header
            // names the filter, the hint the navigator keys. Gh #248:
            // the header insets one cell like every row, so no modal
            // content touches the box's left edge.
            let mut body = vec![
                format!(" Message branches ({})", picker.filter.name()),
                String::new(),
            ];
            if picker.visible_len() == 0 {
                body.push(format!("  {}", empty_state(EmptySurface::TreeNoMatches)));
            }
            // Gh #394: rows paint at their column budget (the box's inner
            // width less the cells the cursor prefix takes), so the pan and
            // truncate arithmetic sees the width the frame actually has.
            let row_width = usize::from(crate::render::picker_inner_width(width))
                .saturating_sub(TREE_ROW_INSET);
            // Gh #371 bug 3: the bookmark field's caret rides the selected row
            // while it owns the keyboard.
            let caret = if self.keyboard_owner()
                == crate::chat_focus::Focus::Field(crate::chat_focus::Field::TreeLabel)
            {
                self.caret_field("", crate::chat_focus::Field::TreeLabel)
            } else {
                String::new()
            };
            for (row, line) in picker
                .paint_rows_with_caret(&self.theme, row_width, &caret)
                .iter()
                .enumerate()
            {
                let cur = if row == picker.selected { '>' } else { ' ' };
                body.push(format!(" {cur} {line}"));
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "tree",
                &body,
                HINT_TREE,
                &self.theme,
                (picker.visible_len() > 0).then_some(2 + picker.selected),
            );
            return true;
        }
        if let Some(picker) = self.world.overlays.get::<ResumePicker>() {
            // Gh #395 slice 4: the header names the scope beside the search field,
            // in words - rows alone cannot say whether this list is one folder or
            // all of them.
            let inner = crate::render::picker_inner_width(width) as usize;
            let search = self.caret_row(
                "  search: ",
                &picker.query,
                "",
                crate::chat_focus::Field::ResumeSearch,
            );
            let mut body = vec![
                crate::resume::search_row_with(&search, &picker.scope_label(), inner),
                String::new(),
            ];
            // Gh #395 slice 3: while the list is still arriving the header says
            // how far it has got. It counts **read sessions** (the store's ids),
            // so it reaches the total even though empty sessions are hidden from
            // the rows.
            let loading = picker.loading_line();
            if let Some(line) = &loading {
                body.push(line.clone());
            }
            // Gh #395 slice 4: one line of feedback - what a scope switch did with
            // a selection it could not keep, and why a rename was refused. It sits
            // where the loading line does (the list's own header) so it cannot be
            // mistaken for a transcript notice the overlay is covering.
            if let Some(status) = &picker.status {
                body.push(format!("  {status}"));
            }
            if picker.matches.is_empty() && loading.is_none() {
                // Gh #395 slice 4: the empty state names the **widening key**, not
                // just the absence (pi's rule, and the backlog's "actionable
                // empties" row). With `Tab` in the picker, "no sessions in this
                // folder" now has an answer one key away, and saying so is the
                // difference between an empty list and a dead end.
                let surface = match (picker.query.trim().is_empty(), picker.scope) {
                    (true, crate::resume::ResumeScope::Current) => {
                        EmptySurface::ResumeNoSessionsHere
                    }
                    (true, crate::resume::ResumeScope::All) => {
                        EmptySurface::ResumeNoSessionsAnywhere
                    }
                    (false, crate::resume::ResumeScope::Current) => {
                        EmptySurface::ResumeNoMatchesHere
                    }
                    (false, crate::resume::ResumeScope::All) => {
                        EmptySurface::ResumeNoMatchesAnywhere
                    }
                };
                body.push(format!("  {}", empty_state(surface)));
            }
            // Gh #395 gap 1: the row's title comes from the tree painter, which
            // supplies the `│/├─/└─` prefix when the query is empty and the bare
            // title when it is not (a search flattens, by design).
            // Gh #395 slice 2: the row is composed by the picker at the frame's
            // own inner width, so the indent budget and the title truncation use
            // the cells the box actually has (the painter would otherwise cut the
            // message count and age off the right end).
            let painted = picker.paint_rows(crate::render::picker_inner_width(width) as usize);
            for (row, index) in picker.matches.iter().enumerate() {
                let entry = &picker.entries[*index];
                let cur = if row == picker.selected { '>' } else { ' ' };
                // Gh #395 slice 4: the row being renamed **is** a text field - the
                // draft replaces its title, the caret rides the draft (the IME
                // anchor follows it, `Field::ResumeRename`), and the fields it had
                // stay on the line so the reader still knows which session it is.
                if let Some(edit) = picker.rename.as_ref().filter(|edit| edit.id == entry.id) {
                    let prefix = format!(" {cur} rename: ");
                    body.push(self.caret_row(
                        &prefix,
                        &edit.draft,
                        "",
                        crate::chat_focus::Field::ResumeRename,
                    ));
                    continue;
                }
                // gh #75: the confirming row asks inline (same row
                // count, so the hit map holds), and it is matched by **id** so a
                // list rebuilt under the prompt cannot move the question to
                // another session's row (gh #395).
                if picker.confirming.as_deref() == Some(entry.id.as_str()) {
                    // The question is painted in the **error** role, not only in
                    // its words (gh #395 / NFR-28): a destructive confirmation has
                    // to be distinguishable at a glance from an ordinary row, and
                    // the lock means this line is the only place the reader can
                    // learn what the next key will do.
                    let line = format!(" {cur} delete '{}'? (enter/esc)", entry.title);
                    body.push((self.theme.role(crate::theme::Role::Error))(&line));
                    continue;
                }
                // gh #75: bookmark names ride the row they filter by.
                let marks = if entry.labels.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", entry.labels.join(", "))
                };
                body.push(painted.get(row).cloned().unwrap_or_else(|| {
                    format!(
                        " {cur} {}{} ({} messages, {})",
                        entry.title, marks, entry.messages, entry.age
                    )
                }));
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "resume",
                &body,
                if picker.rename.is_some() {
                    HINT_RESUME_RENAME
                } else {
                    HINT_RESUME
                },
                &self.theme,
                (!picker.matches.is_empty())
                    .then_some(2 + usize::from(loading.is_some()) + picker.selected),
            );
            return true;
        }
        // Gh #203: the `/fork` user-message picker - pi's
        // `UserMessageSelector` shape (one-line preview + position) in
        // our picker chrome.
        if let Some(picker) = self.world.overlays.get::<ForkPicker>() {
            let mut body = vec![
                "Select a user message to fork into a new session".to_string(),
                String::new(),
            ];
            for (row, text) in picker.messages.iter().enumerate() {
                let cur = if row == picker.selected { '>' } else { ' ' };
                let preview = text.replace('\n', " ");
                let preview = preview.trim();
                body.push(format!(" {cur} {preview}"));
                body.push(format!(
                    "   Message {} of {}",
                    row + 1,
                    picker.messages.len()
                ));
                body.push(String::new());
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "fork",
                &body,
                HINT_MOVE,
                &self.theme,
                (!picker.messages.is_empty()).then_some(2 + picker.selected * 3),
            );
            return true;
        }
        // Gh #204: the `/scoped-models` checklist - checkbox + label +
        // context, pi's `scoped-models-selector` rows in our chrome.
        if let Some(picker) = self.world.overlays.get::<ScopedModelsPicker>() {
            let cycle_key = self.keybindings.display_keys("app.model.cycleForward");
            let cycle = if cycle_key.is_empty() {
                String::new()
            } else {
                format!(" ({cycle_key})")
            };
            let summary = collection_summary(picker.configured_count());
            let mut body = vec![
                format!("Toggle the quick-cycle rotation{cycle}: {summary}"),
                String::new(),
            ];
            for (row, item) in picker.rows.iter().enumerate() {
                let mark = if picker.is_checked(&item.id) {
                    "[x]"
                } else {
                    "[ ]"
                };
                let cur = if row == picker.selected { '>' } else { ' ' };
                let context = if item.context == 0 {
                    String::new()
                } else {
                    format!(" ({}k ctx)", item.context / 1_000)
                };
                body.push(format!(" {cur} {mark} {}{context}", item.label));
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "scoped-models",
                &body,
                HINT_SCOPED_MODELS,
                &self.theme,
                (!picker.rows.is_empty()).then_some(2 + picker.selected),
            );
            return true;
        }
        if let Some(picker) = self.world.overlays.get::<GrantPicker>() {
            let mut body = vec!["Grants for this project:".to_string(), String::new()];
            let mut group: Option<bool> = None;
            let mut selected_row = None;
            for (index, entry) in picker.entries.iter().enumerate() {
                if group != Some(entry.install_consent) {
                    group = Some(entry.install_consent);
                    if !body.last().is_some_and(|line| line.is_empty()) {
                        body.push(String::new());
                    }
                    body.push(if entry.install_consent {
                        "Install consent (revoke with `lca ext disable <name>`):".to_string()
                    } else {
                        "Ad hoc (Enter revokes):".to_string()
                    });
                }
                let cur = if index == picker.selected { '>' } else { ' ' };
                body.push(format!(" {cur} {} - {}", entry.subject, entry.detail));
                if index == picker.selected {
                    selected_row = Some(body.len() - 1);
                }
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "grants",
                &body,
                HINT_GRANTS,
                &self.theme,
                selected_row,
            );
            return true;
        }
        if let Some(picker) = self.world.overlays.get::<ThemePicker>() {
            let selected_name = self.theme_names.get(picker.selected);
            let pair = selected_name.is_some_and(|name| self.theme_is_pair(name));
            let heading = if pair {
                let side = picker.preview_side.unwrap_or_else(|| {
                    crate::theme::detect_scheme()
                        .unwrap_or(lca_tui::engine::colors::ColorScheme::Dark)
                });
                let side = match side {
                    lca_tui::engine::colors::ColorScheme::Light => "light",
                    lca_tui::engine::colors::ColorScheme::Dark => "dark",
                };
                format!("Theme: previewing {side} (m switches):")
            } else {
                "Theme (live preview):".to_string()
            };
            let mut body = vec![heading, String::new()];
            for (index, name) in self.theme_names.iter().enumerate() {
                let cur = if index == picker.selected { '>' } else { ' ' };
                let current = if *name == self.theme_name {
                    "  ✓"
                } else {
                    ""
                };
                let pair_note = if self.theme_is_pair(name) {
                    "  (light/dark)"
                } else {
                    ""
                };
                body.push(format!(" {cur} {name}{pair_note}{current}"));
            }
            let hint = if pair {
                "↑↓ preview · m switch light/dark · enter apply · esc restore"
            } else {
                HINT_THEME
            };
            self.picker_overlay(
                viewport,
                width,
                height,
                "theme",
                &body,
                hint,
                &self.theme,
                Some(2 + picker.selected),
            );
            return true;
        }
        if let Some(picker) = self.world.overlays.get::<TrustPicker>() {
            // Gh #407 §4.4 (found by the pi side-by-side): the question names **both**
            // consequences of the answer. Trust has gated project memory, workspace
            // skills and project extensions since gh #634/gh #138, but the body still
            // described only the command half - so a reader was asked to decide a
            // security question while being told about half of what it decides. pi's
            // prompt names what it unlocks ("load .pi settings and resources, install
            // missing project packages, and execute project extensions"); this is the
            // same statement in LCA's vocabulary.
            let mut body = vec![
                "Trust this project folder?".to_string(),
                String::new(),
                "Trusted folders run in-workspace commands without a prompt.".to_string(),
                "Trust also loads the project's memory, skills and extensions.".to_string(),
                String::new(),
            ];
            for (index, label) in TRUST_OPTIONS.iter().enumerate() {
                let cur = if index == picker.selected { '>' } else { ' ' };
                body.push(format!(" {cur} {label}"));
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "trust",
                &body,
                if self.startup.is_awaiting() {
                    HINT_TRUST_GATE
                } else {
                    HINT_MOVE
                },
                &self.theme,
                // The first option row: the two sentences and their blank line, then
                // the question and the spacer above them.
                Some(5 + picker.selected),
            );
            return true;
        }
        if let Some(picker) = self.world.overlays.get::<ThinkingPicker>() {
            let current = self.thinking_level();
            let mut body = vec!["Thinking level:".to_string(), String::new()];
            let unset = if picker.selected == 0 { '>' } else { ' ' };
            let unset_current = if current.is_none() { "  ✓" } else { "" };
            body.push(format!(" {unset} unset (provider default){unset_current}"));
            for (index, name) in picker.offered.iter().enumerate() {
                let row = index + 1;
                let mark = if picker.selected == row { '>' } else { ' ' };
                let current_mark = if current.as_deref() == Some(name.as_str()) {
                    "  ✓"
                } else {
                    ""
                };
                body.push(format!(
                    " {mark} {name:<8} {}{current_mark}",
                    super::chat_pickers::thinking_description(name)
                ));
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "thinking",
                &body,
                &save_hint(&self.keybindings, "app.thinking.save", false),
                &self.theme,
                Some(2 + picker.selected),
            );
            return true;
        }
        // Gh #174: categorized settings - consecutive rows sharing a
        // section share one divider; the cursor only ever sits on rows
        // (selection is row-indexed, so headers skip themselves).
        if let Some(picker) = self.world.overlays.get::<SettingsPicker>() {
            let mut body = vec!["key = value [source]; /grants for permissions".to_string()];
            // Gh #272 parity pass: pi's `ConfigSelector` carries a live
            // type-to-search line; ours becomes one row and only shows
            // while a query is set, so the unfiltered list looks as it
            // did. The visible set drives the cursor, so a filtered-out
            // row can never be selected.
            let visible = picker.visible();
            // Gh #637: where the selection is **drawn**, in the one number space
            // painting understands. `None` when the query hides the selected
            // row: then no `>` is painted (a cursor on a row nobody chose would
            // lie about what `enter` acts on).
            let cursor = picker.selected_position();
            let mut selected_body;
            // Gh #371 bug 3: the search row carries the caret only while the
            // query is on screen (an empty query hides the row, so there the
            // anchor belongs to the selected row instead - see the edit branch).
            let header_rows = if picker.query.is_empty() { 2 } else { 3 };
            if picker.query.is_empty() {
                body.push(String::new());
            } else {
                body.push(self.caret_row(
                    "  search: ",
                    &picker.query,
                    "",
                    crate::chat_focus::Field::SettingsSearch,
                ));
                body.push(String::new());
            }
            selected_body = header_rows + cursor.map_or(0, |at| at.0);
            if visible.is_empty() {
                // Pi's empty state (`ConfigSelector`): the list says so
                // rather than showing nothing, and names the clear key.
                body.push(format!(
                    "  {}",
                    empty_state(EmptySurface::SettingsNoMatches)
                ));
            }
            let mut section: &str = "";
            for (position, _raw, row) in visible.iter() {
                if !row.section.is_empty() && row.section != section {
                    section = row.section.as_str();
                    body.push(format!(" ── {section} ──"));
                    // gh #235: air under the divider.
                    body.push(String::new());
                    if Some(position) <= cursor {
                        selected_body += 2;
                    }
                }
                let cur = if Some(position) == cursor { '>' } else { ' ' };
                // Gh #174: a row being edited shows its buffer, not its
                // stored value.
                if Some(position) == cursor
                    && let Some(buffer) = picker.editing.as_ref()
                {
                    // Gh #371 bug 3: the inline buffer is the field being
                    // typed into, so its caret rides here at the insertion
                    // point. The `█` block that used to stand at the end of
                    // the buffer is gone: a field that paints its own cursor
                    // in its own shape is the second caret style the brief
                    // forbids, and on the plain theme it was the *only* thing
                    // standing where the hardware cursor belongs.
                    body.push(format!(
                        " {cur} {} = {}",
                        row.label,
                        self.caret_field(buffer, crate::chat_focus::Field::SettingsEdit)
                    ));
                } else {
                    // Gh #397: a project-overridable row shows the tri-state as
                    // a word (NFR-28: never colour alone), so "this project is
                    // overriding your user file" is visible without reading the
                    // source column.
                    let project = match row.project {
                        Some(state) => format!("project {}, ", state.word()),
                        None => String::new(),
                    };
                    body.push(format!(
                        " {cur} {} = {} [{project}{}]",
                        row.label,
                        row.display_value(),
                        row.source
                    ));
                }
            }
            // Gh #386 gap 3: the description gets a **wrapped footer** when the box has
            // room, and goes back on the hint line in its old truncated form when it
            // does not - falling back rather than dropping keeps gh #235's "the help is
            // on screen" true on a tall list, which a live row caught.
            let (footer, hint) = settings_footer_and_hint(
                picker,
                width,
                height,
                body.len(),
                self.composer_height(width),
                HINT_SETTINGS_EDIT,
                HINT_SETTINGS_SEARCH,
            );
            self.picker_overlay_with_footer(
                viewport,
                width,
                height,
                "settings",
                &body,
                &footer,
                &hint,
                &self.theme,
                Some(selected_body),
            );
            return true;
        }
        if let Some(picker) = self.world.overlays.get::<ModelPicker>() {
            let active = self.model_label();
            let mut body = vec![
                self.caret_row(
                    "  search: ",
                    &picker.query,
                    "",
                    crate::chat_focus::Field::ModelSearch,
                ),
                String::new(),
            ];
            if picker.models.is_empty() && picker.loading {
                // gh #232: the background discovery is still running -
                // a spinner line, never a blank box.
                let frame = crate::separator::FRAMES
                    .get(picker.loading_frame % crate::separator::FRAMES.len());
                body.push(format!("  {} Loading models…", frame.unwrap_or(&"…")));
            } else if picker.models.is_empty() {
                body.push(format!("  {}", empty_state(EmptySurface::ModelNoModels)));
            } else if picker.matches.is_empty() {
                body.push(format!("  {}", empty_state(EmptySurface::ModelNoMatches)));
            }
            for (row, index) in picker.matches.iter().enumerate() {
                let entry = &picker.models[*index];
                let (raw_id, label) = (&entry.id, &entry.label);
                if label.trim().is_empty() {
                    continue;
                }
                let cur = if row == picker.selected { '>' } else { ' ' };
                let mark = if active.ends_with(&format!("/{raw_id}")) || active == raw_id.as_str() {
                    "  ✓"
                } else {
                    ""
                };
                body.push(format!(" {cur} {label}{mark}"));
            }
            // pi's `(1/126)` position/size row (model-selector.ts): the
            // list says where you are in it and how big it is.
            if !picker.matches.is_empty() {
                body.push(format!(
                    "  ({}/{})",
                    picker.selected + 1,
                    picker.matches.len()
                ));
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "model",
                &body,
                &save_hint(&self.keybindings, "app.models.save", true),
                &self.theme,
                (!picker.matches.is_empty()).then_some(2 + picker.selected),
            );
            return true;
        }
        if let Some(consent) = self.world.overlays.get::<InstallConsent>() {
            // #227: the install-consent step names publisher, exact
            // origin, artifact ref, and declared capabilities before
            // anything is written (FR-PERM-2).
            let mut body = vec![
                format!("{} {}", consent.name, consent.version),
                consent.publisher.clone(),
                format!("source: {}", consent.source_url),
                format!("artifact: {}", consent.artifact_ref),
                String::new(),
            ];
            if consent.capabilities.is_empty() {
                body.push("requests no capabilities.".to_string());
            } else {
                body.push("requests:".to_string());
                for cap in &consent.capabilities {
                    body.push(format!("  - {cap}"));
                }
            }
            body.push(String::new());
            body.push("Approve and install? [y/n]".to_string());
            self.picker_overlay(
                viewport,
                width,
                height,
                "install",
                &body,
                "y approve · n deny · esc back",
                &self.theme,
                None,
            );
            return true;
        }
        if let Some(hub) = self.world.overlays.get::<ExtensionHub>() {
            let mut body = vec![
                self.caret_row(
                    "  filter: ",
                    &hub.query,
                    "",
                    crate::chat_focus::Field::ExtensionFilter,
                ),
                String::new(),
            ];
            if hub.rows.is_empty() && hub.loading {
                let frame = crate::separator::FRAMES
                    .get(hub.loading_frame % crate::separator::FRAMES.len());
                body.push(format!("  {} Loading extensions…", frame.unwrap_or(&"…")));
            } else if hub.rows.is_empty() {
                body.push(format!("  {}", empty_state(EmptySurface::ExtensionsEmpty)));
            } else if hub.matches.is_empty() {
                body.push(format!(
                    "  {}",
                    empty_state(EmptySurface::ExtensionsNoMatches)
                ));
            }
            let mut last_section = String::new();
            for (row, index) in hub.matches.iter().enumerate() {
                let Some(entry) = hub.rows.get(*index) else {
                    continue;
                };
                let section = if entry.installed {
                    "INSTALLED".to_string()
                } else if entry.official {
                    format!("AVAILABLE — {} [official]", entry.source_name)
                } else {
                    format!("AVAILABLE — {} [third-party]", entry.source_name)
                };
                if section != last_section {
                    body.push(String::new());
                    body.push(format!("  {section}"));
                    last_section = section;
                }
                let cur = if row == hub.selected { '>' } else { ' ' };
                let mark = if entry.installed { "  ✓" } else { "  +" };
                body.push(format!(
                    " {cur} {}{mark} {} v{} [{}]",
                    entry.name,
                    entry.description,
                    entry.version,
                    entry.capabilities.join(", ")
                ));
            }
            if !hub.matches.is_empty() {
                body.push(format!("  ({}/{})", hub.selected + 1, hub.matches.len()));
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "extensions",
                &body,
                "type to filter · enter install · esc close",
                &self.theme,
                None,
            );
            return true;
        }
        // Gh #418 Phase G: the `/mcp` manager modal. Before the `/ext` manager
        // so a session that somehow opened both shows MCP (it is the one whose
        // actions can be destructive).
        if let Some(manager) = self.world.overlays.get::<McpManager>() {
            // Gh #398 gap 1: the sign-in screen's URL is the second wrapped-URL
            // trap over SSH, so it gets the same copy hint (and the same in-place
            // confirmation) as the login wait.
            let auth_hint = self.mcp_sign_in_url().map(|url| self.auth_url_hint(&url));
            let (title, mut body, hint) =
                crate::chat_mcp_render::mcp_overlay(manager, auth_hint.as_deref(), &self.theme);
            // Gh #371 bug 3: the sign-in screen's pasted-redirect field is the
            // ninth keyboard-owning text field, and the same rule applies to it:
            // while it owns the keyboard its caret rides at the insertion point,
            // and `mcp_overlay` (whose file this cycle does not touch) draws the
            // field as its last `  > value` row. Adding the caret here keeps the
            // ownership predicate single - the painter still owns the field's
            // *text*, this owns its *caret*.
            if self.keyboard_owner()
                == crate::chat_focus::Focus::Field(crate::chat_focus::Field::McpRedirect)
                && let Some(row) = body.iter_mut().find(|row| row.starts_with("  > "))
            {
                let value = row.trim_start_matches("  > ").to_string();
                *row = self.caret_row("  > ", &value, "", crate::chat_focus::Field::McpRedirect);
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                &title,
                &body,
                &hint,
                &self.theme,
                None,
            );
            return true;
        }
        if let Some(manager) = self.world.overlays.get::<ExtensionManager>() {
            let mut body = vec![String::new()];
            let mut last_section = String::new();
            for (row, entry) in manager.rows.iter().enumerate() {
                let (section, line) = match entry {
                    crate::chat_extman::ManagedRow::Strategy { name, active } => {
                        let label = name.as_deref().unwrap_or("Automatic");
                        let mark = if *active { "  ●" } else { "  ○" };
                        (
                            "STRATEGY".to_string(),
                            format!(
                                "{} {}{}",
                                if row == manager.selected { '>' } else { ' ' },
                                label,
                                mark
                            ),
                        )
                    }
                    crate::chat_extman::ManagedRow::Extension {
                        name,
                        enabled,
                        compaction,
                    } => {
                        let mark = if *enabled { "  ✓" } else { "  ✗" };
                        let kind = if *compaction { " [compaction]" } else { "" };
                        (
                            "EXTENSIONS".to_string(),
                            format!(
                                "{} {}{}{}",
                                if row == manager.selected { '>' } else { ' ' },
                                name,
                                mark,
                                kind
                            ),
                        )
                    }
                };
                if section != last_section {
                    body.push(String::new());
                    body.push(format!("  {section}"));
                    last_section = section;
                }
                body.push(format!(" {line}"));
            }
            if !manager.rows.is_empty() {
                body.push(format!(
                    "  ({}/{})",
                    manager.selected + 1,
                    manager.rows.len()
                ));
            }
            self.picker_overlay(
                viewport,
                width,
                height,
                "extensions",
                &body,
                "enter toggle/pick · esc close",
                &self.theme,
                None,
            );
            return true;
        }
        if self.compose_config_overlay(viewport, width, height) {
            return true;
        }
        false
    }

    pub(super) fn login_body(&self, label: &str) -> Vec<String> {
        let Some(url) = self.world.auth_url.as_deref() else {
            let current = vec![label.to_string(), String::new(), "esc cancels".to_string()];
            return self.with_trail(current);
        };
        let current = vec![
            label.to_string(),
            String::new(),
            self.auth_url_hint(url),
            "esc cancels".to_string(),
        ];
        self.with_trail(current)
    }

    /// Put the finished steps above `current`, keeping the current step visible
    /// (gh #398 gap 2).
    ///
    /// The windowing is [`crate::login_trail::fit_body`]'s, so the trail is
    /// measured wrapped and trimmed from its **oldest** end - the newest steps are
    /// the ones a failure is read against, and the live prompt is never trimmed
    /// at all.
    pub(super) fn with_trail(&self, current: Vec<String>) -> Vec<String> {
        let trail = crate::login_trail::trail_rows(&self.world.login_history, &self.theme);
        if trail.is_empty() {
            return current;
        }
        crate::login_trail::fit_body(trail, current, self.world.size.0, self.world.size.1)
    }

    /// The row under the sign-in URL: the copy confirmation when fresh, else
    /// the hint (gh #398 gap 1).
    pub(crate) fn auth_url_hint(&self, url: &str) -> String {
        let fresh = self.world.url_copied_at.is_some_and(|at| {
            at.elapsed() < std::time::Duration::from_secs(super::chat::TOAST_SECS)
        });
        if fresh {
            return (self.theme.role(crate::theme::Role::Success))("Copied URL to clipboard");
        }
        // pi's `keyHint("app.message.copy", "to copy")`: the key comes from the
        // registry so a rebind is reflected, and the whole hint is dim.
        let copy_key = self.keybindings.display_keys("app.message.copy");
        let mut parts: Vec<String> = Vec::new();
        if self.hyperlinks {
            // pi's `auth-url.ts` labels this by platform, and wraps the label
            // itself in the link so the short word opens the full URL.
            let click = if cfg!(target_os = "macos") {
                "Cmd+click to open"
            } else {
                // The modifier the terminal actually reports for a link click
                // varies; `Ctrl+click` is pi's answer on Linux/Windows and the
                // conservative one - a terminal that treats plain click as
                // select still selects, so the copy hint beside it is the
                // path that always works.
                "Ctrl+click to open"
            };
            parts.push(format!("\x1b]8;;{url}\x07{click}\x1b]8;;\x07"));
        }
        // pi's `keyHint` shape (`keybinding-hints.ts`): the key in `dim`, the
        // words in `muted`, " • " between the two halves. Matching it means the
        // two agents' auth screens read the same way, which is the point of the
        // parity rows.
        let dim = self.theme.role(crate::theme::Role::Dim);
        let muted = self.theme.role(crate::theme::Role::Muted);
        parts.push(format!("{} {}", dim(&copy_key), muted("to copy")));
        parts.join(&format!(" {} ", dim("•")))
    }

    /// Record that the sign-in URL was copied (gh #398 gap 1): the confirmation
    /// shows in place for the toast window. `ok` is false when the copy ladder
    /// could not run, so a failure never claims success.
    pub fn note_url_copied(&mut self, ok: bool) {
        // Either surface can be the one that copied (gh #398 gap 1): the login
        // wait's URL or the MCP sign-in screen's. A failure records nothing, so
        // a broken copy never shows a confirmation.
        self.world.url_copied_at = ok.then(std::time::Instant::now);
    }
}
