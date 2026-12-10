//! Transcript tests: every rendering and state contract, kept with the
//! module they assert (`#[cfg(test)] mod tests` in `mod.rs`).

use super::*;
use lca_tui::engine::text::strip_terminal_sequences;

/// The expand hint as the current platform renders it (`ctrl+o to expand`, and
/// `option+t to expand` for an `alt` binding on macOS).
fn expand_hint() -> String {
    format!(
        "{} to expand",
        lca_tui::engine::keybindings::KeybindingsManager::new().display_keys("app.tools.expand")
    )
}

fn plain() -> Theme {
    Theme::plain()
}

fn strip(lines: &[String]) -> Vec<String> {
    lines.iter().map(|l| strip_terminal_sequences(l)).collect()
}

#[test]
fn user_prompts_render_with_a_marker() {
    let mut t = Transcript::new();
    t.push_user("hello there");
    let out = strip(&t.render(40, &plain()));
    let row = out
        .iter()
        .find(|l| l.contains("› "))
        .expect("the marker row");
    assert!(row.contains("hello there"), "{out:?}");
}

// Verifies: R3 - a fenced block in a real answer carries the syntax
// roles pi's palette defines: comment, keyword, and string are three
// different colors inside one block.
#[test]
fn a_fenced_rust_block_carries_the_syntax_roles() {
    let theme = Theme::colored();
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_text("```rust\n// hi\nfn main() { let s = \"x\"; }\n```");
    t.finish_assistant();
    let joined = t.render(80, &theme).join("\n");
    // syntaxComment #6a9955, syntaxKeyword #569cd6, syntaxString #ce9178
    assert!(joined.contains("38;2;106;153;85"), "comment: {joined}");
    assert!(joined.contains("38;2;86;156;214"), "keyword: {joined}");
    assert!(joined.contains("38;2;206;145;120"), "string: {joined}");
    assert!(
        joined.contains("38;2;220;220;170"),
        "`main(` is a function: {joined}"
    );
}

// Verifies: FR-UI-22 - the key toggles the newest run that has
// reasoning, not merely the newest assistant message: a tool report
// after a thinking run must not swallow the key while a
// `ctrl+t to expand` marker is on screen.
#[test]
fn the_thinking_toggle_skips_a_run_without_reasoning() {
    let mut t = Transcript::new();
    t.append_reasoning("one\ntwo\nthree\nfour");
    t.append_text("the answer");
    t.finish_assistant();
    // A later assistant message with no reasoning of its own.
    t.append_text("just a tool report");
    t.finish_assistant();

    let before = strip(&t.render(60, &plain()));
    assert!(
        before.iter().any(|l| l.contains("+1 lines")),
        "the snippet is collapsed: {before:?}"
    );
    t.toggle_thinking_expanded();
    let after = strip(&t.render(60, &plain()));
    assert!(
        after.iter().any(|l| l.contains("four")),
        "the run with reasoning expanded: {after:?}"
    );
    assert!(
        !after.iter().any(|l| l.contains("+1 lines")),
        "the marker is gone: {after:?}"
    );
    // And once there is no reasoning anywhere, the key is a no-op.
    let mut empty = Transcript::new();
    empty.append_text("no thinking here");
    empty.finish_assistant();
    let before = empty.render(60, &plain());
    empty.toggle_thinking_expanded();
    assert_eq!(
        empty.render(60, &plain()),
        before,
        "no reasoning, nothing to expand"
    );
}

// Verifies: cycle 9 - a heading reaches the transcript in `mdHeading`
// (it used to come out in the body color, because the markdown bold
// carried a color of its own), and a blockquote paints its text in
// `mdQuote` + italic instead of coloring only the border glyph.
#[test]
fn headings_and_quotes_carry_their_roles() {
    let theme = Theme::colored();
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_text("## Title\n\n> quoted");
    t.finish_assistant();
    let rows = t.render(60, &theme);
    let joined = rows.join("\n");
    assert!(
        joined.contains("38;2;240;198;116"),
        "mdHeading #f0c674 on the heading: {joined}"
    );
    let quote = rows
        .iter()
        .find(|l| l.contains('\u{2502}'))
        .expect("the quote border row");
    assert!(
        quote.contains("\x1b[3m"),
        "the quote's text is italic: {quote:?}"
    );
    assert!(
        quote.matches("38;2;128;128;128").count() >= 1,
        "the quote text is mdQuote-colored: {quote:?}"
    );
}

// Verifies: gh #9 / EFG-016 (the diff card) - an `edit` result's
// structured diff renders inside the tool card: `-` rows in
// `toolDiffRemoved`, `+` rows in `toolDiffAdded` and context rows in
// `toolDiffContext`, all inside the state band every card already wears
// (raw SGR, cycle-9 style).
//
// **Gh #392 slice A changed the row shape this row reads**: the `-`/`+` marker is now
// followed by a dim line-number gutter (`- 2 fn b() {}`), and the `@@`/`---`/`+++` chrome
// is no longer rendered at all rather than painted as context. The colour assertions are
// unchanged - the roles are the same three - and the needles follow the row, with the
// gutter's own number asserted so the change is visible in the test rather than implied.
#[test]
fn an_edit_result_renders_as_a_diff_card_in_the_two_diff_roles() {
    let theme = Theme::colored();
    let mut t = Transcript::new();
    t.start_tool("edit", r#"{"path":"src/main.rs"}"#);
    t.finish_tool_with_diff(
        ToolStatus::Ok,
        Some("Successfully replaced 1 block(s) in src/main.rs.".into()),
        Some(
            "--- src/main.rs\n+++ src/main.rs\n@@ -1,3 +1,3 @@\n fn a() {}\n-fn b() {}\n+fn bb() {}\n fn c() {}\n"
                .to_string(),
        ),
    );
    let rows = t.render(80, &theme);

    let shown = |row: &&String| lca_tui::engine::text::strip_terminal_sequences(row);
    let removed = rows
        .iter()
        .find(|row| shown(row).contains("- 2 fn b() {}"))
        .expect("the removed line is rendered, with its old-side line number");
    assert!(
        removed.contains("38;2;204;102;102"),
        "removed lines carry toolDiffRemoved (#cc6666): {removed:?}"
    );
    let added = rows
        .iter()
        .find(|row| shown(row).contains("+ 2 fn bb() {}"))
        .expect("the added line is rendered, with its new-side line number");
    assert!(
        added.contains("38;2;181;189;104"),
        "added lines carry toolDiffAdded (#b5bd68): {added:?}"
    );
    let context = rows
        .iter()
        .find(|row| shown(row).contains("  1 fn a() {}"))
        .expect("the context line is rendered, with a blank marker and its number");
    assert!(
        context.contains("38;2;128;128;128"),
        "context carries toolDiffContext (#808080): {context:?}"
    );
    // Gh #392 slice A replaced the old "the hunk header is context too" clause: the
    // chrome is **gone**, which is the stronger claim and the one the issue asks for. The
    // gutter is what a reader gets instead - a number per row, never `@@`.
    assert!(
        !rows.iter().any(|row| {
            let text = lca_tui::engine::text::strip_terminal_sequences(row);
            text.contains("@@")
                || text.contains("--- src/main.rs")
                || text.contains("+++ src/main.rs")
        }),
        "no hunk or file chrome is rendered: {rows:?}"
    );
    // The card is still a tool card: the state band frames it.
    let strip = |row: &str| lca_tui::engine::text::strip_terminal_sequences(row);
    assert!(
        strip(&rows[0]).trim().is_empty(),
        "blank band above: {rows:?}"
    );
    assert!(
        strip(rows.last().expect("rows")).trim().is_empty(),
        "blank band below: {rows:?}"
    );
    let header = rows
        .iter()
        .find(|row| strip(row).trim_start().starts_with("> "))
        .expect("the title row");
    assert!(
        header.contains("edit"),
        "the title row names the tool: {header:?}"
    );
}

// Verifies: gh #9 / EFG-016 (the diff card) - a long diff collapses to
// the usual preview with the expand hint, and expanding shows the rest.
#[test]
fn a_long_diff_truncates_with_the_usual_more_lines_hint() {
    let theme = Theme::colored();
    let diff = format!(
        "--- big.txt\n+++ big.txt\n@@ -1,40 +1,40 @@\n{}",
        (0..20)
            .map(|i| format!("-old {i}\n+new {i}\n"))
            .collect::<String>()
    );
    let mut t = Transcript::new();
    t.start_tool("edit", r#"{"path":"big.txt"}"#);
    t.finish_tool_with_diff(
        ToolStatus::Ok,
        Some("Successfully replaced 20 block(s) in big.txt.".into()),
        Some(diff.clone()),
    );
    let rows = t.render(80, &theme);
    let joined = rows.join("\n");
    assert!(
        joined.contains("more lines") && joined.contains("to expand"),
        "the collapse names what is hidden: {joined}"
    );
    assert!(
        joined.contains(
            &lca_tui::engine::keybindings::KeybindingsManager::new()
                .display_keys("app.tools.expand")
        ),
        "and the key that shows it: {joined}"
    );
    // Gh #392 slice A: the marker is followed by the line-number gutter, so the needle is
    // the body text rather than the marker-glued form the old row used - and it is read off
    // the **stripped** row, because these `-old N`/`+new N` pairs are 1↔1 replacements and
    // slice B therefore paints the changed word in inverse *inside* the body (`\x1b[7mnew\x1b[27m 0`),
    // which breaks a raw `"new "` needle.
    let plain: Vec<String> = rows
        .iter()
        .map(|row| lca_tui::engine::text::strip_terminal_sequences(row))
        .collect();
    let collapsed = plain.iter().filter(|row| row.contains("new ")).count();
    assert!(
        collapsed > 0 && collapsed < 20,
        "a bounded preview, not the whole diff: {collapsed} rows"
    );

    // Ctrl+O expands to every line.
    t.toggle_tools_expanded();
    let muted = t
        .render(80, &theme)
        .into_iter()
        .map(|row| lca_tui::engine::text::strip_terminal_sequences(&row))
        .collect::<Vec<_>>()
        .join("\n");
    let shown = muted.matches("new 19").count();
    assert!(shown == 1, "expanded shows the last line: {muted}");
}

// Verifies: R1 - "Tool name/args lines get the roles pi gives them",
// read off pi's own renderers: the name is `toolTitle` **plus bold**
// (`renderers/read.ts`, `tool-execution.ts`), a path argument is
// `accent` (`renderToolPath`), a shell command rides inside the bold
// title (`renderers/bash.ts` `formatShellCall`), an unknown tool's
// JSON arguments stay plain, and the editor's `!` run titles itself in
// `bashMode` the way pi's `BashExecutionComponent` does.
#[test]
fn tool_card_titles_and_arguments_carry_the_roles_pi_gives() {
    let theme = Theme::colored();
    // Match on the stripped row: the marker is styled, so "> " is not
    // contiguous in the raw bytes.
    let header_of = |t: &Transcript| {
        t.render(80, &theme)
            .into_iter()
            .find(|row| strip_terminal_sequences(row).trim_start().starts_with("> "))
            .expect("the card header row")
    };

    // read: bold toolTitle name, accent path, plain status text.
    let mut t = Transcript::new();
    t.start_tool("read", r#"{"path":"src/main.rs"}"#);
    t.finish_tool(ToolStatus::Ok, Some("1  fn main() {}".into()));
    let header = header_of(&t);
    assert!(
        header.contains("\x1b[1;38;2;212;212;212mread\x1b[22;39m"),
        "the name is toolTitle + bold: {header:?}"
    );
    // Derived from the palette, not pinned: the accent is calibrated (gh #387
    // gap 3), so a literal here would need editing whenever it moves.
    let accent = theme.role(crate::theme::Role::Accent)("src/main.rs");
    assert!(
        header.contains(&accent),
        "the path argument is accent ({accent:?}): {header:?}"
    );

    // A model-requested shell call: name and command in one bold title.
    let mut t = Transcript::new();
    t.start_tool("shell", r#"{"command":"ls -la"}"#);
    t.finish_tool(ToolStatus::Ok, Some("total 0".into()));
    let header = header_of(&t);
    assert!(
        header.contains("\x1b[1;38;2;212;212;212mshell ls -la\x1b[22;39m"),
        "the command rides in the bold title: {header:?}"
    );

    // The editor's own `!` run: bashMode, bold (pi's bash component), and
    // gh #391 gap 3 gives it the `!` marker the user typed so the plain
    // theme can tell it from `!!` (NFR-28).
    let mut t = Transcript::new();
    t.start_manual_tool("bash", r#"{"command":"ls -la"}"#);
    t.finish_tool(ToolStatus::Ok, Some("total 0".into()));
    let header = header_of(&t);
    assert!(
        header.contains("\x1b[1;38;2;181;189;104m!bash ls -la\x1b[22;39m"),
        "the editor's run titles itself in bashMode with its `!`: {header:?}"
    );

    // An unknown tool: bold name, plain arguments in the fallback grammar.
    //
    // **Gh #392 slice C changed what this row reads, and this is the deliberate change**: the
    // card used to print the raw argument JSON here, which is the defect the issue files (a
    // 400-character blob on a collapsed row). It now prints `key="value"` pairs, unstyled -
    // the roles are still the claim under test, the text is the grammar's.
    let mut t = Transcript::new();
    t.start_tool("frobnicate", r#"{"target":"x"}"#);
    t.finish_tool(ToolStatus::Ok, Some("ok".into()));
    let header = header_of(&t);
    assert!(
        header.contains("\x1b[1;38;2;212;212;212mfrobnicate\x1b[22;39m"),
        "the name is still toolTitle + bold: {header:?}"
    );
    assert!(
        header.contains(r#"target="x""#),
        "an unknown tool's arguments read as `key=\"value\"` pairs: {header:?}"
    );
    assert!(
        !header.contains(r#"{"target":"x"}"#),
        "and the raw JSON blob is gone - that is gh #392 gap 8, not a regression: {header:?}"
    );
}

// Verifies: R1 - the user prompt renders as a full-width
// `userMessageBg` band: every row painted on the background role, each
// exactly the render width, with the marker row inside it.
#[test]
fn the_user_message_is_a_full_width_band() {
    let theme = Theme::colored();
    let width = 40usize;
    let mut t = Transcript::new();
    t.push_user("hello there");
    let rows = t.render(width as u16, &theme);
    let bg = "\x1b[48;2;52;53;65m"; // #343541, pi's dark `userMessageBg`
    assert!(
        rows.iter().all(|r| r.contains(bg)),
        "every band row is on the user background: {rows:?}"
    );
    for row in &rows {
        assert_eq!(
            lca_tui::engine::text::visible_width(row),
            width,
            "the band fills the row: {row:?}"
        );
    }
    assert!(
        rows.iter()
            .any(|r| r.contains("› ") && r.contains("hello there")),
        "the marker sits inside the band: {rows:?}"
    );
    assert!(
        rows.iter().all(|r| r.ends_with("\x1b[49m")),
        "the band closes its own channel, so the row beside it is clean"
    );
    // Assistant text stays on the default background (pi's choice -
    // the contrast is the point).
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_text("an answer");
    t.finish_assistant();
    assert!(
        t.render(width as u16, &theme)
            .iter()
            .all(|r| !r.contains(bg)),
        "assistant text is not banded"
    );
}

// Verifies: R1 - a tool card's background is its state: pending while
// the call is in flight, the quiet success tint when it settled, the
// error tint when it did not (pi's `updateDisplay`).
#[test]
fn tool_cards_carry_the_states_background() {
    let theme = Theme::colored();
    let paint = |status: ToolStatus, result: Option<&str>| {
        let mut t = Transcript::new();
        t.start_tool("read", r#"{"path":"a.rs"}"#);
        t.finish_tool(status, result.map(str::to_string));
        t.render(60, &theme)
    };
    let pending = paint(ToolStatus::Running, Some("partial"));
    let ok = paint(ToolStatus::Ok, Some("done"));
    let failed = paint(ToolStatus::Error, Some("boom"));
    let refused = paint(ToolStatus::Denied, Some("denied"));
    // #282832, #283228, #3c2828
    for (rows, expected) in [
        (&pending, "\x1b[48;2;40;40;50m"),
        (&ok, "\x1b[48;2;40;50;40m"),
        (&failed, "\x1b[48;2;60;40;40m"),
        (&refused, "\x1b[48;2;60;40;40m"),
    ] {
        assert!(
            rows.iter().all(|r| r.contains(expected)),
            "every card row carries {expected}: {rows:?}"
        );
        assert!(
            rows.iter()
                .all(|r| { lca_tui::engine::text::visible_width(r) == 60 }),
            "the card fills each row: {rows:?}"
        );
    }
    assert!(
        pending.iter().any(|r| r.contains("…")),
        "the pending state carries its own symbol, not just a color (NFR-28): {pending:?}"
    );
    assert!(ok.iter().any(|r| r.contains("ok")), "{ok:?}");
    assert!(failed.iter().any(|r| r.contains("error")), "{failed:?}");
    assert!(
        refused.iter().any(|r| r.contains("denied")),
        "a refusal names itself: {refused:?}"
    );
}

// Verifies: FR-UI-5 - the plain theme paints no background at all, so
// an 80-column colorless terminal reads the same bands as text.
#[test]
fn the_plain_theme_paints_no_band() {
    let mut t = Transcript::new();
    t.push_user("hi");
    t.start_tool("read", r#"{"path":"a.rs"}"#);
    t.finish_tool(ToolStatus::Ok, Some("ok".into()));
    let rows = strip(&t.render(50, &plain()));
    assert!(rows.iter().any(|r| r.contains("› hi")), "{rows:?}");
    assert!(rows.iter().any(|r| r.contains("> read")), "{rows:?}");
    let raw = t.render(50, &plain());
    assert!(
        raw.iter().all(|r| !r.contains('\x1b')),
        "the plain theme emits no SGR at all: {raw:?}"
    );
}

#[test]
fn assistant_markdown_renders() {
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_text("# Title\n\n- a\n- b");
    t.finish_assistant();
    let out = strip(&t.render(40, &plain()));
    assert!(out.iter().any(|l| l.trim() == "Title"), "{out:?}");
    assert!(
        out.iter().any(|l| l.trim_start().starts_with("- a")),
        "{out:?}"
    );
}

// Verifies: FR-UI-22 (R6) - a thinking run shows a short snippet by
// default: the first few non-empty lines, then a count of the rest.
#[test]
fn reasoning_shows_a_snippet_by_default() {
    let mut t = Transcript::new();
    t.append_reasoning("one\ntwo\nthree\nfour\nfive");
    t.append_text("the answer");
    t.finish_assistant();
    let lines = strip(&t.render(40, &plain()));
    // Quiet indented lines, no cute symbols (W2, issue #14)
    let shown: Vec<&String> = lines
        .iter()
        .filter(|l| {
            l.starts_with("  ")
                && (l.contains("one")
                    || l.contains("two")
                    || l.contains("three")
                    || l.contains("… +"))
        })
        .collect();
    assert_eq!(
        shown.len(),
        4,
        "three lines plus the continuation: {lines:?}"
    );
    assert!(shown[0].contains("one"), "{lines:?}");
    assert!(shown[2].contains("three"), "{lines:?}");
    // gh #410: the key now renders through pi's display rules, so on macOS the
    // `alt+t` binding reads `option+t` (a Mac keyboard has no key printed `alt`).
    // Asking the manager for the display form keeps this row platform-correct
    // instead of pinning one spelling.
    let expand_key =
        lca_tui::engine::keybindings::KeybindingsManager::new().display_keys("app.thinking.toggle");
    assert!(
        shown[3].contains("… +2 lines") && shown[3].contains(&format!("{expand_key} to expand")),
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l.contains("four")), "{lines:?}");
}

// Verifies: FR-UI-22 (R6) - the toggle expands the run it is on, in
// place, to the full block; the answer below it is untouched.
#[test]
fn the_thinking_toggle_expands_the_run_in_place() {
    let mut t = Transcript::new();
    t.append_reasoning("one\ntwo\nthree\nfour\nfive");
    t.append_text("the answer");
    t.finish_assistant();
    t.toggle_thinking_expanded();
    let lines = strip(&t.render(40, &plain()));
    for expected in ["one", "two", "three", "four", "five"] {
        assert!(
            lines.iter().any(|l| l.contains(expected)),
            "{expected} after expanding: {lines:?}"
        );
    }
    assert!(
        !lines.iter().any(|l| l.contains("+2 lines")),
        "no marker once expanded: {lines:?}"
    );
    assert!(lines.iter().any(|l| l.contains("the answer")));
}

// Verifies: W3 (issue #16) - during streaming, reasoning follows the tail:
// the visible window displays the latest lines as they arrive.
#[test]
fn reasoning_follows_tail_while_streaming() {
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_reasoning("line 1\nline 2\nline 3\nline 4\nline 5\nline 6");
    // While streaming:
    let streaming_lines = strip(&t.render(40, &plain()));
    assert!(
        streaming_lines.iter().any(|l| l.contains("earlier lines")),
        "header indicates earlier lines in tail mode: {streaming_lines:?}"
    );
    assert!(
        streaming_lines.iter().any(|l| l.contains("line 6")),
        "latest line visible: {streaming_lines:?}"
    );
    assert!(
        streaming_lines.iter().any(|l| l.contains("line 5")),
        "latest line visible: {streaming_lines:?}"
    );
    assert!(
        streaming_lines.iter().any(|l| l.contains("line 4")),
        "latest line visible: {streaming_lines:?}"
    );
    assert!(
        !streaming_lines.iter().any(|l| l.contains("line 1")),
        "earliest line hidden in tail mode: {streaming_lines:?}"
    );

    // When streaming finishes: settled view shows head snippet + expansion hint
    t.finish_assistant();
    let finished_lines = strip(&t.render(40, &plain()));
    assert!(
        finished_lines.iter().any(|l| l.contains("line 1")),
        "head line visible: {finished_lines:?}"
    );
    assert!(
        finished_lines.iter().any(|l| l.contains("… +3 lines")),
        "expansion hint present: {finished_lines:?}"
    );
}

// Verifies: FR-UI-22 (R6) - `full` and `hidden` are settings values:
// each renders its shape with no per-run toggle involved.
#[test]
fn thinking_visibility_full_and_hidden_are_settings() {
    let mut full = Transcript::new();
    full.set_thinking_visibility(ThinkingVisibility::Full);
    full.append_reasoning("alpha\nbeta\ngamma\ndelta");
    full.append_text("answer");
    full.finish_assistant();
    let lines = strip(&full.render(40, &plain()));
    assert!(lines.iter().any(|l| l.contains("delta")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("+1 lines")), "{lines:?}");

    let mut hidden = Transcript::new();
    hidden.set_thinking_visibility(ThinkingVisibility::Hidden);
    hidden.append_reasoning("alpha\nbeta");
    hidden.append_text("answer");
    hidden.finish_assistant();
    let lines = strip(&hidden.render(40, &plain()));
    assert!(lines.iter().any(|l| l.contains("Thinking…")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("alpha")), "{lines:?}");
}

// Verifies: FR-UI-22 (R6) - the toggle is per run (pi's
// thinkingVisibilityOverrides): expanding the latest run leaves the
// earlier one on the configured default.
#[test]
fn the_thinking_toggle_only_changes_the_latest_run() {
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_reasoning("first run");
    t.append_text("answer one");
    t.finish_assistant();
    t.begin_assistant();
    t.append_reasoning("second run");
    t.append_text("answer two");
    t.finish_assistant();
    t.toggle_thinking_expanded();
    let lines = strip(&t.render(40, &plain()));
    // The second run's reasoning is now hidden (a one-line run
    // skips full, gh #245); the first run's still shows as a
    // snippet (one line, so no marker).
    assert_eq!(
        lines.iter().filter(|l| l.contains("second run")).count(),
        0,
        "{lines:?}"
    );
    assert_eq!(
        lines.iter().filter(|l| l.contains("first run")).count(),
        1,
        "{lines:?}"
    );
}

// Verifies: R15 - the per-entry render cache never serves stale lines.
#[test]
fn the_render_cache_reflects_appends_and_finishes() {
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_text("first");
    let a = strip(&t.render(40, &plain()));
    assert!(a.iter().any(|l| l.contains("first")));
    t.append_text(" second");
    let b = strip(&t.render(40, &plain()));
    assert!(b.iter().any(|l| l.contains("first second")), "{b:?}");
    t.start_tool("read", r#"{"path":"a"}"#);
    t.finish_tool(ToolStatus::Ok, Some("ok".into()));
    t.toggle_tools_expanded();
    let c = strip(&t.render(40, &plain()));
    assert!(c.iter().any(|l| l.contains("ok")), "{c:?}");
}

#[test]
fn tool_cards_name_the_tool_not_the_call_id() {
    let mut t = Transcript::new();
    t.start_tool("read", r#"{"path":"a.rs"}"#);
    t.finish_tool(ToolStatus::Ok, Some("ok".into()));
    let out = strip(&t.render(60, &plain()));
    let header = out
        .iter()
        .find(|l| l.contains("> read"))
        .expect("the card header row");
    assert!(header.contains("ok"), "{out:?}");
    assert!(!header.contains("call_"));
}

// Verifies: R8 - a tool card collapses to one line and expands on demand.
#[test]
fn a_tool_card_collapses_and_expands() {
    let mut t = Transcript::new();
    t.start_tool("read", r#"{"path":"a.rs"}"#);
    t.finish_tool(
        ToolStatus::Ok,
        Some("line one\nline two\nline three".into()),
    );
    let collapsed = strip(&t.render(60, &plain()));
    assert!(
        collapsed.iter().any(|l| l.contains("> read a.rs ok")),
        "{collapsed:?}"
    );
    // gh #410: ask the manager for the display form, so the row does not pin a
    // platform-specific spelling (`alt` reads `option` on macOS).
    assert!(collapsed.iter().any(|l| l.contains(&expand_hint())));
    assert!(!collapsed.iter().any(|l| l.contains("line two")));
    t.toggle_tools_expanded();
    let expanded = strip(&t.render(60, &plain()));
    assert!(expanded.iter().any(|l| l.contains("line two")));
}

// Verifies: R8 - per-tool one-line argument summaries.
#[test]
fn tool_arguments_render_as_a_one_line_summary() {
    assert_eq!(format_tool_args("read", r#"{"path":"a.rs"}"#), "a.rs");
    assert_eq!(
        format_tool_args("bash", r#"{"command":"ls -la"}"#),
        "ls -la"
    );
    assert_eq!(
        format_tool_args("grep", r#"{"pattern":"foo","path":"."}"#),
        "/foo/"
    );
    assert_eq!(format_tool_args("list", r#"{"path":"."}"#), ".");
    assert_eq!(format_tool_args("other", "raw"), "raw");
}

// Verifies: R8 - a command card shows a bounded preview when collapsed.
#[test]
fn a_shell_card_previews_its_output() {
    // Gh #391 gap 1 changed which five rows: a shell card keeps the **tail**
    // (the summary lives at the bottom) with the omission marker **above**
    // it, so the rows and the wording both differ from the head-slice this
    // row originally pinned. Sanctioned by the brief; the tail contract is
    // pinned in `transcript::preview_tests`.
    let mut t = Transcript::new();
    t.start_tool("shell", r#"{"command":"ls"}"#);
    let output: String = (1..=8).map(|i| format!("line {i}\n")).collect();
    t.finish_tool(ToolStatus::Ok, Some(output));
    let out = strip(&t.render(60, &plain()));
    assert!(out.iter().any(|l| l.contains("> shell ls ok")), "{out:?}");
    assert!(!out.iter().any(|l| l.contains("line 1")), "{out:?}");
    assert!(out.iter().any(|l| l.contains("line 4")), "{out:?}");
    assert!(out.iter().any(|l| l.contains("line 8")), "{out:?}");
    assert!(out.iter().any(|l| l.contains("3 earlier lines")), "{out:?}");
    // The marker sits ABOVE the kept tail.
    let marker = out
        .iter()
        .position(|l| l.contains("3 earlier lines"))
        .expect("the marker row");
    let first_kept = out
        .iter()
        .position(|l| l.contains("line 4"))
        .expect("the first kept row");
    assert!(
        marker < first_kept,
        "the marker names what precedes the tail, so it comes first: {out:?}"
    );
}

// Verifies: R8 - a read card stays one line when collapsed.
#[test]
fn a_read_card_stays_one_line() {
    let mut t = Transcript::new();
    t.start_tool("read", r#"{"path":"a.rs"}"#);
    t.finish_tool(ToolStatus::Ok, Some("1  fn main() {}\n2  more\n".into()));
    let out = strip(&t.render(60, &plain()));
    assert!(out.iter().any(|l| l.contains("> read a.rs ok")), "{out:?}");
    assert!(out.iter().any(|l| l.contains(&expand_hint())));
    assert!(!out.iter().any(|l| l.contains("fn main")), "{out:?}");
}

#[test]
fn entries_are_separated_by_a_blank_line() {
    let mut t = Transcript::new();
    t.push_user("q");
    t.append_text("a");
    t.finish_assistant();
    let out = t.render(40, &plain());
    assert!(out.iter().any(|l| l.is_empty()));
}

#[test]
fn streaming_marker_disappears_when_finished() {
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_text("partial");
    let streaming = strip(&t.render(40, &plain()));
    assert!(streaming.iter().any(|l| l.contains("▍")));
    t.finish_assistant();
    let done = strip(&t.render(40, &plain()));
    assert!(!done.iter().any(|l| l.contains("▍")));
}

// Verifies: FR-CORE-11 - a steered user message ends the assistant
// message before it, so no stale streaming marker survives the
// boundary (a turn split by a steer has more than one assistant entry).
#[test]
fn a_steer_finalizes_the_assistant_before_it() {
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_text("first call");
    t.push_user("steer");
    t.append_text("second call");
    let out = strip(&t.render(60, &plain()));
    let streaming = out.iter().filter(|l| l.contains('▍')).count();
    assert_eq!(streaming, 1, "only the live assistant streams:\n{out:?}");
}

// Verifies: FR-UI-13 - an image renders with its media type and
// dimensions, never silently dropped.
#[test]
fn image_entries_render_a_placeholder() {
    let mut t = Transcript::new();
    t.push_image(
        ImageInfo {
            media_type: "image/png".into(),
            bytes: 1024,
            width: Some(10),
            height: Some(20),
            alt: Some("a chart".into()),
            path: None,
        },
        Vec::new(),
    );
    let out = strip(&t.render(60, &plain()));
    assert!(
        out.iter()
            .any(|l| l.contains("image/png") && l.contains("10×20") && l.contains("a chart")),
        "{out:?}"
    );
}

// Verifies: TUI-10 M1 row 27 - the user's own message renders as markdown
// with pi's preserve options (`user-message.ts`): emphasis shows as
// emphasis instead of asterisks, and the authored `1)` marker survives.
#[test]
fn user_prompts_render_as_markdown_with_the_authored_markers() {
    let mut t = Transcript::new();
    t.push_user("**bold** and 1) first");
    let out = strip(&t.render(60, &plain()));
    let row = out
        .iter()
        .find(|l| l.contains("› "))
        .expect("the marker row");
    assert!(row.contains("bold"), "emphasis rendered: {out:?}");
    assert!(!row.contains("**"), "no raw asterisks: {out:?}");
    assert!(row.contains("1) first"), "the authored marker: {out:?}");

    // A list in a user message renders as a list, inside the band.
    let mut t = Transcript::new();
    t.push_user("- one");
    let out = strip(&t.render(60, &plain()));
    assert!(out.iter().any(|l| l.contains("- one")), "{out:?}");
}

// Verifies: TUI-10 M4/M6 - a mermaid diagram in an answer paints through
// the theme's diagram roles (borderMuted borders, accent edges), not as
// a code frame.
#[test]
fn a_mermaid_diagram_paints_through_the_theme() {
    let theme = Theme::colored();
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_text("```mermaid\nflowchart TD\n  A[One] --> B[Two]\n```");
    t.finish_assistant();
    let joined = t.render(70, &theme).join("\n");
    assert!(joined.contains('┌'), "art box: {joined}");
    // borderMuted #808080, accent #8aa7b7-family: pi's roles as LCA paints them
    assert!(joined.contains("38;2;"), "colored: {joined}");
    assert!(!joined.contains('╭'), "not the code frame: {joined}");
}

// Verifies: gh #82 - `output_pad` margins assistant rows (pi's
// `outputPad`); zero keeps them flush.
#[test]
fn output_pad_margins_assistant_rows() {
    use crate::state::DisplayTuning;
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_text("hello");
    t.finish_assistant();
    let row = |t: &Transcript| {
        strip(&t.render(40, &plain()))
            .into_iter()
            .find(|l| l.contains("hello"))
            .expect("the answer row")
    };
    assert!(row(&t).starts_with(' '), "padded by default: {:?}", row(&t));
    let bare = DisplayTuning {
        output_pad: 0,
        ..DisplayTuning::default()
    };
    t.apply_display(&bare);
    assert_eq!(row(&t), "hello", "flush at zero: {:?}", row(&t));
}

// Verifies: gh #82 - `show_images = false` drops image rows (pi's
// `terminal.showImages`); the record stays, the pixels do not.
#[test]
fn hidden_images_drop_their_rows() {
    use crate::state::DisplayTuning;
    use lca_tui::widgets::image::ImageInfo;
    let mut t = Transcript::new();
    t.push_user("see this");
    // An image entry beside text, as an attach replays it.
    let info = ImageInfo::new("image/png", &[]);
    t.push_image(info, Vec::new());
    let rows = strip(&t.render(40, &plain()));
    assert!(rows.iter().any(|l| l.contains("image")), "shown: {rows:?}");
    let blind = DisplayTuning {
        show_images: false,
        ..DisplayTuning::default()
    };
    t.apply_display(&blind);
    let rows = strip(&t.render(40, &plain()));
    assert!(
        !rows.iter().any(|l| l.contains("image")),
        "hidden: {rows:?}"
    );
    assert!(
        rows.iter().any(|l| l.contains("see this")),
        "text survives: {rows:?}"
    );
}

// Verifies: gh #166 - a thinking click cycles snippet → full → hidden
// → snippet (not a boolean flip).
#[test]
fn thinking_clicks_cycle_snippet_full_hidden() {
    let mut t = Transcript::new();
    t.append_reasoning("one\ntwo\nthree\nfour");
    t.append_text("the answer");
    t.finish_assistant();
    let snippet = strip(&t.render(60, &plain()));
    assert!(
        snippet.iter().any(|l| l.contains("+1 lines")),
        "starts a snippet"
    );
    t.toggle_thinking_expanded();
    let full = strip(&t.render(60, &plain()));
    assert!(
        full.iter().any(|l| l.contains("four")),
        "first click expands"
    );
    t.toggle_thinking_expanded();
    let hidden = strip(&t.render(60, &plain()));
    assert!(
        !hidden
            .iter()
            .any(|l| l.contains("one") || l.contains("four")),
        "second click hides: {hidden:?}"
    );
    t.toggle_thinking_expanded();
    let back = strip(&t.render(60, &plain()));
    assert!(
        back.iter().any(|l| l.contains("+1 lines")),
        "third click snippets again: {back:?}"
    );
}

// Verifies: gh #166 - a tool-card click expands that card only; the
// global stays collapsed.
#[test]
fn tool_clicks_expand_one_card_only() {
    let mut t = Transcript::new();
    t.start_tool("bash", "ls");
    t.finish_tool(ToolStatus::Ok, Some("a\nb\nc\nd\ne\nf".to_string()));
    t.start_tool("bash", "pwd");
    t.finish_tool(ToolStatus::Ok, Some("1\n2\n3\n4\n5\n6".to_string()));
    let collapsed = strip(&t.render(60, &plain()));
    assert!(
        collapsed.iter().any(|l| l.contains("earlier lines")),
        "both cards preview: {collapsed:?}"
    );
    assert!(t.toggle_entry_tool(0), "the first card expands");
    let one = strip(&t.render(60, &plain()));
    assert!(
        one.iter().any(|l| l.trim() == "f"),
        "card zero shows all six lines"
    );
    // Gh #391 gap 1: a collapsed shell card now keeps its **tail**, so the
    // second card's preview legitimately shows `6`. What the row is about is
    // that only card zero expanded - card one still prints an omission
    // marker instead of all six rows.
    assert!(
        one.iter().any(|l| l.contains("earlier lines")),
        "card one still previews: {one:?}"
    );
    assert!(
        !one.iter().any(|l| l.trim() == "1"),
        "card one's head stays collapsed away: {one:?}"
    );
    assert!(!t.tools_expanded(), "the global stays collapsed");
}

// Verifies: gh #166 - a bare card (running, no output yet) ignores the
// click instead of arming a surprise expansion.
#[test]
fn bare_tool_cards_ignore_clicks() {
    let mut t = Transcript::new();
    t.start_tool("bash", "sleep 60");
    assert!(!t.toggle_entry_tool(0), "nothing to expand");
}

// Verifies: gh #247 - rows inside an expanded tool card's body hit
// the card (not nothing): a body click collapses like a header one.
#[test]
fn tool_body_rows_hit_the_card() {
    use super::EntryHit;
    let mut t = Transcript::new();
    t.start_tool("bash", "ls");
    t.finish_tool(ToolStatus::Ok, Some("a\nb\nc\nd\ne\nf".to_string()));
    assert!(t.toggle_entry_tool(0), "the card expands");
    let theme = plain();
    let lines = t.render(60, &theme);
    let body_row = lines
        .iter()
        .position(|line| strip_terminal_sequences(line).trim() == "f")
        .expect("the body renders");
    assert_eq!(
        t.entry_at_row(60, &theme, body_row),
        Some(EntryHit::ToolBody(0)),
        "a body row hits the card"
    );
    let header_row = lines
        .iter()
        .position(|line| strip_terminal_sequences(line).contains("bash"))
        .expect("the header renders");
    assert_eq!(
        t.entry_at_row(60, &theme, header_row),
        Some(EntryHit::ToolHeader(0)),
        "the header still hits the header"
    );
}

// Verifies: gh #245 - a short run (at most the snippet's own three
// lines) skips the redundant snippet state: snippet and full render
// the same text, so the cycle runs hidden <-> full from here on.
#[test]
fn short_thinking_runs_skip_the_snippet_state() {
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_reasoning("one\ntwo");
    t.append_text("the answer");
    t.finish_assistant();
    let snippet = strip(&t.render(60, &plain()));
    assert!(
        snippet.iter().any(|l| l.contains("two")) && !snippet.iter().any(|l| l.contains('+')),
        "snippet shows the whole short run with no marker: {snippet:?}"
    );
    assert!(t.toggle_entry_thinking(0), "the run toggles");
    let hidden = strip(&t.render(60, &plain()));
    assert!(
        hidden.iter().any(|l| l.contains("Thinking…")) && !hidden.iter().any(|l| l.contains("two")),
        "first toggle hides, skipping full: {hidden:?}"
    );
    assert!(t.toggle_entry_thinking(0), "the run toggles again");
    let full = strip(&t.render(60, &plain()));
    assert!(
        full.iter().any(|l| l.contains("two")),
        "second toggle shows full: {full:?}"
    );
    assert!(t.toggle_entry_thinking(0), "the run toggles a third time");
    let hidden_again = strip(&t.render(60, &plain()));
    assert!(
        hidden_again.iter().any(|l| l.contains("Thinking…")),
        "full toggles back to hidden, never snippet: {hidden_again:?}"
    );
}

// Verifies: gh #245 - a long run keeps the full three-state cycle:
// snippet (`+N lines`) -> full -> hidden -> snippet.
#[test]
fn long_thinking_runs_keep_snippet_full_hidden() {
    let mut t = Transcript::new();
    t.begin_assistant();
    t.append_reasoning("one\ntwo\nthree\nfour\nfive");
    t.append_text("the answer");
    t.finish_assistant();
    let snippet = strip(&t.render(60, &plain()));
    assert!(
        snippet.iter().any(|l| l.contains("+2 lines")),
        "snippet counts the rest: {snippet:?}"
    );
    assert!(t.toggle_entry_thinking(0), "the run toggles");
    let full = strip(&t.render(60, &plain()));
    assert!(
        full.iter().any(|l| l.contains("five")) && !full.iter().any(|l| l.contains('+')),
        "full shows every line with no marker: {full:?}"
    );
    assert!(t.toggle_entry_thinking(0), "the run toggles again");
    let hidden = strip(&t.render(60, &plain()));
    assert!(
        hidden.iter().any(|l| l.contains("Thinking…")),
        "then hidden: {hidden:?}"
    );
    assert!(t.toggle_entry_thinking(0), "the run toggles a third time");
    let back = strip(&t.render(60, &plain()));
    assert!(
        back.iter().any(|l| l.contains("+2 lines")),
        "hidden returns to snippet: {back:?}"
    );
}

// Verifies: gh #214 - a finished card renders its recorded duration
// (`Took 45ms`, `Took 1.4s`); a card without one renders no timing.
#[test]
fn finished_cards_render_their_recorded_duration() {
    let mut t = Transcript::new();
    t.start_tool("shell", "echo hi");
    t.finish_tool_full(ToolStatus::Ok, Some("hi".into()), None, Some(45));
    t.start_tool("shell", "sleep 1 && echo done");
    t.finish_tool_full(ToolStatus::Ok, Some("done".into()), None, Some(1400));
    t.start_tool("read", "a.txt");
    t.finish_tool(ToolStatus::Denied, None);
    let text = strip(&t.render(60, &plain())).join("\n");
    // Gh #391 gap 2 adopted pi's `formatToolDuration` tiers verbatim
    // (`render-utils.ts:100`: `${seconds.toFixed(1)}s` below a minute), so a
    // sub-second duration now reads `0.0s` rather than the old `45ms`
    // spelling. Sanctioned by the brief; the tiers themselves are pinned in
    // `duration_tests`.
    assert!(text.contains("Took 0.0s"), "sub-second render:\n{text}");
    assert!(text.contains("Took 1.4s"), "seconds render:\n{text}");
    assert_eq!(
        text.matches("Took ").count(),
        2,
        "refusals render none:\n{text}"
    );
}

// Verifies: gh #407 slice 2 - **a manual card keeps its clock when it finishes.** A
// `!cmd` card showed `Elapsed …` while it ran; finishing it through
// `finish_tool_status_elapsed` must record the time rather than drop it, which is
// what the plain status finish did (a settled card with no `duration_ms` renders
// neither row). The duration comes from the card's own `started_at`, the same
// source the running row reads, so there is no second clock.
#[test]
fn a_manual_card_keeps_its_clock_when_it_finishes() {
    let mut t = Transcript::new();
    t.start_manual_tool_excluding("bash", "vim notes.md", false);
    t.finish_tool_status(ToolStatus::Ok);
    let text = strip(&t.render(60, &plain())).join("\n");
    assert!(
        text.contains("Took "),
        "the card records how long it held the terminal:\n{text}"
    );
    assert!(
        !text.contains("Elapsed "),
        "and it is not still counting:\n{text}"
    );
    // Both manual finishes go through that one method (the streamed card too), and
    // a *model* card with its own reported duration keeps that number instead of the
    // card's clock - the guard inside the method.
    let mut t = Transcript::new();
    t.start_tool("shell", "echo hi");
    t.finish_tool_full(ToolStatus::Ok, Some("hi".into()), None, Some(1400));
    t.finish_tool_status(ToolStatus::Ok);
    let text = strip(&t.render(60, &plain())).join("\n");
    assert!(
        text.contains("Took 1.4s"),
        "a recorded duration is not overwritten by the card's clock:\n{text}"
    );
}

// Gh #328: the diff-versus-output choice for a tool card's body, split out under the
// 1,200-line ceiling.
#[path = "render_diff_tests.rs"]
mod diff_body_tests;

// ============================================================================
// gh #390 gap 2: a diagram drafted in reasoning is never drawn twice.
// ============================================================================

/// The transcript a model produces when it drafts a diagram in its reasoning and
/// then commits to it in the answer.
/// A **single-node** diagram on purpose: one drawing is one `┌` row, so counting
/// them counts diagrams rather than boxes. (A two-node flowchart draws two boxes,
/// and a row that counted them would fail on a correct render - the first version
/// of this row did exactly that.)
fn drafting_turn() -> Transcript {
    let mut t = Transcript::new();
    t.append_reasoning("I will draw it first:\n```mermaid\nflowchart TD\n  A[Only]\n```");
    t.append_text("Here it is:\n```mermaid\nflowchart TD\n  A[Only]\n```");
    t.finish_assistant();
    t
}

// Verifies: gh #390 gap 2 (**the receipt, and the honesty check**) - **the
// transcript draws the diagram exactly once**, and the reasoning run shows it as
// source.
//
// This row is also the answer to the brief's question. Reasoning renders through
// `wrap_text_with_ansi` rather than `render_markdown`, so the double-render was
// **not reachable** before this change - the guard at the block renderer is
// prevention, not a fix for a live bug. What this row pins is the observable the
// prevention protects: however the reasoning run is rendered, the art box appears
// once, in the answer. If reasoning is ever routed through `render_markdown` (the
// shape pi uses, and the shape the new `AssistantThinking` type exists for), this
// row keeps holding it to one drawing.
#[test]
fn a_diagram_drafted_in_reasoning_is_drawn_once() {
    let lines = strip(&drafting_turn().render(60, &plain()));
    let boxes = lines.iter().filter(|line| line.contains('┌')).count();
    assert_eq!(
        boxes, 1,
        "the diagram is drawn exactly once, in the answer: {lines:?}"
    );
    // ...and the reasoning run's copy is the source the model drafted.
    let reasoning_rows: Vec<&String> = lines
        .iter()
        .filter(|line| line.starts_with("  ") && line.contains("flowchart"))
        .collect();
    assert!(
        !reasoning_rows.is_empty(),
        "the draft is visible in the reasoning run as source: {lines:?}"
    );
}

// Verifies: gh #390 gap 2 - **the message type is what reaches the block
// renderer.** The transcript's answer path passes `Assistant`, which is the
// control for the skip: a skip wired to the wrong branch (or to "any message
// that has reasoning") would leave an answer without a diagram.
#[test]
fn the_answer_path_still_asks_for_art() {
    let mut t = Transcript::new();
    t.append_text("```mermaid\nflowchart TD\n  A[Only]\n```");
    t.finish_assistant();
    let lines = strip(&t.render(60, &plain()));
    assert!(
        lines.iter().any(|line| line.contains('┌')),
        "a diagram in the answer is drawn: {lines:?}"
    );
}
