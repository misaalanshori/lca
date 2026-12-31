//! The meta cards (gh #393): compaction, branch, skill and custom events, folded
//! into one self-describing row until the reader asks for the prose.
//!
//! # The defect this exists for
//!
//! Meta events are the ones that *inform* rather than converse: a compaction
//! summary, a branch summary, a skill's instructions, an extension's message. Every
//! one of them is prose the reader has already watched happen, and every one of them
//! used to be painted in full - a compaction summary was `Entry::Raw("[compaction]
//! {summary} (via {strategy})")`, a skill invocation was the whole `SKILL.md` in a
//! user bubble. A long session compacts several times, so by the third compaction the
//! transcript was mostly summary, which is the opposite of what a transcript is for.
//!
//! # One card, four kinds
//!
//! The four gaps in gh #393 are the same shape, so they are one entry kind
//! ([`MetaCard`]) with a [`MetaKind`] label rather than four renderers. The kind
//! decides the label role, so a `[skill]` and a `[compaction]` card are
//! distinguishable **by their label**, not by colour alone (NFR-28).
//!
//! # Collapsed is not gone
//!
//! The collapsed row names the event and what it replaced - the strategy, the record
//! range, the entry count, the token count. A reader who never expands still learns
//! that their context was summarised and roughly how much was lost. Hiding the
//! *existence* of a compaction would be a worse bug than the wall it replaced.
//!
//! # The shape, and where it follows pi
//!
//! `components/{compaction-summary,branch-summary,skill-invocation}-message.ts` are
//! the reference, and this module keeps pi's two states:
//!
//! - **collapsed** is one row: `[label] headline (ctrl+o to expand)` - the label
//!   inline, exactly pi's skill card;
//! - **expanded** is a label row, then a markdown body whose first line is the
//!   headline in bold, exactly pi's three cards.
//!
//! pi puts the label on its own row in the *collapsed* compaction and branch cards
//! too; this tree keeps it inline for all four kinds. The label is still the first
//! thing on the row, so scanning for `[` finds the card either way, and one row
//! instead of three is what the fold exists to buy (`docs/flows.md`'s transcript
//! density rule) - with four kinds sharing one shape, a per-kind row layout would be
//! the drift this repo keeps closing.
//!
//! # Why the lifecycle is the tool card's
//!
//! The repo has two other collapse mechanisms, and neither fits: `preview.rs`
//! (gh #391) slices **tool output** to a row budget, and `nested.rs` (gh #404) folds a
//! **checklist** to `COLLAPSED_CHILDREN` rows. What fits is the tool-card lifecycle in
//! `transcript/mod.rs`: a per-entry `Option<bool>` override over a global default
//! (`tools_expanded`, Ctrl+O), toggled by a click through `EntryHit`, with the render
//! cache invalidated. A meta card uses exactly that - `Entry::Meta { expanded, .. }` -
//! so the transcript has one collapse lifecycle, not two.

use crate::theme::{Role, Theme};
use crate::transcript::Entry;
use lca_tui::engine::keybindings::KeybindingsManager;
use lca_tui::engine::text::{visible_width, wrap_text_with_ansi};
use lca_tui::widgets::markdown::{
    CodeBlockBorder, LinkMode, MarkdownMessageType, MarkdownOptions, MarkdownTransformer,
    MermaidMode, render_markdown,
};

/// Which meta event a card stands for (gh #393's four gaps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaKind {
    /// A compaction summary (the wall gh #393 was filed about).
    Compaction,
    /// A branch summary: the abandoned path's own prose.
    Branch,
    /// A skill invocation, whose full body is `SKILL.md`.
    Skill,
    /// An extension's custom entry; the string is its type (`mcp`, `settle-append`, …).
    Custom(String),
}

impl MetaKind {
    /// The bracketed label a reader scans for. Never colour-only (NFR-28).
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            MetaKind::Compaction => "[compaction]".to_string(),
            MetaKind::Branch => "[branch]".to_string(),
            MetaKind::Skill => "[skill]".to_string(),
            // The extension names itself, as pi's `[${customType}]` does. An empty
            // type is a record that says nothing about itself, not a reason to drop
            // the entry - `[message]` is what the reader can act on.
            MetaKind::Custom(name) if name.trim().is_empty() => "[message]".to_string(),
            MetaKind::Custom(name) => format!("[{}]", name.trim()),
        }
    }
}

/// One meta event the reader may collapse (gh #393).
///
/// `headline` is the one-line claim, already formatted; `body` is markdown, rendered
/// **only** when expanded. Both are built by the constructors below from the record
/// (replay) or the event (live), so there is one place per kind that decides what a
/// card says - never a renderer that re-derives it from the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaCard {
    /// Which of the four kinds this is.
    pub kind: MetaKind,
    /// The one-line claim, with no key hint (the renderer appends that).
    pub headline: String,
    /// The prose behind the fold. Empty means "nothing to expand".
    pub body: String,
}

impl MetaCard {
    /// Whether there is a body to reveal.
    ///
    /// A card without one must not advertise an expand key it cannot honour: a live
    /// compaction marker carries no summary, and a failed one carries nothing at all.
    #[must_use]
    pub fn has_body(&self) -> bool {
        !self.body.trim().is_empty()
    }

    /// A compaction card from the facts a record or the live event carries.
    #[must_use]
    pub fn compaction(facts: &Compacted) -> MetaCard {
        MetaCard {
            kind: MetaKind::Compaction,
            headline: facts.headline(),
            // A live *marker* carries no summary (the event has none), so this is
            // empty for it and the card offers no key it cannot honour; a manual
            // `/compact` does have one and paints the same card with it (gh #393).
            body: facts.summary.clone(),
        }
    }

    /// A branch summary: the same wall of prose in a different record.
    #[must_use]
    pub fn branch(summary: &str) -> MetaCard {
        MetaCard {
            kind: MetaKind::Branch,
            // pi's wording (`branch-summary-message.ts`: "Branch summary").
            headline: "Branch summary".to_string(),
            body: summary.to_string(),
        }
    }

    /// A skill invocation. pi renders "only the skill block itself - user message is
    /// rendered separately" (`skill-invocation-message.ts`); in this tree the whole
    /// submission *is* the block (its first line is the record's `[skill …]` marker),
    /// so the card replaces it.
    #[must_use]
    pub fn skill(name: &str, source: &str, body: &str) -> MetaCard {
        let headline = if source.is_empty() {
            name.to_string()
        } else {
            format!("{name} · {source}")
        };
        MetaCard {
            kind: MetaKind::Skill,
            headline,
            body: body.to_string(),
        }
    }

    /// An extension's custom entry, fault-isolated (gh #393 gap 3).
    ///
    /// Three outcomes, and the difference between them is the point:
    ///
    /// - **a body** → a card in the extension's own `[type]` band, collapsed like the
    ///   rest;
    /// - **no body** → [`Custom::Empty`]: zero height, because the entry is legal and
    ///   says nothing. This is *not* a failure, and the caller logs it as such;
    /// - **a renderer the host does not have** → [`Custom::Unavailable`]: the same band,
    ///   with a one-line note that says the renderer is not available here. The note
    ///   names what happened in the reader's terms; the extension's internal error text
    ///   is never painted as if it were the message (pi's `[... renderer failed: {msg}]`
    ///   prints exactly that raw text, which at least one extension's stack trace would
    ///   turn into a wall of noise).
    #[must_use]
    pub fn custom(custom_type: &str, content: &str, details: Option<&str>) -> Custom {
        let kind = MetaKind::Custom(custom_type.to_string());
        if content.trim().is_empty() {
            return Custom::Empty;
        }
        let headline = match requested_renderer(details) {
            Some(renderer) => format!("this session's `{renderer}` renderer is not available here"),
            // No renderer asked for: the message's own first line is what a reader
            // scanning the fold needs to see.
            None => first_line(content),
        };
        Custom::Card(MetaCard {
            kind,
            headline,
            body: content.to_string(),
        })
    }
}

/// The skill block a prompt carries, when it carries one.
///
/// `/skill:name` submits `[skill {name} from {source}]\n{body}` (`lca-cli`'s
/// `commands.rs`), and the skills extension appends the same shape to matched turns.
/// The prefix is therefore the *record's own* marker - the log is append-only and this
/// is the only thing in it that says "this text is a skill's instructions" - so it is
/// parsed here, once, and both the live push and the replay go through
/// [`crate::transcript::Transcript::push_user`], which is what keeps the two views
/// from drifting.
///
/// Returns `(name, source, body)`; `source` may be empty after the ` from ` but the
/// separator itself is required, because it is what tells this marker apart from the
/// injection marker.
#[must_use]
pub fn skill_block(text: &str) -> Option<(&str, &str, &str)> {
    let (first, rest) = text.split_once('\n')?;
    let inner = first.strip_prefix("[skill ")?.strip_suffix(']')?;
    // ` from ` is required, not optional: without it the *injection* marker
    // (`[skill instructions]`, which `lca-tools::skills` appends to a matched turn)
    // would parse as a skill named `instructions`. The tree writes both shapes, and
    // they must not be confused for one another.
    let (name, source) = inner.split_once(" from ")?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let source = source.trim();
    Some((name, source, rest.trim_start_matches('\n')))
}

/// The three outcomes of an extension's custom entry (gh #393 gap 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Custom {
    /// A card with a body to show.
    Card(MetaCard),
    /// The entry says nothing. Zero height, by design.
    Empty,
    /// The entry asked for a renderer the host does not have; the card carries the
    /// note and the body, so nothing is lost.
    Unavailable(MetaCard),
}

/// The facts a compaction card is built from.
///
/// Replay reads them from `Record::Compaction`; the live path has only
/// `TurnEvent::CompactionEnded`'s `{reason, success}`, because `lca-ui` has no session
/// store to read the record from (gh #496's split, unchanged).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Compacted {
    /// The strategy that produced the summary (`llm`, `mechanical`, …). Empty on the
    /// live path, which carries a *reason* instead.
    pub strategy: String,
    /// The summary text. Empty on the live path.
    pub summary: String,
    /// First replaced record id, empty when unknown.
    pub replaced_from: String,
    /// Last replaced record id, empty when unknown.
    pub replaced_to: String,
    /// How many entries the summary stands in for, when known.
    pub replaced_count: Option<usize>,
    /// The context this compaction replaced, in tokens, when the record carries a
    /// usage for the summarisation call.
    pub tokens: Option<u64>,
    /// The live reason (`manual`/`threshold`/`overflow`), empty on replay.
    pub reason: String,
    /// Whether the compaction wrote a record. `false` is not a neutral fact: the
    /// context is unchanged, and the card must say so.
    pub success: bool,
    /// Whether this card is the live marker rather than a replayed record.
    pub live: bool,
}

impl Compacted {
    /// A card for a replayed `Record::Compaction`.
    #[must_use]
    pub fn replay(
        strategy: &str,
        summary: &str,
        replaced_from: &str,
        replaced_to: &str,
        replaced_count: Option<usize>,
        tokens: Option<u64>,
    ) -> Self {
        Self {
            strategy: strategy.to_string(),
            summary: summary.to_string(),
            replaced_from: replaced_from.to_string(),
            replaced_to: replaced_to.to_string(),
            replaced_count,
            tokens,
            reason: String::new(),
            success: true,
            live: false,
        }
    }

    /// A manually requested compaction, whose summary the caller holds.
    ///
    /// `/compact` runs the summary itself and has the text; the turn-driven path only
    /// sees `TurnEvent::CompactionEnded`. Both paint one card, and this is the
    /// constructor that carries the body for the manual one.
    #[must_use]
    pub fn manual(summary: &str) -> Self {
        Self {
            summary: summary.to_string(),
            reason: "manual".to_string(),
            success: true,
            live: true,
            ..Self::default()
        }
    }

    /// The live marker for a finished compaction.
    #[must_use]
    pub fn live(reason: &str, success: bool) -> Self {
        Self {
            reason: reason.to_string(),
            success,
            live: true,
            ..Self::default()
        }
    }

    /// The one-line headline: what happened, in the reader's words.
    ///
    /// Deliberately not the summary's first line - that is prose about the code, and
    /// it does not tell the reader that their context was rewritten.
    #[must_use]
    pub fn headline(&self) -> String {
        if self.live && !self.success {
            // A failure is not a compaction: nothing was rewritten.
            return format!(
                "compaction failed ({}) - the context is unchanged",
                self.reason
            );
        }
        let mut parts: Vec<String> = Vec::new();
        if self.live {
            parts.push(format!("summarised ({})", self.reason));
        } else {
            parts.push(compaction_headline(self.tokens, &self.strategy));
        }
        if let Some(count) = self.replaced_count {
            if count > 0 {
                parts.push(format!(
                    "{count} entr{} replaced",
                    if count == 1 { "y" } else { "ies" }
                ));
            }
        } else if !self.replaced_from.is_empty() && !self.replaced_to.is_empty() {
            // The record ids are what the log names; a reader who greps the session
            // file recognises them.
            parts.push(format!(
                "{}..{}",
                short_id(&self.replaced_from),
                short_id(&self.replaced_to)
            ));
        }
        parts.join(" · ")
    }
}

/// One muted cost line for a compaction or branch summary (gh #402), from the
/// call's own usage record: tokens billed, and the cost when the provider
/// reported a non-zero price.
///
/// `None` when the usage record is absent or says nothing (no tokens and no
/// cost), so an old log or a mechanical strategy adds no invented zero line.
#[must_use]
pub fn usage_cost_line(label: &str, usage: &lca_protocol::Usage) -> Option<String> {
    let tokens =
        usage.input + usage.output + usage.cache_read + usage.cache_write + usage.cache_write_1h;
    if tokens == 0 && usage.cost == 0.0 {
        return None;
    }
    let cost = if usage.cost > 0.0 {
        format!(" (~{})", lca_protocol::format_cost(usage.cost))
    } else {
        String::new()
    };
    Some(format!(
        "{label}: {} tokens billed{cost}",
        group_thousands(tokens)
    ))
}

/// The headline's first clause: pi's token sentence when the record knows the count,
/// this tree's verb when it does not.
///
/// pi writes `Compacted from {tokensBefore.toLocaleString()} tokens`
/// (`compaction-summary-message.ts`). `tokensBefore` is the context the summarisation
/// call read, which is exactly the figure a `Record::Compaction`'s `usage` carries -
/// so the count is available on the replay path whenever the strategy recorded a
/// usage, and absent for a mechanical strategy or an old record. Absent means absent:
/// the card falls back to the verb and names the range instead of inventing a figure.
#[must_use]
pub fn compaction_headline(tokens: Option<u64>, strategy: &str) -> String {
    let mut text = match tokens {
        Some(tokens) => format!("Compacted from {} tokens", group_thousands(tokens)),
        None if strategy.is_empty() => "summarised".to_string(),
        None => "summarised".to_string(),
    };
    if !strategy.is_empty() {
        text.push_str(" via ");
        text.push_str(strategy);
    }
    text
}

/// `128450` → `"128,450"`, deterministically.
///
/// Not `to_locale_string`: the transcript is a byte stream whose rows are compared in
/// tests and captured from real panes, and a figure that changes with the machine's
/// locale would make a frame depend on the environment. pi uses the locale form; this
/// tree keeps the grouping and fixes the separator, which is the part a reader needs
/// (a six-digit token count is unreadable without it) and the part that must not vary.
#[must_use]
pub fn group_thousands(tokens: u64) -> String {
    let digits = tokens.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The first non-empty line of a body, trimmed and bounded, or the empty string.
///
/// Used as a custom card's headline: the message's own opening sentence is what a
/// reader scanning the fold needs. Bounded so a one-line summary of a 200 kB message
/// cannot become a 200 kB row - the renderer wraps, but a `ps`-sized line is not a
/// headline.
fn first_line(body: &str) -> String {
    const MAX: usize = 120;
    let line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let mut out: String = line.chars().take(MAX).collect();
    if line.chars().count() > MAX {
        out.push('…');
    }
    out
}

/// The renderer a custom entry asked for, if it asked for one.
///
/// pi's `custom_message` carries extension metadata the renderer registry keys by
/// (`details`). This host has no extension renderers at all - the ABI has no transcript
/// component model (ADR-0003 gives extensions *regions*, not entries) - so any named
/// renderer is unavailable by construction, and the card says so instead of dropping
/// the message or pretending the metadata was the message.
fn requested_renderer(details: Option<&str>) -> Option<String> {
    let details = details?;
    let value: serde_json::Value = serde_json::from_str(details).ok()?;
    let name = value.get("renderer")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// A record id shortened to the part that actually distinguishes it.
///
/// A record id is `<13-digit ms>-<counter>-<entropy>`, so **every id in one session
/// shares its first thirteen characters** - the timestamp prefix. A head-truncation
/// therefore printed `17927858..17927858` for a range that spans four records, which is
/// a live-found defect: the card looked like it reported a range and reported nothing.
/// The distinguishing part is the counter/entropy tail, so that is what survives.
fn short_id(id: &str) -> &str {
    match id.rfind('-') {
        Some(_) => {
            let mut parts = id.rsplitn(3, '-');
            let _entropy = parts.next();
            let _counter = parts.next();
            match parts.next() {
                Some(rest) => &id[rest.len() + 1..],
                None => id,
            }
        }
        None => id,
    }
}

/// What a body's markdown render needs from the transcript.
///
/// Bundled rather than passed as three more arguments to a function that already takes
/// width, theme, keybindings and the sink (the same reason `render_assistant` carries
/// them individually but is allowed eight: this card's inputs are the *markdown*
/// pipeline's, and they travel together).
pub(super) struct MarkdownInputs<'a> {
    /// The fenced-code frame (gh #32).
    pub codeblock_border: CodeBlockBorder,
    /// Pre-parse transforms in registration order (gh #12).
    pub transformers: &'a [MarkdownTransformer],
    /// The live display tunables (gh #82).
    pub tuning: &'a crate::state::DisplayTuning,
}

/// Draw a meta card.
///
/// Collapsed, one content row in the `customMessageBg` band: `[label] headline (hint)`.
/// Expanded, a label row and then the headline in bold above the body's markdown - pi's
/// shape for all three of its cards. Rows are full-width band rows either way, so the
/// background is a solid rectangle and a click anywhere on it lands on the card.
pub(super) fn render_card(
    card: &MetaCard,
    expanded: bool,
    width: u16,
    theme: &Theme,
    keybindings: &KeybindingsManager,
    markdown: &MarkdownInputs<'_>,
    out: &mut Vec<String>,
) {
    let width = width as usize;
    let bg = theme.bg(Role::CustomMessageBg);
    let label = card.kind.label();
    // The hint rides **inline** with the headline, as pi writes it, and only when there
    // is something behind the fold.
    let hint = if card.has_body() {
        crate::transcript::render::paren_hint(
            theme,
            keybindings,
            "app.tools.expand",
            if expanded { "to collapse" } else { "to expand" },
        )
    } else {
        String::new()
    };
    out.push(band_row("", width, &bg));
    if expanded && card.has_body() {
        // pi's expanded shape: the label on its own row, then a heading, then the body.
        out.push(band_row(
            &format!(" {}", (theme.role_bold(Role::CustomMessageLabel))(&label)),
            width,
            &bg,
        ));
        let heading = format!("**{}**\n\n{}", card.headline, card.body);
        for line in render_body(&heading, width, theme, markdown) {
            out.push(band_row(&format!(" {line}"), width, &bg));
        }
    } else {
        // pi's collapsed shape: one row, label inline, headline, hint.
        let row = format!(
            " {} {}",
            (theme.role_bold(Role::CustomMessageLabel))(&label),
            (theme.role(Role::CustomMessageText))(&card.headline)
        );
        for line in wrap_text_with_ansi(&format!("{row}{hint}"), width.saturating_sub(1).max(1)) {
            out.push(band_row(&line, width, &bg));
        }
    }
    out.push(band_row("", width, &bg));
}

/// The body through the transcript's **existing** markdown path, coloured as custom
/// text and indented one column inside the band.
fn render_body(
    text: &str,
    width: usize,
    theme: &Theme,
    markdown: &MarkdownInputs<'_>,
) -> Vec<String> {
    let content = width.saturating_sub(3).max(1);
    let options = MarkdownOptions {
        padding_x: 0,
        padding_y: 0,
        link_mode: if lca_tui::engine::terminal::supports_hyperlinks() {
            LinkMode::Hyperlink
        } else {
            LinkMode::Inline
        },
        preserve_ordered_list_markers: true,
        preserve_backslash_escapes: true,
        render_latex: true,
        streaming: false,
        codeblock_border: markdown.codeblock_border,
        // A summary or a `SKILL.md` is prose, not a reasoning run: it goes through the
        // assistant message type so artefact transforms (mermaid) still apply, the same
        // way an answer's body does.
        message_type: MarkdownMessageType::Assistant,
        transformers: markdown.transformers.to_vec(),
        mermaid: MermaidMode::parse(&markdown.tuning.mermaid),
        code_indent: markdown.tuning.code_block_indent.clone(),
    };
    render_markdown(text, content, &theme.markdown(), &options)
        .into_iter()
        .map(|line| (theme.role(Role::CustomMessageText))(&line))
        .collect()
}

/// A full-width band row, padded and styled (the shape `render.rs` uses).
fn band_row(row: &str, width: usize, bg: &crate::theme::StyleFn) -> String {
    let pad = width.saturating_sub(visible_width(row));
    bg(&format!("{row}{}", " ".repeat(pad)))
}

#[cfg(test)]
#[path = "meta_card_tests.rs"]
mod tests;

impl crate::transcript::Transcript {
    /// A meta card's effective expansion (gh #393). `None` for anything that is not a
    /// meta card, and for a card with nothing behind the fold.
    ///
    /// The rule is the tool card's: the per-entry override when a click set one, else
    /// the transcript's global `tools_expanded` (Ctrl+O). One lifecycle, so Ctrl+O and a
    /// click cannot disagree about what "expanded" means.
    pub fn meta_card_expanded(&self, index: usize) -> Option<bool> {
        let Entry::Meta { card, expanded } = self.entries.get(index)? else {
            return None;
        };
        card.has_body()
            .then(|| expanded.unwrap_or(self.tools_expanded))
    }

    /// Toggle one meta card's expansion by entry index (gh #393's click path).
    pub fn toggle_entry_meta(&mut self, index: usize) -> bool {
        let global = self.tools_expanded;
        let Some(Entry::Meta { card, expanded }) = self.entries.get_mut(index) else {
            return false;
        };
        if !card.has_body() {
            return false;
        }
        let effective = expanded.unwrap_or(global);
        *expanded = Some(!effective);
        self.invalidate_cache();
        true
    }
}
