//! Rows for the folded meta cards (gh #393).
//!
//! Each row is a promise: a compaction, a branch summary, a skill invocation and an
//! extension's custom entry are all **one shape** - a label, a one-line claim, and a
//! body behind the fold - and the two shapes that paint nothing (a legal empty entry,
//! an unavailable renderer) are distinguishable.
//!
//! The "wall is measurably gone" row counts rows rather than characters, so it cannot
//! pass because a summary happened to be short.

use crate::theme::Theme;
use crate::transcript::{Entry, EntryHit, MetaCard, MetaKind, Transcript};

fn frame(transcript: &Transcript) -> String {
    transcript.render(100, &Theme::default()).join("\n")
}

fn coloured(transcript: &Transcript) -> Vec<String> {
    transcript.render(100, &Theme::colored())
}

/// Whether some row paints `text` with the bold channel open - pi's `**heading**`, which
/// the markdown pipeline turns into a style rather than leaving the asterisks in.
fn bold_heading(transcript: &Transcript, text: &str) -> bool {
    coloured(transcript)
        .iter()
        .any(|row| row.contains(text) && row.contains("\x1b[1m"))
}

/// A replayed compaction carrying `summary`, with optional facts.
fn replay_compaction(summary: &str, tokens: Option<u64>, count: Option<usize>) -> Transcript {
    let mut transcript = Transcript::default();
    transcript.replay_records(
        &[lca_protocol::Record::Compaction {
            v: 1,
            ts: 0,
            id: "c1".to_string(),
            parent: None,
            replaced_from: "u1".to_string(),
            replaced_to: "u2".to_string(),
            first_kept_id: String::new(),
            summary: summary.to_string(),
            strategy: "llm".to_string(),
            usage: tokens.map(|tokens| lca_protocol::Usage {
                input: tokens,
                ..lca_protocol::Usage::default()
            }),
            read_files: Vec::new(),
            modified_files: Vec::new(),
            system_prompt: None,
        }],
        None,
    );
    if let Some(count) = count {
        // The record's own count is not derivable here (the display view suppressed the
        // range), so a caller-supplied one is pushed directly - the path a live or
        // exporting caller takes.
        let mut known = Transcript::default();
        known.push_meta_card(MetaCard::compaction(&crate::transcript::Compacted::replay(
            "llm",
            summary,
            "u1",
            "u2",
            Some(count),
            tokens,
        )));
        return known;
    }
    transcript
}

// Verifies: gh #393 gap 1 - **a compaction is one collapsed row that names itself, its
// strategy, the range it replaced, and the grouped token count**, and the summary is
// not on screen until asked.
//
// The token figure is pi's own sentence (`compaction-summary-message.ts`: "Compacted
// from {tokensBefore.toLocaleString()} tokens"). The grouping is this tree's
// deterministic one - a frame must not change with the machine's locale.
#[test]
fn a_compaction_paints_as_one_collapsed_card_with_grouped_tokens() {
    let transcript = replay_compaction("THE-WHOLE-SUMMARY", Some(128_450), None);
    let text = frame(&transcript);
    assert!(
        text.contains("[compaction]"),
        "the card names itself:\n{text}"
    );
    assert!(
        text.contains("Compacted from 128,450 tokens"),
        "the grouped token count is the headline:\n{text}"
    );
    assert!(
        text.contains("via llm"),
        "and the strategy, when the record carries one:\n{text}"
    );
    assert!(
        text.contains("u1..u2"),
        "and the record range it replaced:\n{text}"
    );
    assert!(
        !text.contains("THE-WHOLE-SUMMARY"),
        "and NOT the summary until asked:\n{text}"
    );
    assert!(
        text.contains("expand"),
        "and a key that reveals it:\n{text}"
    );

    // One content row: a band row above, the claim, a band row below; the
    // usage record adds the muted cost line beneath (gh #402).
    let rows = transcript.render(100, &Theme::default()).len();
    assert_eq!(rows, 5, "a collapsed card plus its cost line:\n{text}");
    assert!(
        text.contains("Compaction: 128,450 tokens billed"),
        "the usage record's muted cost line is there:\n{text}"
    );
}

// Verifies: gh #393's grouping is a function of the number alone, with its own edges.
#[test]
fn the_token_grouping_is_deterministic_and_has_its_edges() {
    use crate::transcript::meta_card::{compaction_headline, group_thousands};
    for (n, want) in [
        (0u64, "0"),
        (7, "7"),
        (999, "999"),
        (1_000, "1,000"),
        (12_345, "12,345"),
        (128_450, "128,450"),
        (1_000_000, "1,000,000"),
        (18_446_744_073_709_551_615, "18,446,744,073,709,551,615"),
    ] {
        assert_eq!(group_thousands(n), want, "{n} groups as {want}");
    }
    assert_eq!(
        compaction_headline(Some(128_450), "llm"),
        "Compacted from 128,450 tokens via llm"
    );
    assert_eq!(
        compaction_headline(Some(1_000), ""),
        "Compacted from 1,000 tokens"
    );
    // No count in the record: the verb, and the strategy when it has one. The card
    // never invents a figure.
    assert_eq!(compaction_headline(None, "llm"), "summarised via llm");
    assert_eq!(compaction_headline(None, ""), "summarised");
}

// Verifies: gh #393 gap 4 - **Ctrl+O is the same global toggle the tool cards use.**
// One key, one meaning: a reader who expands the transcript's bodies gets the meta
// cards' too, and a card a click opened keeps its own state (the per-entry override
// wins, exactly as a tool card's does).
#[test]
fn ctrl_o_expands_every_meta_card_the_way_it_expands_tool_bodies() {
    let mut transcript = Transcript::default();
    transcript.push_meta_card(MetaCard::compaction(&crate::transcript::Compacted::replay(
        "llm",
        "FIRST-BODY",
        "a",
        "b",
        None,
        None,
    )));
    transcript.push_meta_card(MetaCard::branch("SECOND-BODY"));
    transcript.push_meta_card(MetaCard::skill("lean-build", "user", "SKILL-BODY"));

    assert!(!frame(&transcript).contains("FIRST-BODY"), "starts folded");
    // The same switch Ctrl+O flips (`chat_keys` calls this for `app.tools.expand`).
    transcript.toggle_tools_expanded();
    let opened = frame(&transcript);
    for body in ["FIRST-BODY", "SECOND-BODY", "SKILL-BODY"] {
        assert!(
            opened.contains(body),
            "one key expands every kind: {body} is missing\n{opened}"
        );
    }
    assert_eq!(transcript.meta_card_expanded(0), Some(true));

    // A click's own override survives the next global flip: the reader's choice about
    // *this* card is not overwritten by the machine-wide one.
    assert!(transcript.toggle_entry_meta(0), "the first card toggles");
    assert_eq!(transcript.meta_card_expanded(0), Some(false));
    assert_eq!(transcript.meta_card_expanded(1), Some(true));
    transcript.toggle_tools_expanded();
    assert_eq!(
        transcript.meta_card_expanded(0),
        Some(false),
        "the clicked card keeps its own state"
    );
    assert_eq!(
        transcript.meta_card_expanded(1),
        Some(false),
        "and the others follow the global switch back"
    );
}

// Verifies: gh #393 gap 4 - **a click anywhere on the card toggles it**, because the
// card is the thing being opened (pi's `MouseRegion` around the whole box).
#[test]
fn a_click_anywhere_on_a_meta_card_toggles_it() {
    let mut transcript = replay_compaction("THE-WHOLE-SUMMARY", None, None);
    let theme = Theme::default();
    // Every row of a three-row card is a hit: the band above, the claim, the band below.
    for row in 0..3 {
        assert_eq!(
            transcript.entry_at_row(100, &theme, row),
            Some(EntryHit::MetaCard(0)),
            "row {row} of the card is part of the target"
        );
    }
    assert!(transcript.toggle_entry_meta(0), "the card toggles");
    assert!(
        frame(&transcript).contains("THE-WHOLE-SUMMARY"),
        "and an expanded card reveals its body:\n{}",
        frame(&transcript)
    );
    // A card with nothing behind the fold refuses the click rather than opening onto
    // an empty body.
    let mut live = Transcript::default();
    live.push_meta_card(MetaCard::compaction(&crate::transcript::Compacted::live(
        "threshold",
        true,
    )));
    assert!(
        !live.toggle_entry_meta(0),
        "nothing to open, nothing toggles"
    );
    assert_eq!(live.meta_card_expanded(0), None);
}

// Verifies: gh #393 gap 2 - **a skill invocation is a card, not its `SKILL.md`.**
//
// Both views cross one seam (`push_user`), so the live submission and the replayed
// record paint the same card: the text the model reads is untouched, and the reader
// sees one line until they ask for the instructions.
#[test]
fn a_skill_invocation_paints_as_a_skill_card_not_its_markdown() {
    let submission = "[skill lean-build from user]\nTHE-SKILL-BODY-IN-MARKDOWN";
    for (view, mut transcript) in [
        ("live", {
            let mut t = Transcript::default();
            t.push_user(submission);
            t
        }),
        ("replay", {
            let mut t = Transcript::default();
            t.replay_records(
                &[lca_protocol::Record::User {
                    v: 1,
                    ts: 0,
                    id: "u1".to_string(),
                    parent: None,
                    content: submission.to_string(),
                    attachments: Vec::new(),
                    queue: None,
                }],
                None,
            );
            t
        }),
    ] {
        let text = frame(&transcript);
        assert!(
            text.contains("[skill]"),
            "{view} paints a skill card:\n{text}"
        );
        assert!(
            text.contains("lean-build"),
            "{view} names the skill:\n{text}"
        );
        assert!(
            !text.contains("THE-SKILL-BODY-IN-MARKDOWN"),
            "{view} does not dump the instructions:\n{text}"
        );
        assert!(
            !text.contains("›"),
            "{view} is a card, not a user bubble:\n{text}"
        );
        assert!(
            transcript.toggle_entry_meta(0),
            "{view}: the instructions are reachable"
        );
        let opened = frame(&transcript);
        assert!(
            opened.contains("THE-SKILL-BODY-IN-MARKDOWN"),
            "{view}: expanded shows the body:\n{opened}"
        );
        assert!(
            bold_heading(&transcript, "lean-build"),
            "{view}: and the headline is the bold heading pi draws, not the literal markdown"
        );
    }
}

// Verifies: the skill classifier accepts only the record's own marker, so an ordinary
// prompt that happens to mention a skill stays a user message.
#[test]
fn only_the_skill_marker_becomes_a_card() {
    use crate::transcript::meta_card::skill_block;
    assert_eq!(
        skill_block("[skill lean-build from user]\nbody\n\nand my args"),
        Some(("lean-build", "user", "body\n\nand my args"))
    );
    // The injection marker is a *different* line, and never an entry.
    assert_eq!(skill_block("[skill instructions]\nsome body"), None);
    assert_eq!(skill_block("[skill ]\nbody"), None);
    assert_eq!(skill_block("please use [skill lean-build from user]"), None);
    assert_eq!(skill_block("no marker at all"), None);
    let mut plain = Transcript::default();
    plain.push_user("please use the lean-build skill");
    assert!(matches!(plain.entries().first(), Some(Entry::User(_))));
}

// Verifies: gh #393 gap 2 - **a branch summary gets the same treatment.** Before this
// it rendered *nowhere*: it fell into `replay_records`' `_ => {}` arm, so a resumed
// fork silently lost the text that explained the branch.
#[test]
fn a_branch_switch_paints_as_a_branch_card() {
    let mut transcript = Transcript::default();
    transcript.replay_records(
        &[lca_protocol::Record::BranchSummary {
            v: 1,
            ts: 0,
            id: "b1".to_string(),
            parent: None,
            from_id: None,
            summary: "WHAT-THE-BRANCH-LEARNED".to_string(),
            usage: None,
        }],
        None,
    );
    let text = frame(&transcript);
    assert!(
        text.contains("[branch]"),
        "the label distinguishes it from a compaction without colour:\n{text}"
    );
    assert!(text.contains("Branch summary"), "{text}");
    assert!(
        !text.contains("WHAT-THE-BRANCH-LEARNED"),
        "and it starts folded:\n{text}"
    );
    assert!(transcript.toggle_entry_meta(0), "reachable");
    let opened = frame(&transcript);
    assert!(opened.contains("WHAT-THE-BRANCH-LEARNED"), "{opened}");
    assert!(
        bold_heading(&transcript, "Branch summary"),
        "pi's bold heading, through the markdown path: the markdown's `**` is a style, \
         not text"
    );
}

/// A replayed custom entry with `content` and optional `details`.
fn custom_entry(content: &str, details: Option<&str>) -> Transcript {
    let mut transcript = Transcript::default();
    transcript.replay_records(
        &[lca_protocol::Record::CustomMessage {
            v: 1,
            ts: 0,
            id: "x1".to_string(),
            parent: None,
            custom_type: "mcp".to_string(),
            content: content.to_string(),
            display: true,
            details: details.map(str::to_string),
        }],
        None,
    );
    transcript
}

// Verifies: gh #393 gap 3 - **an extension's entry whose renderer this host does not
// have falls back to its own `[type]` band, with a note that says what happened.**
//
// The note names the situation in the reader's terms and never prints the extension's
// internal error text as if it were the message - pi's `[... renderer failed: {msg}]`
// is a stack trace in a band when the renderer throws.
#[test]
fn a_custom_entry_whose_renderer_fails_falls_back_to_the_type_band() {
    let mut transcript = custom_entry(
        "THE-EXTENSION-MESSAGE",
        Some(r#"{"renderer":"fancy-card","state":{"x":1}}"#),
    );
    let text = frame(&transcript);
    assert!(
        text.contains("[mcp]"),
        "the entry keeps its type band:\n{text}"
    );
    assert!(
        text.contains("`fancy-card` renderer is not available"),
        "and says which renderer, in the reader's words:\n{text}"
    );
    assert!(
        !text.contains("renderer failed"),
        "and does not print the extension's internal error text:\n{text}"
    );
    assert!(
        transcript.toggle_entry_meta(0),
        "the message is still reachable, so nothing is lost"
    );
    assert!(
        frame(&transcript).contains("THE-EXTENSION-MESSAGE"),
        "expanded shows the body:\n{}",
        frame(&transcript)
    );
}

// Verifies: gh #393 gap 3 - **an empty custom entry is legal and silent.** Zero height,
// not a fallback band: "the extension said nothing" and "the extension's renderer
// failed" must not paint the same shape, and the log is where they differ.
#[test]
fn a_custom_entry_whose_renderer_is_empty_renders_zero_height() {
    for content in ["", "   ", "\n\n\t\n"] {
        let mut transcript = Transcript::default();
        transcript.replay_records(
            &[lca_protocol::Record::CustomMessage {
                v: 1,
                ts: 0,
                id: "x1".to_string(),
                parent: None,
                custom_type: "mcp".to_string(),
                content: content.to_string(),
                display: true,
                details: None,
            }],
            None,
        );
        assert!(
            transcript.entries().is_empty(),
            "nothing is appended for {content:?}: there is nothing to paint or open"
        );
        assert_eq!(
            transcript.render(100, &Theme::default()).len(),
            0,
            "zero height for {content:?}"
        );
        assert!(!frame(&transcript).contains("[mcp]"));
    }
    // The failing shape, by contrast, paints: one band row, the claim row, one band row.
    let failing = custom_entry("BODY", Some(r#"{"renderer":"gone"}"#));
    assert_eq!(failing.render(100, &Theme::default()).len(), 3);
}

// Verifies: a custom entry that asked for **no** renderer is a plain card in its own
// type band, and the message's own first line is the claim - not the metadata.
#[test]
fn a_custom_entry_without_a_renderer_shows_its_own_first_line() {
    let mut transcript = custom_entry("First line of the message\nsecond line", None);
    let text = frame(&transcript);
    assert!(text.contains("[mcp]"), "{text}");
    assert!(
        text.contains("First line of the message"),
        "the claim is the message's own opening:\n{text}"
    );
    assert!(
        !text.contains("second line"),
        "and the rest waits behind the fold:\n{text}"
    );
    assert!(transcript.toggle_entry_meta(0));
    assert!(frame(&transcript).contains("second line"));
}

// Verifies: gh #393's replay half - **a resumed session rebuilds the same card.**
//
// The live marker and the replayed record share their collapsed shape (`#496`'s rule,
// unchanged by this cycle); the replayed one carries the body, so it is the one that can
// be expanded.
#[test]
fn a_replayed_compaction_paints_the_same_collapsed_card() {
    let replay_frame = frame(&replay_compaction("S", Some(9_500), None));
    let mut live = Transcript::default();
    live.push_meta_card(MetaCard::compaction(&crate::transcript::Compacted::live(
        "threshold",
        true,
    )));
    let live_frame = frame(&live);

    for (name, text, max) in [
        ("replay", &replay_frame, 5usize),
        ("live", &live_frame, 4usize),
    ] {
        assert!(
            text.contains("[compaction]"),
            "{name} names itself:\n{text}"
        );
        let rows = text.lines().count();
        assert!(
            rows <= max,
            "{name} is a collapsed card, {rows} rows:\n{text}"
        );
    }
    assert!(
        replay_frame.contains("Compaction: 9,500 tokens billed"),
        "the resumed card carries the same cost line (gh #402): {replay_frame}"
    );
    assert!(
        live_frame.contains("summarised (threshold)"),
        "{live_frame}"
    );
    assert_eq!(
        replay_compaction("S", None, None).meta_card_expanded(0),
        Some(false)
    );
    assert_eq!(
        live.meta_card_expanded(0),
        None,
        "a live marker has no body"
    );
}

// Verifies: gh #393 + #496 - **a failed compaction is not rendered as a success, and
// has nothing to expand.** `success: false` means no record was written and the context
// is exactly as it was, so the card says so and offers no key it cannot honour.
#[test]
fn a_failed_live_compaction_says_the_context_is_unchanged_and_offers_no_key() {
    let mut transcript = Transcript::default();
    transcript.push_meta_card(MetaCard::compaction(&crate::transcript::Compacted::live(
        "manual", false,
    )));
    let text = frame(&transcript);
    assert!(text.contains("compaction failed"), "{text}");
    assert!(
        text.contains("the context is unchanged"),
        "the failure states the consequence:\n{text}"
    );
    assert!(
        !text.contains("expand"),
        "there is no summary to reveal, so no key is advertised:\n{text}"
    );
    assert_eq!(transcript.meta_card_expanded(0), None);
    assert!(!transcript.toggle_entry_meta(0), "so a click does nothing");
}

// Verifies: gh #393 design point 4 - **collapsed is not gone.** A reader who never
// expands still learns the counts, so "collapsed" cannot become "silently discarded".
#[test]
fn a_card_with_a_count_names_the_entries_it_replaced() {
    let text = frame(&replay_compaction("S", None, Some(12)));
    assert!(text.contains("12 entries replaced"), "{text}");
    // Singular is not "1 entries".
    let one = frame(&replay_compaction("S", None, Some(1)));
    assert!(one.contains("1 entry replaced"), "{one}");
}

// Verifies: gh #393 design point 3 - **an expanded card survives a streaming delta.**
// The reader expanded *this* summary; the assistant writing more text must not fold it
// back up under them. A redraw is not a reset.
#[test]
fn an_expanded_card_stays_expanded_across_a_streaming_delta() {
    let mut transcript = replay_compaction("THE-WHOLE-SUMMARY", None, None);
    transcript.toggle_entry_meta(0);
    assert!(frame(&transcript).contains("THE-WHOLE-SUMMARY"));
    transcript.append_text("more answer text");
    assert!(
        frame(&transcript).contains("THE-WHOLE-SUMMARY"),
        "a delta after the card does not fold it:\n{}",
        frame(&transcript)
    );
}

// Verifies: a *new* card arrives folded even when an older one is open - the reader's
// expansion belongs to the card they opened.
#[test]
fn a_new_card_arrives_folded_even_if_an_older_one_is_expanded() {
    let mut transcript = replay_compaction("OLD-SUMMARY", None, None);
    transcript.toggle_entry_meta(0);
    transcript.push_meta_card(MetaCard::branch("NEW-SUMMARY"));
    let text = frame(&transcript);
    assert!(text.contains("OLD-SUMMARY"), "the opened one stays open");
    assert!(
        !text.contains("NEW-SUMMARY"),
        "the new one is folded:\n{text}"
    );
}

// Verifies: gh #393 - **the wall is measurably gone.** One card adds a fixed number of
// rows however long its body is, so ten compactions cost ten cards rather than ten walls.
// The baseline is what the old `Entry::Raw` shape would have painted for the same text,
// so the comparison cannot drift from the fix.
#[test]
fn several_compactions_stay_readable_because_the_summary_no_longer_expands() {
    let summary: String = (1..=40)
        .map(|n| format!("line {n} of the summary\n"))
        .collect();
    let mut transcript = Transcript::default();
    for _ in 0..10 {
        transcript.push_meta_card(MetaCard::compaction(&crate::transcript::Compacted::replay(
            "llm", &summary, "a", "b", None, None,
        )));
    }
    let after = transcript.render(100, &Theme::default()).len();
    let mut baseline = Transcript::default();
    for _ in 0..10 {
        baseline.push_raw(format!("[compaction] {summary} (via llm)"));
    }
    let before = baseline.render(100, &Theme::default()).len();
    assert!(
        after * 4 < before,
        "ten folded cards ({after} rows) are far fewer than ten expanded summaries ({before} rows)"
    );
    let one = Transcript::default();
    let rows = {
        let mut t = one;
        t.push_meta_card(MetaCard::compaction(&crate::transcript::Compacted::replay(
            "llm", &summary, "a", "b", None, None,
        )));
        t.render(100, &Theme::default()).len()
    };
    assert!(rows <= 5, "a folded card is a handful of rows, got {rows}");
}

// Verifies: the entry is a typed card, not a pre-rendered string - which is why the
// reader can expand it at all.
#[test]
fn a_meta_card_is_a_typed_entry_not_a_raw_string() {
    let entries = replay_compaction("S", None, None);
    let entries = entries.entries();
    assert!(
        entries
            .iter()
            .any(|entry| matches!(entry, Entry::Meta { .. })),
        "the record becomes a typed entry"
    );
    assert!(
        !entries
            .iter()
            .any(|entry| matches!(entry, Entry::Raw(text) if text.contains("[compaction]"))),
        "not a pre-rendered raw line"
    );
}

// Verifies: a live-found defect - **the range must distinguish the records it names.**
// Record ids share their thirteen-character timestamp prefix, so truncating from the
// head printed `17927858..17927858` for a range spanning four records.
#[test]
fn the_record_range_distinguishes_ids_that_share_a_timestamp_prefix() {
    let from = "1792785803400-00000002-430c";
    let to = "1792785803400-00000009-430c";
    let mut transcript = Transcript::default();
    transcript.push_meta_card(MetaCard::compaction(&crate::transcript::Compacted::replay(
        "llm", "S", from, to, None, None,
    )));
    let text = frame(&transcript);
    let range = text
        .split(" · ")
        .find(|part| part.contains(".."))
        .unwrap_or_else(|| panic!("the card reports a range:\n{text}"));
    let (left, right) = range.trim().split_once("..").expect("a range");
    assert_ne!(left, right, "the two ends must differ:\n{text}");
    assert!(
        text.contains("00000002") && text.contains("00000009"),
        "the distinguishing counter survives:\n{text}"
    );
    assert!(
        MetaCard::compaction(&crate::transcript::Compacted::replay(
            "llm", "S", "plain", "plain", None, None
        ))
        .headline
        .contains("plain"),
        "a single-group id survives whole"
    );
}

// Verifies: this tree's per-channel rule (R1) - **a band row never carries an
// all-channel reset.** Each row opens on the band's background and closes only that
// channel (`49m`), so a row inside the card cannot make the band transparent for the
// rest of its width, and a nested colour closes its own channel (`39m`) instead.
#[test]
fn the_meta_card_band_carries_no_all_channel_reset() {
    let mut transcript = replay_compaction(
        "A summary with `code` and **bold** text\n\n- a list item",
        None,
        None,
    );
    transcript.toggle_entry_meta(0);
    let rows = coloured(&transcript);
    assert!(!rows.is_empty(), "the card paints");
    for (index, row) in rows.iter().enumerate() {
        assert!(
            !row.contains("\x1b[0m"),
            "row {index} carries no all-channel reset: {row:?}"
        );
        assert!(
            row.ends_with("\x1b[49m"),
            "row {index} closes the background channel, not the frame: {row:?}"
        );
        assert!(
            row.starts_with("\x1b[48;2;"),
            "row {index} opens on the band's background so padding is part of the block: {row:?}"
        );
    }
}

// Verifies: the kind is what distinguishes the cards without colour (NFR-28) - the
// label's *text* names the kind, and an extension's type is its own.
#[test]
fn every_kind_carries_a_distinct_text_label() {
    assert_eq!(MetaKind::Compaction.label(), "[compaction]");
    assert_eq!(MetaKind::Branch.label(), "[branch]");
    assert_eq!(MetaKind::Skill.label(), "[skill]");
    assert_eq!(MetaKind::Custom("mcp".into()).label(), "[mcp]");
    // A record that says nothing about its type still gets a line the reader can act on.
    assert_eq!(MetaKind::Custom(String::new()).label(), "[message]");
    assert_eq!(MetaKind::Custom("  ".into()).label(), "[message]");
}
