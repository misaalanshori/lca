//! Gh #392 preview rows: a running edit shows its diff, a not-found text paints
//! a red header, a streamed write shows its tail and count, and diffs adapt to
//! the card width.

use super::*;
use crate::theme::Theme;
use lca_tui::engine::text::{strip_terminal_sequences, visible_width};

fn strip(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .map(|line| strip_terminal_sequences(line))
        .collect()
}

const SMALL_DIFF: &str = "--- src/main.rs\n+++ src/main.rs\n@@ -1,3 +1,3 @@\n fn a() {}\n-fn b() {}\n+fn bb() {}\n fn c() {}\n";

// Verifies: gh #392 - **an `edit` waiting for permission has `-`/`+` rows on its card.**
#[test]
fn an_edit_waiting_for_permission_has_minus_and_plus_rows_on_its_card() {
    let mut t = Transcript::new();
    t.start_tool_with_id(
        "edit",
        r#"{"path":"src/main.rs"}"#,
        None,
        Some("call-1".to_string()),
    );
    t.apply_tool_preview("call-1", Some(SMALL_DIFF.to_string()), None);
    let rendered = strip(&t.render(80, &Theme::plain())).join("\n");
    assert!(
        rendered.contains("- 2 fn b() {}"),
        "the removed row is on the running card:\n{rendered}"
    );
    assert!(
        rendered.contains("+ 2 fn bb() {}"),
        "the added row is on the running card:\n{rendered}"
    );
}

// Verifies: gh #392 - **a not-found text paints the header red** and prints
// the matching failure before anything runs.
#[test]
fn a_missing_old_text_paints_the_header_red() {
    let theme = Theme::colored();
    let mut t = Transcript::new();
    t.start_tool_with_id(
        "edit",
        r#"{"path":"src/main.rs"}"#,
        None,
        Some("call-1".to_string()),
    );
    t.apply_tool_preview(
        "call-1",
        None,
        Some("edits[0].oldText not found in src/main.rs".to_string()),
    );
    let rows = t.render(80, &theme);
    let error_sgr = (theme.error)("sentinel");
    let error_sgr = error_sgr.split("sentinel").next().unwrap_or("").to_string();
    let plain = strip(&rows).join("\n");
    let raw = rows.join("\n");
    assert!(
        plain.contains("> edit") && plain.contains("error"),
        "the header reads as an error: {plain}"
    );
    assert!(
        !error_sgr.is_empty() && raw.contains(&error_sgr),
        "the card header carries the error role ({error_sgr:?}): {raw:?}"
    );
    assert!(
        strip(&rows).join("\n").contains("not found"),
        "and the failure is named: {:?}",
        strip(&rows)
    );
}

// Verifies: gh #392 - **a 500-line `write` in 50 pieces shows 10 lines and the count.**
#[test]
fn a_500_line_write_in_50_pieces_shows_10_lines_and_the_count() {
    let mut content = String::new();
    for index in 1..=500 {
        content.push_str(&format!("line {index}\n"));
    }
    let args = serde_json::json!({"path": "big.txt", "content": content}).to_string();
    let piece_len = args.len().div_ceil(50).max(1);
    let mut t = Transcript::new();
    for chunk in args.as_bytes().chunks(piece_len) {
        // ASCII-only fixture: every slice is valid UTF-8.
        let piece = std::str::from_utf8(chunk).unwrap_or("");
        t.apply_tool_args_delta("call-w", "write", piece);
    }
    let rows = strip(&t.render(80, &Theme::plain())).join("\n");
    assert!(
        rows.contains("500 lines"),
        "the count names the whole content:\n{rows}"
    );
    assert!(rows.contains("line 500"), "the tail is shown:\n{rows}");
    assert!(
        rows.contains("line 491"),
        "the last ten lines are shown:\n{rows}"
    );
    assert!(
        !rows.lines().any(|row| row.trim() == "line 400"),
        "earlier lines are folded away:\n{rows}"
    );
    assert_eq!(
        rows.lines()
            .filter(|row| row.trim().starts_with("line "))
            .count(),
        10,
        "exactly the last ten content lines are shown:\n{rows}"
    );
}

// Verifies: gh #392 - **diffs adapt to width 40, 80 and 130**: side by side at
// 130, stacked at 80, and no line numbers under 50; no row exceeds its width.
#[test]
fn diffs_adapt_to_width_40_80_and_130() {
    let diff = "--- src/main.rs\n+++ src/main.rs\n@@ -1,1 +1,1 @@\n-let old_value = 1;\n+let new_value = 2;\n";
    let render = |width: u16| {
        let mut t = Transcript::new();
        t.start_tool_with_id(
            "edit",
            r#"{"path":"src/main.rs"}"#,
            None,
            Some("call-1".to_string()),
        );
        t.apply_tool_preview("call-1", Some(diff.to_string()), None);
        let rows = t.render(width, &Theme::plain());
        let joined = strip(&rows).join("\n");
        (rows, joined)
    };
    let (wide_rows, wide) = render(130);
    assert!(
        wide.lines()
            .any(|row| row.contains("old_value") && row.contains("new_value")),
        "at 130 the change is side by side:\n{wide}"
    );
    assert!(wide_rows.iter().all(|r| visible_width(r) <= 130));
    let (medium_rows, medium) = render(80);
    assert!(
        !medium
            .lines()
            .any(|row| row.contains("old_value") && row.contains("new_value")),
        "at 80 the sides stack:\n{medium}"
    );
    assert!(medium_rows.iter().all(|r| visible_width(r) <= 80));
    let (narrow_rows, _narrow) = render(40);
    assert!(narrow_rows.iter().all(|r| visible_width(r) <= 40));
    let change_row = strip(&narrow_rows)
        .into_iter()
        .find(|row| row.contains("old_value"))
        .expect("the removed line renders at 40");
    assert!(
        !change_row.chars().any(|c| c.is_ascii_digit())
            || !change_row.trim_start().starts_with("- 1"),
        "no line number gutter under 50 columns: {change_row:?}"
    );
}

// Verifies: gh #392 - **when the result has the same diff it is not painted
// twice**: the change row appears once across preview and result.
#[test]
fn a_result_with_the_same_diff_is_painted_once() {
    let mut t = Transcript::new();
    t.start_tool_with_id(
        "edit",
        r#"{"path":"src/main.rs"}"#,
        None,
        Some("call-1".to_string()),
    );
    t.apply_tool_preview("call-1", Some(SMALL_DIFF.to_string()), None);
    t.finish_tool_with_id(
        ToolStatus::Ok,
        Some("Successfully replaced 1 block(s) in src/main.rs.".to_string()),
        Some(SMALL_DIFF.to_string()),
        Some(1),
        Vec::new(),
        Some("call-1".to_string()),
        None,
    );
    let rows = strip(&t.render(80, &Theme::plain()));
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("- 2 fn b() {}"))
            .count(),
        1,
        "the change row appears exactly once:\n{}",
        rows.join("\n")
    );
}

// Verifies: gh #392 - **a completed write preview is highlighted once**, while
// the streaming card stays plain until the arguments are complete.
#[test]
fn a_completed_write_preview_is_highlighted() {
    let theme = Theme::colored();
    let args = r#"{"path":"src/main.rs","content":"fn main() {}\n"}"#;
    let mut streaming = Transcript::new();
    streaming.apply_tool_args_delta("call-w", "write", args);
    let plain = streaming.render(80, &theme).join("\n");
    assert!(
        !plain.contains("38;2;86;156;214"),
        "streaming arguments are not highlighted: {plain:?}"
    );
    let mut complete = Transcript::new();
    complete.start_tool_with_id("write", args, None, Some("call-w".to_string()));
    let painted = strip(&complete.render(80, &theme)).join("\n");
    let raw = complete.render(80, &theme).join("\n");
    assert!(painted.contains("fn main"), "{painted}");
    assert!(
        raw.contains("38;2;86;156;214"),
        "the completed preview carries the keyword role: {raw:?}"
    );
}
